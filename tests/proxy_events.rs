use std::{collections::HashSet, sync::Arc, time::Duration};

use rs_proxy_cache::{cache::Cache, origin::Origin, playback::Playback};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};

#[tokio::test]
async fn cold_hot_and_mixed_ranges_report_actual_bytes() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!("http://{}/video.mp4", upstream.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        for (range, content_range, bytes) in [("0-3", "0-3/8", "abcd"), ("4-7", "4-7/8", "efgh")] {
            let (mut socket, _) = upstream.accept().await.unwrap();
            let headers = read_headers(&mut socket).await;
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains(&format!("range: bytes={range}\r\n")),
                "{headers}"
            );
            let response = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {content_range}\r\nContent-Length: 4\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n{bytes}"
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let directory = tempfile::tempdir().unwrap();
    let playback = Arc::new(Playback::new(
        Cache::open(directory.path().to_owned(), 1024 * 1024, "").unwrap(),
        Origin::new(Origin::parse_hosts("127.0.0.1").unwrap(), true).unwrap(),
    ));
    let mut events = playback.subscribe_events();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(rs_proxy_cache::serve(listener, playback));

    for (range, expected, origin_bytes, local_bytes) in [
        ("0-3", "abcd", 4, 0),
        ("0-7", "abcdefgh", 4, 4),
        ("0-7", "abcdefgh", 0, 8),
    ] {
        let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
        socket.write_all(format!("GET /rpc/v1/{source} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nRange: bytes={range}\r\n\r\n").as_bytes()).await.unwrap();
        let mut response = String::new();
        timeout(Duration::from_secs(5), socket.read_to_string(&mut response))
            .await
            .unwrap()
            .unwrap();
        assert!(response.ends_with(expected), "{response}");
        let mut sequence = Vec::new();
        loop {
            let event = timeout(Duration::from_secs(2), events.recv())
                .await
                .unwrap()
                .unwrap();
            let event = serde_json::to_value(event).unwrap();
            assert_eq!(event["sourceUrl"], url::Url::parse(&source).unwrap().origin().ascii_serialization());
            assert_eq!(event["sourceId"], event["resourceId"]);
            assert_eq!(event["sourceId"].as_str().map(str::len), Some(64));
            let done = event["type"] == "request_finished";
            sequence.push(event);
            if done {
                break;
            }
        }
        assert_eq!(sequence[0]["type"], "request_started");
        let terminal = &sequence.last().unwrap()["payload"];
        assert_eq!(terminal["reason"], "success");
        assert_eq!(
            terminal["originBodyElapsedMs"].is_number(),
            origin_bytes != 0
        );
        let id = &sequence[0]["requestId"];
        assert!(sequence.iter().all(|event| &event["requestId"] == id));
        for (kind, expected) in [("origin_bytes", origin_bytes), ("local_bytes", local_bytes)] {
            let bytes: u64 = sequence
                .iter()
                .filter(|event| event["type"] == kind)
                .map(|event| event["payload"]["deltaBytes"].as_u64().unwrap())
                .sum();
            assert_eq!(bytes, expected, "{sequence:?}");
        }
    }
    origin.await.unwrap();
    server.abort();
}

async fn read_headers(socket: &mut tokio::net::TcpStream) -> String {
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
        headers.push(socket.read_u8().await.unwrap());
    }
    String::from_utf8(headers).unwrap()
}

#[tokio::test]
async fn concurrent_requests_charge_shared_origin_bytes_once() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!("http://{}/video.mp4", upstream.local_addr().unwrap());
    let (release, wait) = tokio::sync::oneshot::channel();
    let origin = tokio::spawn(async move {
        for (range, bytes) in [("0-3", "abcd"), ("8-11", "ijkl"), ("4-7", "efgh")] {
            let (mut socket, _) = upstream.accept().await.unwrap();
            let headers = read_headers(&mut socket).await;
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains(&format!("range: bytes={range}\r\n")),
                "{headers}"
            );
            socket.write_all(format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {range}/12\r\nContent-Length: 4\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            if range == "4-7" {
                wait.await.unwrap();
                socket.write_all(bytes.as_bytes()).await.unwrap();
                return;
            }
            socket.write_all(bytes.as_bytes()).await.unwrap();
        }
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    for (range, expected) in [("0-3", "abcd"), ("8-11", "ijkl")] {
        let mut socket = request_with_range(address, &source, Some(range)).await;
        assert!(read_response(&mut socket).await.ends_with(expected));
        let _ = next_event(&mut events, "request_finished").await;
    }

    let mut first = request_with_range(address, &source, Some("1-8")).await;
    timeout(Duration::from_secs(3), read_headers(&mut first))
        .await
        .unwrap();
    let mut second = request_with_range(address, &source, Some("2-9")).await;
    assert!(
        timeout(Duration::from_millis(100), read_headers(&mut second))
            .await
            .is_err()
    );
    release.send(()).unwrap();
    assert_eq!(read_response(&mut first).await, "bcdefghi");
    assert!(read_response(&mut second).await.ends_with("cdefghij"));

    let mut totals = Vec::new();
    for _ in 0..2 {
        let finished = next_event(&mut events, "request_finished").await;
        assert_eq!(finished.payload["reason"], "success");
        totals.push((
            finished.payload["originBytes"].as_u64().unwrap(),
            finished.payload["localBytes"].as_u64().unwrap(),
        ));
    }
    totals.sort_unstable();
    assert_eq!(totals, [(0, 8), (4, 4)]);
    origin.await.unwrap();
    server.abort();
}

async fn read_response(socket: &mut tokio::net::TcpStream) -> String {
    let mut response = String::new();
    timeout(Duration::from_secs(3), socket.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    response
}

#[tokio::test]
async fn playback_events_omit_credentials_in_source_and_redirect_urls() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", upstream.local_addr().unwrap());
    let source = format!("{base}/source-path-secret/video.mp4?token=source-query-secret");
    let target = format!("{base}/cdn-path-secret/video.mp4?signature=cdn-query-secret");
    let origin = tokio::spawn(async move {
        let (mut socket, _) = upstream.accept().await.unwrap();
        read_headers(&mut socket).await;
        let head = format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        socket.write_all(head.as_bytes()).await.unwrap();
        let (mut socket, _) = upstream.accept().await.unwrap();
        read_headers(&mut socket).await;
        socket.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    let mut socket = request(address, &source).await;
    let _ = read_response(&mut socket).await;
    let mut origin_responses = 0;
    let mut redirects = 0;
    let mut errors = 0;
    loop {
        let event = timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
        let serialized = serde_json::to_string(&event).unwrap();
        for secret in ["source-path-secret", "source-query-secret", "cdn-path-secret", "cdn-query-secret"] {
            assert!(!serialized.contains(secret), "{serialized}");
        }
        match event.kind {
            "origin_response" => {
                origin_responses += 1;
                assert_eq!(event.payload["url"], base);
            }
            "redirect" => {
                redirects += 1;
                assert_eq!(event.payload["fromUrl"], base);
                assert_eq!(event.payload["toUrl"], base);
            }
            "error" => errors += 1,
            "request_finished" => break,
            _ => {}
        }
    }
    assert_eq!((origin_responses, redirects, errors), (2, 1, 1));
    origin.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn denied_redirect_reports_error_before_request_finished() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!("http://{}/video.mp4", upstream.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        let (mut socket, _) = upstream.accept().await.unwrap();
        read_headers(&mut socket).await;
        socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://denied.invalid/movie.mp4\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    let mut socket = request(address, &source).await;
    let mut response = String::new();
    timeout(Duration::from_secs(3), socket.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(response.starts_with("HTTP/1.1 502"));
    let redirect = next_event(&mut events, "redirect").await;
    assert_eq!(redirect.payload["allowed"], false);
    assert_eq!(redirect.payload["targetHost"], "denied.invalid");
    let error = next_event(&mut events, "error").await;
    assert_eq!(error.payload["code"], "origin_host_denied");
    assert_eq!(error.payload["stage"], "validate");
    let finished = next_event(&mut events, "request_finished").await;
    assert_eq!(finished.payload["reason"], "failed");
    assert_eq!(error.request_id, finished.request_id);
    origin.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn untagged_hls_child_does_not_create_a_playback_entry() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!("http://{}/child.m3u8", upstream.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        let (mut socket, _) = upstream.accept().await.unwrap();
        read_headers(&mut socket).await;
        let playlist = "#EXTM3U\n#EXTINF:1,\nsegment.ts\n#EXT-X-ENDLIST\n";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{playlist}",
            playlist.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    let mut socket = request(address, &format!("hls/playlist/{source}")).await;
    let response = read_response(&mut socket).await;
    let started = next_event(&mut events, "request_started").await;
    assert_eq!(started.source_url, None);
    assert_eq!(started.source_id, None);
    let segment = response.lines().find(|line| line.starts_with("/rpc/v1/hls/media/")).unwrap();
    assert!(segment.starts_with("/rpc/v1/hls/media/http://"), "{segment}");
    origin.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn hls_reference_outside_allowlist_reports_non_retryable_denial() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!("http://{}/video.m3u8", upstream.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        let (mut socket, _) = upstream.accept().await.unwrap();
        read_headers(&mut socket).await;
        let playlist = "#EXTM3U\n#EXTINF:1,\nhttps://denied.invalid/seg.ts\n#EXT-X-ENDLIST\n";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{playlist}",
            playlist.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    let mut socket = request(address, &source).await;
    assert!(read_response(&mut socket).await.starts_with("HTTP/1.1 502"));
    let error = next_event(&mut events, "error").await;
    assert_eq!(error.payload["code"], "origin_host_denied");
    assert_eq!(error.payload["stage"], "validate");
    assert_eq!(error.payload["retryable"], false);
    origin.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn reports_partial_bytes_during_stalled_origin_then_client_cancellation() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!("http://{}/video.mp4", upstream.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        let (mut socket, _) = upstream.accept().await.unwrap();
        read_headers(&mut socket).await;
        socket.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-7/8\r\nContent-Length: 8\r\nETag: \"v1\"\r\n\r\nabcd").await.unwrap();
        std::future::pending::<()>().await;
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    let mut socket = request(address, &source).await;
    timeout(Duration::from_secs(3), read_headers(&mut socket))
        .await
        .unwrap();
    let mut partial = [0_u8; 4];
    socket.read_exact(&mut partial).await.unwrap();
    assert_eq!(&partial, b"abcd");
    let progress = next_event(&mut events, "origin_bytes").await;
    assert_eq!(progress.payload["totalBytes"], 4);
    assert!(progress.payload["bytesPerSecond"].as_f64().unwrap() > 0.0);
    drop(socket);
    let finished = next_event(&mut events, "request_finished").await;
    assert_eq!(finished.payload["reason"], "cancelled");
    assert_eq!(finished.payload["originBytes"], 4);
    origin.abort();
    server.abort();
}

async fn start_proxy() -> (
    tempfile::TempDir,
    std::net::SocketAddr,
    rs_proxy_cache::events::EventReceiver,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let directory = tempfile::tempdir().unwrap();
    let playback = Arc::new(
        Playback::new(
            Cache::open(directory.path().to_owned(), 1024 * 1024, "").unwrap(),
            Origin::new(Origin::parse_hosts("127.0.0.1").unwrap(), true).unwrap(),
        )
        .with_fast_metrics(),
    );
    let events = playback.subscribe_events();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(rs_proxy_cache::serve(listener, playback));
    (directory, address, events, server)
}

async fn request(address: std::net::SocketAddr, source: &str) -> tokio::net::TcpStream {
    request_with_range(address, source, None).await
}

async fn request_with_range(
    address: std::net::SocketAddr,
    source: &str,
    range: Option<&str>,
) -> tokio::net::TcpStream {
    let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
    let range = range
        .map(|range| format!("Range: bytes={range}\r\n"))
        .unwrap_or_default();
    socket.write_all(format!("GET /rpc/v1/{source} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n{range}\r\n").as_bytes()).await.unwrap();
    socket
}

async fn next_event(
    events: &mut rs_proxy_cache::events::EventReceiver,
    kind: &str,
) -> rs_proxy_cache::events::Event {
    timeout(Duration::from_secs(3), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.kind == kind {
                return event;
            }
            assert_ne!(event.kind, "request_finished", "Missing {kind}: {event:?}");
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn lagging_listener_keeps_all_admitted_request_terminals() {
    let (_dir, address, mut events, server) = start_proxy().await;
    // The local 400 response produces three events and no network traffic.
    for _ in 0..100 {
        let mut socket = request(address, "http://denied.invalid/video.mp4").await;
        assert!(read_response(&mut socket).await.starts_with("HTTP/1.1 400"));
    }
    let mut started = HashSet::new();
    let mut finished = HashSet::new();
    loop {
        match events.try_recv() {
            Ok(event) if event.kind == "request_started" => {
                started.insert(event.request_id);
            }
            Ok(event) if event.kind == "request_finished" => {
                finished.insert(event.request_id);
            }
            Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => break,
        }
    }
    assert_eq!(finished.len(), 100);
    assert_eq!(started, finished);
    server.abort();
}

#[tokio::test]
async fn malformed_redirect_emits_redirect_and_specific_error() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!("http://{}/video.mp4", upstream.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        let (mut socket, _) = upstream.accept().await.unwrap();
        read_headers(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    let mut socket = request(address, &source).await;
    assert!(read_response(&mut socket).await.starts_with("HTTP/1.1 502"));
    let redirect = next_event(&mut events, "redirect").await;
    assert_eq!(redirect.payload["allowed"], false);
    assert!(redirect.payload["toUrl"].is_null());
    let error = next_event(&mut events, "error").await;
    assert_eq!(error.payload["code"], "redirect_missing_location");
    assert_eq!(error.payload["httpStatus"], 302);
    origin.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn shared_hls_segment_keeps_each_entry_and_reuses_the_same_cache() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", upstream.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        for (media_type, text) in [
            (
                "application/vnd.apple.mpegurl",
                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n/shared.ts\n#EXT-X-ENDLIST\n",
            ),
            (
                "application/vnd.apple.mpegurl",
                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n/shared.ts\n#EXT-X-ENDLIST\n",
            ),
            ("video/mp2t", "abc"),
        ] {
            let (mut socket, _) = upstream.accept().await.unwrap();
            read_headers(&mut socket).await;
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: {media_type}\r\nConnection: close\r\n\r\n{text}", text.len()).as_bytes()).await.unwrap();
        }
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    let mut paths = Vec::new();
    let mut source_ids = Vec::new();
    for name in ["a.m3u8", "b.m3u8"] {
        let mut socket = request(address, &format!("{base}/{name}")).await;
        let response = read_response(&mut socket).await;
        let child = response
            .lines()
            .find(|line| line.starts_with("/rpc/v1/"))
            .unwrap();
        paths.push(child.strip_prefix("/rpc/v1/").unwrap().to_owned());
        let started = next_event(&mut events, "request_started").await;
        source_ids.push(started.source_id.unwrap());
        let _ = next_event(&mut events, "request_finished").await;
    }
    assert_ne!(source_ids[0], source_ids[1]);
    let mut segment_ids = Vec::new();
    for index in 0..paths.len() {
        let mut socket = request(address, &paths[index]).await;
        assert!(read_response(&mut socket).await.ends_with("abc"));
        let started = next_event(&mut events, "request_started").await;
        assert_eq!(started.source_url.as_deref(), Some(base.as_str()));
        assert_eq!(started.url.as_deref(), Some(base.as_str()));
        assert_eq!(started.source_id.as_ref(), Some(&source_ids[index]));
        segment_ids.push(started.resource_id.unwrap());
        let finished = next_event(&mut events, "request_finished").await;
        assert_eq!(
            finished.payload["originBytes"],
            if index == 0 { 3 } else { 0 }
        );
        assert_eq!(
            finished.payload["localBytes"],
            if index == 0 { 0 } else { 3 }
        );
    }
    assert_eq!(segment_ids[0], segment_ids[1]);
    origin.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn saturated_lifecycle_queue_reports_unadmitted_requests() {
    let (_dir, address, mut events, server) = start_proxy().await;
    for _ in 0..300 {
        let mut socket = request(address, "http://denied.invalid/video.mp4").await;
        assert!(read_response(&mut socket).await.starts_with("HTTP/1.1 400"));
    }
    let mut skipped = 0;
    let mut started = HashSet::new();
    let mut failed = HashSet::new();
    let mut finished = HashSet::new();
    while let Ok(event) = events.try_recv() {
        match event.kind {
            "event_gap" => skipped += event.payload["skippedRequests"].as_u64().unwrap() as usize,
            "request_started" => {
                started.insert(event.request_id);
            }
            "error" => {
                failed.insert(event.request_id);
            }
            "request_finished" => {
                finished.insert(event.request_id);
            }
            _ => {}
        }
    }
    assert!(skipped > 0);
    assert_eq!(started.len() + skipped, 300);
    assert_eq!(started, failed);
    assert_eq!(started, finished);
    server.abort();
}

#[tokio::test]
async fn hls_child_links_stay_short_for_long_signed_entries() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!(
        "http://{}/all.m3u8?token={}",
        upstream.local_addr().unwrap(),
        "a".repeat(8192)
    );
    let origin = tokio::spawn(async move {
        let (mut socket, _) = upstream.accept().await.unwrap();
        read_headers(&mut socket).await;
        let playlist = format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n{}#EXT-X-ENDLIST\n",
            "#EXTINF:1,\n/segment.ts\n".repeat(256)
        );
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{playlist}", playlist.len()).as_bytes()).await.unwrap();
    });
    let (_dir, address, _events, server) = start_proxy().await;
    let mut socket = request(address, &source).await;
    let response = read_response(&mut socket).await;
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 200"));
    assert_eq!(
        body.lines()
            .filter(|line| line.starts_with("/rpc/v1/"))
            .count(),
        256
    );
    assert!(
        body.len() < 64 * 1024,
        "rewritten playlist has {} bytes",
        body.len()
    );
    assert!(!body.contains("token="));
    origin.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn truncated_hls_bodies_report_the_upstream_status_and_body_stage() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", upstream.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        for (kind, len) in [
            ("application/vnd.apple.mpegurl", 128),
            ("application/octet-stream", 16),
        ] {
            let (mut socket, _) = upstream.accept().await.unwrap();
            read_headers(&mut socket).await;
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\nshort").as_bytes()).await.unwrap();
        }
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    for source in [format!("{base}/video.m3u8"), format!("hls/key/{base}/key")] {
        let mut socket = request(address, &source).await;
        assert!(read_response(&mut socket).await.starts_with("HTTP/1.1 502"));
        let error = next_event(&mut events, "error").await;
        assert_eq!(error.payload["code"], "body_read_failed");
        assert_eq!(error.payload["stage"], "body");
        assert_eq!(error.payload["httpStatus"], 200);
        let finished = next_event(&mut events, "request_finished").await;
        assert_eq!(finished.payload["reason"], "failed");
    }
    origin.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn hls_reports_origin_body_wait_separately_from_proxy_output() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!("http://{}/video.m3u8", upstream.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        let (mut socket, _) = upstream.accept().await.unwrap();
        read_headers(&mut socket).await;
        let playlist =
            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n/segment.ts\n#EXT-X-ENDLIST\n";
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", playlist.len()).as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        socket.write_all(playlist.as_bytes()).await.unwrap();
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    let mut socket = request(address, &source).await;
    assert!(read_response(&mut socket).await.starts_with("HTTP/1.1 200"));
    let response = next_event(&mut events, "response").await;
    let finished = next_event(&mut events, "request_finished").await;
    let origin_body_ms = finished.payload["originBodyElapsedMs"].as_u64().unwrap();
    assert!(origin_body_ms >= 100, "{finished:?}");
    assert_eq!(response.payload["originBodyElapsedMs"], origin_body_ms);
    assert!(finished.payload["bodyElapsedMs"].as_u64().is_some());
    origin.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn clean_eof_with_short_aes_key_reports_invalid_body_and_source_status() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!("hls/key/http://{}/key", upstream.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        let (mut socket, _) = upstream.accept().await.unwrap();
        read_headers(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nshort")
            .await
            .unwrap();
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    let mut socket = request(address, &source).await;
    assert!(read_response(&mut socket).await.starts_with("HTTP/1.1 502"));
    let error = next_event(&mut events, "error").await;
    assert_eq!(error.payload["stage"], "body");
    assert_eq!(error.payload["code"], "invalid_hls_key_length");
    assert_eq!(error.payload["httpStatus"], 200);
    assert_eq!(error.payload["retryable"], false);
    assert!(error.payload["originBodyElapsedMs"].is_number());
    origin.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn rejected_origin_address_is_distinct_from_rejected_host() {
    let directory = tempfile::tempdir().unwrap();
    let playback = Arc::new(Playback::new(
        Cache::open(directory.path().to_owned(), 1024 * 1024, "").unwrap(),
        Origin::new(Origin::parse_hosts("127.0.0.1").unwrap(), false).unwrap(),
    ));
    let mut events = playback.subscribe_events();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(rs_proxy_cache::serve(listener, playback));
    for (source, http_status, code) in [
        ("http://127.0.0.1/video.mp4", "502", "origin_address_denied"),
        (
            "http://denied.invalid/video.mp4",
            "400",
            "origin_host_denied",
        ),
    ] {
        let mut socket = request(address, source).await;
        assert!(
            read_response(&mut socket)
                .await
                .starts_with(&format!("HTTP/1.1 {http_status}"))
        );
        let error = next_event(&mut events, "error").await;
        assert_eq!(error.payload["code"], code);
        assert_eq!(error.payload["stage"], "validate");
        assert!(error.payload["httpStatus"].is_null());
        assert_eq!(
            next_event(&mut events, "request_finished").await.payload["reason"],
            "failed"
        );
    }
    server.abort();
}

#[tokio::test]
async fn origin_http_failures_are_distinct_from_proxy_responses() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = format!("http://{}/video.mp4", upstream.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        for status in ["403 Forbidden", "502 Bad Gateway"] {
            let (mut socket, _) = upstream.accept().await.unwrap();
            read_headers(&mut socket).await;
            socket
                .write_all(
                    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .unwrap();
        }
    });
    let (_dir, address, mut events, server) = start_proxy().await;
    for status in [403, 502] {
        let mut socket = request(address, &source).await;
        assert!(
            read_response(&mut socket)
                .await
                .starts_with(&format!("HTTP/1.1 {status}"))
        );
        let error = next_event(&mut events, "error").await;
        assert_eq!(error.payload["code"], "origin_http_error");
        assert_eq!(error.payload["httpStatus"], status);
        assert_eq!(error.payload["retryable"], status >= 500);
        let _ = next_event(&mut events, "request_finished").await;
    }

    let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
    socket.write_all(format!("POST /rpc/v1/{source} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").as_bytes()).await.unwrap();
    assert!(read_response(&mut socket).await.starts_with("HTTP/1.1 405"));
    let error = next_event(&mut events, "error").await;
    assert_eq!(error.payload["code"], "http_error");
    assert_eq!(error.payload["httpStatus"], 405);
    origin.await.unwrap();
    server.abort();
}
