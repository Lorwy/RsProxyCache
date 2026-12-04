"""Live verification of 302 redirect support against real local servers.

Topology (all loopback, no external network):
  scheduler  http://127.0.0.1:<port>   issues 302s, like a CDN scheduling API
  node       http://localhost:<port>   also reachable as node-a.localhost /
             node-b.localhost (macOS resolves *.localhost to loopback),
             simulating distinct CDN node hostnames.

Each scenario starts a fresh proxy process with its own cache directory and
RPC_ORIGIN_HOSTS configuration, then asserts status codes, body bytes and
which origin hosts were actually contacted.

Run: cargo build --locked && python3 .scratch/wildcard-origin-hosts/redirect_demo.py
"""

import contextlib
import http.client
import http.server
import os
from pathlib import Path
import re
import subprocess
import tempfile
import threading
import time
import urllib.parse

REPO = Path(__file__).resolve().parents[2]
BINARY = REPO / "target/debug/rs-proxy-cache"
DATA = bytes(range(256)) * 4  # 1 KiB
# Distinct content for the "new signature" version in scenario 9; differs in
# every byte (including the first 100) so stitched stale cache cannot pass.
DATA2 = bytes(b ^ 0xFF for b in range(256)) * 4


class Origin(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_HEAD(self):
        self.send_response(200)
        self.send_header("Content-Length", str(len(DATA)))
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("ETag", '"demo-v1"')
        self.send_header("Content-Type", "video/mp4")
        self.end_headers()

    def do_GET(self):
        server = self.server
        server.hits.append((self.headers.get("Host", ""), self.path, self.headers.get("Range", "")))
        route = server.routes.get(self.path.split("?")[0])
        if route is None:
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        kind, target = route
        if kind == "redirect":
            self.send_response(302)
            self.send_header("Location", target(self))
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        # kind in ("data", "versioned"): serve bytes with single-range support
        # and a strong ETag. "versioned" picks content by the ?v= parameter but
        # keeps the SAME ETag, so only the final URL identity changes.
        payload = DATA
        if kind == "versioned":
            query = urllib.parse.parse_qs(self.path.partition("?")[2])
            payload = DATA if query.get("v", ["0"])[0] == "0" else DATA2
        range_header = self.headers.get("Range")
        body = payload
        if range_header:
            closed = re.fullmatch(r"bytes=(\d+)-(\d*)", range_header)
            suffix = re.fullmatch(r"bytes=-(\d+)", range_header)
            if closed:
                start = int(closed[1])
                end = int(closed[2]) if closed[2] else len(payload) - 1
            elif suffix:
                start, end = len(payload) - int(suffix[1]), len(payload) - 1
            else:
                self.send_response(400)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            end = min(end, len(payload) - 1)
            body = payload[start:end + 1]
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{end}/{len(payload)}")
        else:
            self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("ETag", '"demo-v1"')
        self.send_header("Content-Type", "video/mp4")
        self.end_headers()
        self.wfile.write(body)


def serve(routes):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Origin)
    server.routes = routes
    server.hits = []
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class Proxy:
    def __init__(self, root, hosts, private=True):
        self.log = Path(root) / "proxy.log"
        cache = Path(root) / "cache"
        with self.log.open("wb") as sink:
            self.process = subprocess.Popen(
                [str(BINARY)],
                env={**os.environ,
                     "RPC_LISTEN": "127.0.0.1:0",
                     "RPC_ORIGIN_HOSTS": hosts,
                     "RPC_ALLOW_PRIVATE_ORIGINS": str(private).lower(),
                     "RPC_CACHE_DIR": str(cache),
                     "RPC_CACHE_BYTES": "1048576",
                     "RPC_LOG_LEVEL": "info"},
                stderr=sink,
            )
        deadline = time.monotonic() + 5
        while True:
            text = self.log.read_text(errors="replace")
            ready = re.search(r"listening on configured address listen=127\.0\.0\.1:(\d+)", text)
            if ready:
                self.port = int(ready[1])
                return
            if self.process.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError(f"proxy failed to start:\n{text}")
            time.sleep(0.01)

    def get(self, source, byte_range=None):
        headers = {"Range": f"bytes={byte_range}"} if byte_range else {}
        with contextlib.closing(http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)) as conn:
            conn.request("GET", "/rpc/v1/" + source, headers=headers)
            response = conn.getresponse()
            return response.status, response.read()

    def stop(self):
        self.process.terminate()
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=5)


def main():
    scheduler = serve({})
    node = serve({})
    sched_port = scheduler.server_address[1]
    node_port = node.server_address[1]
    sched = f"http://127.0.0.1:{sched_port}"
    token = iter(range(1000))
    version = iter(range(2))

    scheduler.routes = {
        "/stable.mp4": ("redirect", lambda h: f"http://localhost:{node_port}/stable.mp4"),
        "/signed.mp4": ("redirect", lambda h: f"http://node-a.localhost:{node_port}/signed.mp4?token={next(token)}"),
        "/versioned.mp4": ("redirect", lambda h: f"http://node-a.localhost:{node_port}/versioned.mp4?v={next(version, 1)}"),
        "/chain.mp4": ("redirect", lambda h: f"http://node-a.localhost:{node_port}/hop"),
        "/loop.mp4": ("redirect", lambda h: f"{sched}/loop.mp4"),
    }
    node.routes = {
        "/stable.mp4": ("data", None),
        "/signed.mp4": ("data", None),
        "/versioned.mp4": ("versioned", None),
        "/final.mp4": ("data", None),
        "/hop": ("redirect", lambda h: f"http://node-b.localhost:{node_port}/final.mp4"),
    }

    results = []

    def scenario(name, hosts, checks, private=True):
        scheduler.hits.clear()
        node.hits.clear()
        with tempfile.TemporaryDirectory(prefix="rpc-demo-") as root:
            proxy = Proxy(root, hosts, private)
            try:
                ok, detail = checks(proxy)
            finally:
                proxy.stop()
        results.append((name, ok, detail))
        print(f"{'PASS' if ok else 'FAIL'}  {name}: {detail}")

    def expect(status, body=None, byte_range=None, path="/stable.mp4"):
        def check(proxy):
            got_status, got_body = proxy.get(sched + path, byte_range)
            ok = got_status == status and (body is None or got_body == body)
            return ok, f"GET {path} -> {got_status} (expect {status}), {len(got_body)} bytes"
        return check

    def _denied_redirect(p):
        status, _ = p.get(sched + "/stable.mp4")
        ok = status == 502 and not node.hits
        return ok, f"status={status}, scheduler hits={len(scheduler.hits)}, node hits={len(node.hits)}"

    # 1. Exact allowlist covering only the scheduler: the 302 target is denied.
    scenario("exact-scheduler-only denies redirect target", "127.0.0.1", _denied_redirect)

    # 2. Exact allowlist covering both hosts: plays, seeks, and reuses cache.
    def _exact_both(p):
        s1, b1 = p.get(sched + "/stable.mp4")
        s2, b2 = p.get(sched + "/stable.mp4", "100-199")
        time.sleep(0.5)  # let the whole-file cache commit
        hits_before = len(node.hits)
        s3, b3 = p.get(sched + "/stable.mp4")
        ok = (s1, b1) == (200, DATA) and (s2, b2) == (206, DATA[100:200]) \
            and (s3, b3) == (200, DATA) and len(node.hits) == hits_before
        return ok, (f"play={s1}, seek={s2}, replay={s3}, "
                    f"node hits {hits_before}->{len(node.hits)} (stable URL cache reuse)")
    scenario("exact both hosts plays seeks and caches", "127.0.0.1,localhost", _exact_both)

    # 3. Wildcard rule matches the redirect target subdomain.
    scenario("wildcard matches redirect subdomain", "127.0.0.1,*.localhost",
             expect(200, DATA, path="/signed.mp4"))

    # 4. Wildcard does NOT match the apex host (localhost vs *.localhost).
    scenario("wildcard excludes apex host", "127.0.0.1,*.localhost", _denied_redirect)

    # 5. Exact + wildcard rules allow the scheduler and random node subdomains,
    #    including a two-hop chain across three hosts.
    def _star_chain(p):
        s1, b1 = p.get(sched + "/signed.mp4")
        s2, b2 = p.get(sched + "/chain.mp4")
        hosts_seen = sorted({h.split(":")[0] for h, _, _ in node.hits})
        ok = (s1, b1) == (200, DATA) and (s2, b2) == (200, DATA) \
            and hosts_seen == ["node-a.localhost", "node-b.localhost"]
        return ok, f"signed={s1}, chain={s2}, node hosts={hosts_seen}"
    scenario("exact plus wildcard allows multi-hop chain", "127.0.0.1,*.localhost", _star_chain)

    # 6. `*` still blocks private addresses by default.
    def _star_private(p):
        status, _ = p.get(sched + "/stable.mp4")
        ok = status == 502 and not node.hits
        return ok, f"status={status}, node hits={len(node.hits)} (address filter independent of hosts)"
    scenario("star keeps private-address filter", "*", _star_private, private=False)

    # 7. Redirect loop is cut off after the hop limit.
    scenario("redirect loop fails after hop limit", "127.0.0.1", expect(502, path="/loop.mp4"))

    # 8. Full-file replay reuses the cache even when the 302 signature changes:
    #    a complete local file is served without any origin revalidation.
    def _signed_full_replay(p):
        s1, b1 = p.get(sched + "/signed.mp4")
        time.sleep(0.5)  # let the whole-file cache commit
        hits_before = len(node.hits)
        s2, b2 = p.get(sched + "/signed.mp4")
        ok = (s1, b1) == (200, DATA) and (s2, b2) == (200, DATA) \
            and len(node.hits) == hits_before
        return ok, (f"play={s1}, replay={s2}, node hits {hits_before}->{len(node.hits)} "
                    f"(complete cache served without origin)")
    scenario("full replay hits cache despite signature change", "127.0.0.1,*.localhost", _signed_full_replay)

    # 9. Partial cache + changed signature: gap-fill revalidates against the
    #    final URL. The first resolve serves v0 bytes; every later resolve
    #    serves DIFFERENT v1 bytes under the SAME strong ETag, so stitching
    #    stale cached bytes fails the body assertion. After invalidation the
    #    proxy re-resolves the entry and must refetch the full range from 0.
    def _signed_partial_gap(p):
        s1, b1 = p.get(sched + "/versioned.mp4", "0-99")
        time.sleep(0.5)
        hits_before = len(node.hits)
        s2, b2 = p.get(sched + "/versioned.mp4")
        refetch = node.hits[hits_before:]
        full_range = bool(refetch) and refetch[-1][2].startswith("bytes=0-")
        ok = (s1, b1) == (206, DATA[:100]) and (s2, b2) == (200, DATA2) and full_range
        return ok, (f"partial={s1}, full={s2}, refetch ranges={[r for _, _, r in refetch]} "
                    f"(new-version bytes prove stale cache invalidated)")
    scenario("partial cache invalidated by signature change", "127.0.0.1,*.localhost", _signed_partial_gap)

    # 10. Standalone startup refuses `*` combined with private origins
    #     (review P1): rejected before any network request.
    with tempfile.TemporaryDirectory(prefix="rpc-demo-") as root:
        try:
            proxy = Proxy(root, "*", private=True)
            proxy.stop()
            ok, detail = False, "startup unexpectedly succeeded"
        except RuntimeError as error:
            ok = "cannot be combined" in str(error)
            detail = "startup rejected before serving"
    results.append(("star plus private rejected at startup", ok, detail))
    print(f"{'PASS' if ok else 'FAIL'}  star plus private rejected at startup: {detail}")

    failed = [name for name, ok, _ in results if not ok]
    print(f"\n{len(results) - len(failed)}/{len(results)} scenarios passed")
    raise SystemExit(1 if failed else 0)


if __name__ == "__main__":
    main()