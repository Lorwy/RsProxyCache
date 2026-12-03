import AVFoundation
import Foundation
import RsProxyCache

final class ProxyController: ObservableObject {
    @Published var status = "Enter a video URL."
    @Published var downloadStatus = "No download task."
    @Published var player: AVPlayer?
    @Published var cacheFiles: [String] = []
    @Published var busy = false

    private let queue = DispatchQueue(label: "cn.gavinliu.rsproxycache.example")
    private var started = false // Access only on queue.
    private var activeSource: String? // Access only on queue.
    private var generation = 0 // Access only on main thread.
    private var itemObservation: NSKeyValueObservation?
    let cacheDirectory = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("video", isDirectory: true)

    private func takeString(_ pointer: UnsafeMutablePointer<CChar>?) -> String? {
        guard let pointer = pointer else { return nil }
        defer { rpc_free_string(pointer) }
        return String(cString: pointer)
    }

    func play(source: String, additionalHosts: String) {
        let input: PlaybackInput
        do {
            input = try PlaybackInput(source: source, additionalHosts: additionalHosts)
        } catch {
            status = "Enter an HTTP(S) URL and valid additional host names."
            return
        }
        generation += 1
        let current = generation
        player?.pause()
        player = nil
        itemObservation = nil
        busy = true
        status = "Starting proxy…"
        queue.async { [self] in
            if started { rpc_close(); started = false; activeSource = nil }
            let error = input.hosts.joined(separator: ",").withCString { hosts in
                cacheDirectory.path.withCString { directory in
                    takeString(rpc_start(directory, 64 * 1024 * 1024, hosts, nil, nil))
                }
            }
            guard error == nil else {
                DispatchQueue.main.async { [self] in
                    guard current == generation else { return }
                    busy = false
                    status = "Proxy could not start: \(error!)"
                }
                return
            }
            started = true
            activeSource = input.source
            let address = input.source.withCString { takeString(rpc_playback_url($0)) }
            DispatchQueue.main.async { [self] in
                guard current == generation else { return }
                busy = false
                guard let address = address, let url = URL(string: address) else {
                    status = "Could not generate a proxy URL."
                    return
                }
                let item = AVPlayerItem(url: url)
                itemObservation = item.observe(\.status, options: [.initial, .new]) { [weak self] item, _ in
                    let playerStatus = item.status
                    DispatchQueue.main.async {
                        guard let self = self, current == self.generation else { return }
                        if playerStatus == .readyToPlay { self.status = "Ready to play." }
                        else if playerStatus == .failed { self.status = "Playback failed. Check the URL and origin hosts." }
                    }
                }
                player = AVPlayer(playerItem: item)
                player?.play()
                status = "Preparing playback…"
                downloadStatus = "No download task."
            }
        }
    }

    func download() { downloadAction(.start) }
    func cancelDownload() { downloadAction(.cancel) }
    func refreshDownload() { downloadAction(.progress) }

    private enum DownloadAction { case start, cancel, progress }
    private func downloadAction(_ action: DownloadAction) {
        let current = generation
        queue.async { [self] in
            guard started, let source = activeSource else {
                DispatchQueue.main.async { [self] in
                    guard current == generation else { return }
                    downloadStatus = "Start playback first."
                }
                return
            }
            let result = source.withCString { value -> String? in
                switch action {
                case .start: return takeString(rpc_download_start(value, 0))
                case .cancel: return takeString(rpc_download_cancel(value))
                case .progress: return takeString(rpc_download_progress(value))
                }
            }
            DispatchQueue.main.async { [self] in
                guard current == generation else { return }
                downloadStatus = result ?? "No download task or proxy unavailable."
            }
        }
    }

    func refreshFiles() {
        queue.async { [self] in
            let manager = FileManager.default
            let keys: [URLResourceKey] = [.isRegularFileKey, .fileSizeKey]
            let enumerator = manager.enumerator(at: cacheDirectory, includingPropertiesForKeys: keys)
            var files: [String] = []
            while let url = enumerator?.nextObject() as? URL {
                guard let info = try? url.resourceValues(forKeys: Set(keys)), info.isRegularFile == true else { continue }
                let path = String(url.path.dropFirst(cacheDirectory.path.count + 1))
                files.append("\(path) — \(info.fileSize ?? 0) bytes")
            }
            DispatchQueue.main.async { [self] in cacheFiles = files.sorted() }
        }
    }

    func shutdown() {
        generation += 1
        player?.pause()
        player = nil
        itemObservation = nil
        queue.async { [self] in
            if started { rpc_close(); started = false; activeSource = nil }
        }
    }
}
