import RsProxyCache

@main
struct LinkCheck {
    static func main() throws {
        let client = RsProxyCacheClient.shared
        try client.setMetricsIntervalMs(500)
        try client.setEventListener { _ in }
        try client.setLogListener(minimumLevel: .warn) { _ in }
        try client.start(
            directory: "/tmp/rpc",
            capacityBytes: 1024,
            originHosts: ["example.com"],
            originHeaders: ["https://example.com": ["Referer": "https://app.example"]],
            cacheScope: "link-check"
        )
        let source = "https://example.com/video.mp4"
        _ = client.playbackUrl(for: source)
        _ = client.cacheStatus(for: source)
        _ = client.startDownload(source: source)
        _ = client.downloadProgress(for: source)
        _ = client.cancelDownload(for: source)
        client.clearLogListener()
        client.clearEventListener()
        client.close()
    }
}
