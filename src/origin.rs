use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, Uri, header};
use http_body_util::Empty;
use hyper::{body::Incoming, client::conn::http1};
use hyper_util::rt::TokioIo;
use rustls::{ClientConfig, pki_types::ServerName};
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
use rustls_platform_verifier::ConfigVerifierExt;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpStream, lookup_host},
    time::timeout,
};
use tokio_rustls::TlsConnector;

pub const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(crate) struct OriginAddressDenied;

impl std::fmt::Display for OriginAddressDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no permitted origin address")
    }
}

impl std::error::Error for OriginAddressDenied {}

#[derive(Clone)]
pub struct FinalTarget(pub String);

#[derive(Clone)]
pub(crate) struct FinalUrl(pub String);

/// Headers the proxy manages per request or per connection. Configured
/// origin headers must not override them: Host and Range follow the validated
/// target and the requested bytes, Accept-Encoding must stay identity for the
/// byte cache, conditional headers would change response semantics, and the
/// rest are hop-by-hop.
const MANAGED_HEADERS: &[&str] = &[
    "host",
    "range",
    "accept-encoding",
    "if-match",
    "if-none-match",
    "if-modified-since",
    "if-unmodified-since",
    "if-range",
    "connection",
    "content-length",
    "transfer-encoding",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "proxy-authenticate",
    "proxy-authorization",
];

/// Fixed headers bound to one explicit HTTPS origin (host and port). The
/// allowlist decides which origins may be fetched; a binding separately
/// decides which origins may receive credentials.
pub struct OriginHeaders {
    host: String,
    port: u16,
    headers: HeaderMap,
}

pub struct Origin {
    hosts: HashSet<String>,
    allow_private: bool,
    headers: Vec<OriginHeaders>,
    tls: TlsConnector,
}

impl Origin {
    pub fn new(hosts: HashSet<String>, allow_private: bool) -> Result<Self> {
        #[cfg(not(any(target_os = "android", target_env = "ohos")))]
        let tls = ClientConfig::with_platform_verifier()?;
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        let tls = ClientConfig::builder()
            .with_root_certificates(rustls::RootCertStore::from_iter(
                webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
            ))
            .with_no_client_auth();
        Ok(Self::with_client_config(hosts, allow_private, tls))
    }

    fn with_client_config(hosts: HashSet<String>, allow_private: bool, tls: ClientConfig) -> Self {
        Self {
            hosts,
            allow_private,
            headers: Vec::new(),
            tls: TlsConnector::from(Arc::new(tls)),
        }
    }

    /// Parses a JSON object keyed by explicit HTTPS origin (`https://host` or
    /// `https://host:port`), each value an object of header names to values.
    /// This is the format of `RPC_ORIGIN_HEADERS` and the mobile SDK startup
    /// configuration.
    pub fn parse_headers(json: &str) -> Result<Vec<OriginHeaders>> {
        let object: serde_json::Map<String, serde_json::Value> = serde_json::from_str(json)
            .context("origin headers must be a JSON object keyed by https origin")?;
        let mut bindings: Vec<OriginHeaders> = Vec::with_capacity(object.len());
        for (origin, fields) in object {
            let uri: Uri = origin
                .parse()
                .with_context(|| format!("invalid origin header binding {origin:?}"))?;
            ensure!(
                uri.scheme_str() == Some("https"),
                "origin header binding {origin:?} must use https"
            );
            ensure!(
                !origin.contains(['#', '\\', '@']),
                "invalid origin header binding {origin:?}"
            );
            ensure!(
                uri.path() == "/" && uri.query().is_none(),
                "origin header binding {origin:?} must contain only scheme, host and port"
            );
            let host = host(&uri)?.to_ascii_lowercase();
            let port = uri.port_u16().unwrap_or(443);
            ensure!(
                !bindings
                    .iter()
                    .any(|binding| binding.host == host && binding.port == port),
                "duplicate origin header binding {origin:?}"
            );
            let fields = fields
                .as_object()
                .with_context(|| format!("headers for {origin:?} must be a JSON object"))?;
            let mut headers = HeaderMap::with_capacity(fields.len());
            for (name, value) in fields {
                let value = value
                    .as_str()
                    .context("origin header values must be strings")?;
                let name = HeaderName::from_bytes(name.as_bytes())
                    .with_context(|| format!("invalid origin header name {name:?}"))?;
                ensure!(
                    !MANAGED_HEADERS.contains(&name.as_str()),
                    "origin header {name} is managed by the proxy"
                );
                let value = HeaderValue::from_str(value)
                    .with_context(|| format!("invalid value for origin header {name:?}"))?;
                headers.insert(name, value);
            }
            bindings.push(OriginHeaders {
                host,
                port,
                headers,
            });
        }
        Ok(bindings)
    }

    /// Binds fixed headers to their explicit HTTPS origins. Every request and
    /// every redirect hop is re-matched; targets without a binding, and any
    /// plain HTTP target, receive none of these headers. Values may be
    /// credentials; they are never logged.
    pub fn with_headers(mut self, bindings: Vec<OriginHeaders>) -> Self {
        self.headers = bindings;
        self
    }

    fn headers_for(&self, uri: &Uri) -> Option<&HeaderMap> {
        if uri.scheme_str() != Some("https") {
            return None;
        }
        let host = host(uri).ok()?.to_ascii_lowercase();
        let port = uri.port_u16().unwrap_or(443);
        self.headers
            .iter()
            .find(|binding| binding.host == host && binding.port == port)
            .map(|binding| &binding.headers)
    }

    pub fn validate(&self, source: &str) -> Result<Uri> {
        let uri: Uri = source.parse().context("invalid source URI")?;
        ensure!(
            matches!(uri.scheme_str(), Some("http" | "https")),
            "invalid source scheme"
        );
        ensure!(!source.contains(['#', '\\']), "invalid source URI");
        let authority = uri.authority().context("missing source authority")?;
        ensure!(!authority.as_str().contains('@'), "userinfo is forbidden");
        ensure!(
            self.hosts.contains(&host(&uri)?.to_ascii_lowercase()),
            "source host is not allowed"
        );
        Ok(uri)
    }

    pub async fn fetch(
        &self,
        source: &str,
        method: Method,
        range: Option<&str>,
    ) -> Result<Response<Incoming>> {
        let mut source = source.to_owned();
        for hop in 0..=5 {
            let started = Instant::now();
            let uri = self.validate(&source)?;
            let mut response = timeout(TIMEOUT, self.send(&uri, method.clone(), range))
                .await
                .context("origin headers timed out")?
                .context("origin request failed")?;
            let status = response.status().as_u16();
            let elapsed_ms = started.elapsed().as_millis();
            if response.status().is_client_error() || response.status().is_server_error() {
                tracing::warn!(
                    status,
                    hop,
                    range,
                    elapsed_ms,
                    "origin returned an error status"
                );
            } else {
                tracing::debug!(status, hop, range, elapsed_ms, "origin response headers");
            }
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                response
                    .extensions_mut()
                    .insert(FinalTarget(crate::cache::key(&source)));
                response.extensions_mut().insert(FinalUrl(source));
                return Ok(response);
            }
            let location = response
                .headers()
                .get(header::LOCATION)
                .context("redirect without Location")?
                .to_str()?;
            source = if location.starts_with("https://") || location.starts_with("http://") {
                location.to_owned()
            } else {
                url::Url::parse(&source)?.join(location)?.to_string()
            };
        }
        bail!("too many redirects")
    }

    async fn send(
        &self,
        uri: &Uri,
        method: Method,
        range: Option<&str>,
    ) -> Result<Response<Incoming>> {
        let host = host(uri)?;
        let https = uri.scheme_str() == Some("https");
        let port = uri.port_u16().unwrap_or(if https { 443 } else { 80 });

        // Resolve once and connect directly to an approved address.
        let addresses = lookup_host((host, port))
            .await
            .context("resolve origin host")?
            .filter(|address| self.allow_private || public(address.ip()))
            .collect::<Vec<SocketAddr>>();
        if addresses.is_empty() {
            return Err(OriginAddressDenied.into());
        }
        let stream = TcpStream::connect(addresses.as_slice())
            .await
            .context("connect to origin")?;
        let target = uri.path_and_query().map_or("/", |value| value.as_str());
        let target = if target.starts_with('?') {
            format!("/{target}")
        } else {
            target.to_owned()
        };
        let mut request = Request::builder()
            .method(method)
            .uri(target)
            .header(
                header::HOST,
                uri.authority().context("missing authority")?.as_str(),
            )
            .header(header::ACCEPT_ENCODING, "identity");
        if let Some(range) = range {
            request = request.header(header::RANGE, range);
        }
        if let Some(headers) = self.headers_for(uri) {
            for (name, value) in headers {
                request = request.header(name, value);
            }
        }
        let request = request.body(Empty::new())?;
        if https {
            let name = ServerName::try_from(host.to_owned())?;
            send(
                self.tls
                    .connect(name, stream)
                    .await
                    .context("origin TLS handshake")?,
                request,
            )
            .await
        } else {
            send(stream, request).await
        }
    }
}

async fn send<T>(stream: T, request: Request<Empty<bytes::Bytes>>) -> Result<Response<Incoming>>
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(connection);
    Ok(sender.send_request(request).await?)
}

fn host(uri: &Uri) -> Result<&str> {
    Ok(uri
        .host()
        .context("missing host")?
        .trim_start_matches('[')
        .trim_end_matches(']'))
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(
                (a, b, c),
                (0 | 10 | 127 | 224..=255, _, _)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 0, 0 | 2)
                    | (192, 88, 99)
                    | (192, 168, _)
                    | (198, 18 | 19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
            )
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return public(IpAddr::V4(v4));
            }
            let [first, second, ..] = ip.segments();
            // Global unicast only, excluding special-use allocations and transition ranges.
            first & 0xe000 == 0x2000
                && !(first == 0x2001 && (second < 0x0200 || second == 0x0db8))
                && first != 0x2002
                && first & 0xfff0 != 0x3ff0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(json: &str) -> Origin {
        Origin::new(["media.example.com".to_owned()].into_iter().collect(), false)
            .unwrap()
            .with_headers(Origin::parse_headers(json).unwrap())
    }

    #[test]
    fn parses_headers_bound_to_explicit_https_origins() {
        let bindings = Origin::parse_headers(
            r#"{"https://media.example.com":{"Referer":"https://app.example/play"},
                "https://cdn.example.com:8443":{"Cookie":"session=a/b"}}"#,
        )
        .unwrap();
        assert_eq!(bindings.len(), 2);
        let media = bindings
            .iter()
            .find(|binding| binding.host == "media.example.com")
            .unwrap();
        assert_eq!(media.port, 443);
        let cdn = bindings
            .iter()
            .find(|binding| binding.host == "cdn.example.com")
            .unwrap();
        assert_eq!(cdn.port, 8443);
        assert_eq!(cdn.headers.get("cookie").unwrap(), "session=a/b");
    }

    #[test]
    fn empty_object_configures_no_bindings() {
        assert!(Origin::parse_headers("{}").unwrap().is_empty());
    }

    #[test]
    fn rejects_malformed_binding_config() {
        for json in [
            "[]",
            "\"headers\"",
            "{",
            // Plain HTTP must never receive credentials.
            r#"{"http://media.example.com":{"Cookie":"x"}}"#,
            // Bindings are origins, not URLs or authorities with userinfo.
            r#"{"https://media.example.com/path":{"Cookie":"x"}}"#,
            r#"{"https://media.example.com?q=1":{"Cookie":"x"}}"#,
            r#"{"https://user@media.example.com":{"Cookie":"x"}}"#,
            r#"{"media.example.com":{"Cookie":"x"}}"#,
            r#"{"https://media.example.com":{"Cookie":1}}"#,
            r#"{"https://media.example.com":[]}"#,
            r#"{"https://media.example.com":{"Bad Header":"x"}}"#,
            "{\"https://media.example.com\":{\"X-Value\":\"line\\nbreak\"}}",
            // The same host and port must not be bound twice.
            r#"{"https://media.example.com":{},"https://media.example.com:443":{}}"#,
        ] {
            assert!(Origin::parse_headers(json).is_err(), "{json}");
        }
    }

    #[test]
    fn rejects_managed_origin_headers() {
        for name in [
            "Host",
            "range",
            "Accept-Encoding",
            "If-Range",
            "If-None-Match",
            "Connection",
            "Content-Length",
            "Transfer-Encoding",
            "Expect",
        ] {
            let json = format!("{{\"https://media.example.com\":{{\"{name}\":\"x\"}}}}");
            assert!(Origin::parse_headers(&json).is_err(), "{name}");
        }
    }

    #[test]
    fn headers_match_only_the_bound_https_origin() {
        let origin = origin(
            r#"{"https://media.example.com":{"Cookie":"session=a"},
                "https://cdn.example.com:8443":{"Cookie":"session=b"}}"#,
        );
        let matched = |target: &str| {
            origin
                .headers_for(&target.parse().unwrap())
                .and_then(|headers| headers.get("cookie"))
                .map(|value| value.to_str().unwrap().to_owned())
        };
        assert_eq!(matched("https://media.example.com/v.mp4").as_deref(), Some("session=a"));
        // Host matching ignores case; the default port is explicit 443.
        assert_eq!(matched("https://MEDIA.example.com:443/v.mp4").as_deref(), Some("session=a"));
        assert_eq!(matched("https://cdn.example.com:8443/v.mp4").as_deref(), Some("session=b"));
        // A different port, host, or plain HTTP receives nothing.
        assert_eq!(matched("https://media.example.com:8443/v.mp4"), None);
        assert_eq!(matched("https://other.example.com/v.mp4"), None);
        assert_eq!(matched("https://cdn.example.com/v.mp4"), None);
        assert_eq!(matched("http://media.example.com/v.mp4"), None);
        assert_eq!(matched("http://media.example.com:443/v.mp4"), None);
    }

    #[test]
    fn unconfigured_origin_matches_nothing() {
        let origin = origin("{}");
        assert!(
            origin
                .headers_for(&"https://media.example.com/v.mp4".parse().unwrap())
                .is_none()
        );
    }

    /// Test-only loopback PKI (valid until 2126): a CA trusted by the client
    /// and a server leaf with IP SAN 127.0.0.1, used only by the HTTPS test.
    const LOOPBACK_CA: &[u8] = include_bytes!("../tests/fixtures/https-loopback-ca.der");
    const LOOPBACK_CERT: &[u8] = include_bytes!("../tests/fixtures/https-loopback-cert.der");
    const LOOPBACK_KEY: &[u8] = include_bytes!("../tests/fixtures/https-loopback-key.der");

    /// Spawns a real TLS origin on loopback that records received headers.
    /// `/redirect` answers 302 to `redirect` when one is configured.
    async fn spawn_https_origin(
        redirect: Option<String>,
    ) -> (u16, Arc<std::sync::Mutex<Vec<(String, HeaderMap)>>>) {
        let cert = rustls::pki_types::CertificateDer::from(LOOPBACK_CERT.to_vec());
        let key = rustls::pki_types::PrivateKeyDer::try_from(LOOPBACK_KEY).unwrap();
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let records = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = records.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                let log = log.clone();
                let redirect = redirect.clone();
                tokio::spawn(async move {
                    let Ok(stream) = acceptor.accept(stream).await else {
                        return;
                    };
                    let service = hyper::service::service_fn(move |request: Request<Incoming>| {
                        let log = log.clone();
                        let redirect = redirect.clone();
                        async move {
                            let path = request.uri().path().to_owned();
                            log.lock().unwrap().push((path.clone(), request.headers().clone()));
                            let response = if path == "/redirect" {
                                Response::builder()
                                    .status(302)
                                    .header(header::LOCATION, redirect.unwrap())
                                    .body(http_body_util::Full::new(bytes::Bytes::new()))
                                    .unwrap()
                            } else {
                                Response::builder()
                                    .status(200)
                                    .header(header::CONTENT_LENGTH, 2)
                                    .body(http_body_util::Full::new(bytes::Bytes::from_static(b"ok")))
                                    .unwrap()
                            };
                            Ok::<_, std::convert::Infallible>(response)
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        (port, records)
    }

    #[tokio::test]
    async fn https_origin_receives_bound_headers_and_redirects_rematch() {
        let (other_port, other_log) = spawn_https_origin(None).await;
        let (port, log) =
            spawn_https_origin(Some(format!("https://127.0.0.1:{other_port}/final"))).await;
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from(LOOPBACK_CA.to_vec()))
            .unwrap();
        let origin = Origin::with_client_config(
            ["127.0.0.1".to_owned()].into_iter().collect(),
            true,
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
        .with_headers(
            Origin::parse_headers(&format!(
                "{{\"https://127.0.0.1:{port}\":{{\"Cookie\":\"session=abc\"}}}}"
            ))
            .unwrap(),
        );

        // A direct fetch over real TLS delivers the bound credential.
        let response = origin
            .fetch(&format!("https://127.0.0.1:{port}/v.mp4"), Method::GET, None)
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        {
            let entries = log.lock().unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].1.get("cookie").unwrap(), "session=abc");
        }

        // The redirect hop carries the credential to the bound origin only;
        // the unbound port on the same host receives none of it.
        let response = origin
            .fetch(&format!("https://127.0.0.1:{port}/redirect"), Method::GET, None)
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        {
            let entries = log.lock().unwrap();
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[1].0, "/redirect");
            assert_eq!(entries[1].1.get("cookie").unwrap(), "session=abc");
        }
        let other = other_log.lock().unwrap();
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].0, "/final");
        assert!(other[0].1.get("cookie").is_none());
    }
}
