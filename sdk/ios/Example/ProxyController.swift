import AVFoundation
import Foundation
import RsProxyCache

final class ProxyController: ObservableObject {
    @Published var status = "Enter a video URL."
    @Published var downloadStatus = "No download task."
    @Published var cacheStatus = "Published cache status unavailable."
    @Published var player: AVPlayer?
    @Published var cacheFiles: [String] = []
    @Published var busy = false

    private let queue = DispatchQueue(label: "cn.gavinliu.rsproxycache.example")
    private var started = false // Access only on queue.
    private var activeSource: String? // Access only on queue.
    private var activeSourceId: String? // Access only on queue.
    private var activeGeneration = 0 // Access only on queue.
    private var eventContext: UnsafeMutableRawPointer? // Access only on queue until deinit.
    private var cacheRefreshPending = false // Access only on queue.
    private var gapNeedsRefresh = false // Access only on queue.
    private var gapRetryGeneration: Int? // Access only on queue.
    private var playbackInProgress = false // Access only on queue.
    private var downloadInProgress = false // Access only on queue.
    private var generation = 0 // Access only on main thread.
    private var itemObservation: NSKeyValueObservation?
    private var playbackObservation: NSKeyValueObservation?
    let cacheDirectory = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("video", isDirectory: true)

    private func takeString(_ pointer: UnsafeMutablePointer<CChar>?) -> String? {
        guard let pointer = pointer else { return nil }
        defer { rpc_free_string(pointer) }
        return String(cString: pointer)
    }

    private final class EventContext {
        weak var controller: ProxyController?

        init(_ controller: ProxyController) { self.controller = controller }
    }

    private func observeEvents() {
        guard eventContext == nil else { return }
        let context = Unmanaged.passRetained(EventContext(self)).toOpaque()
        if let error = rpc_set_event_callback({ json, context in
            guard let context else { return }
            let observer = Unmanaged<EventContext>.fromOpaque(context).takeUnretainedValue()
            observer.controller?.enqueueEvent(String(cString: json))
        }, context) {
            rpc_free_string(error)
            Unmanaged<EventContext>.fromOpaque(context).release()
        } else {
            eventContext = context
        }
    }

    private func enqueueEvent(_ json: String) {
        guard json.contains("\"event_gap\"") || json.contains("\"request_finished\"") else { return }
        queue.async { [weak self] in
            guard let self,
                  let event = try? JSONDecoder().decode(EventHeader.self, from: Data(json.utf8)),
                  event.type == "event_gap" ||
                    (event.type == "request_finished" &&
                        (activeSourceId == nil || event.sourceId == activeSourceId)) else { return }
            if event.type == "event_gap" { gapNeedsRefresh = true }
            guard !cacheRefreshPending else { return }
            cacheRefreshPending = true
            queue.asyncAfter(deadline: .now() + .milliseconds(100)) { [weak self] in
                guard let self else { return }
                self.cacheRefreshPending = false
                self.refreshPublishedCache()
                self.startGapRetryIfNeeded()
            }
        }
    }

    private struct EventHeader: Decodable {
        let type: String
        let sourceId: String?
    }
    private struct PublishedCache: Decodable {
        let complete: Bool
        let sourceId: String?
    }
    private struct DownloadTask: Decodable { let state: String }

    private func startGapRetryIfNeeded() {
        guard gapNeedsRefresh, gapRetryGeneration != activeGeneration,
              playbackInProgress || downloadInProgress else { return }
        gapRetryGeneration = activeGeneration
        retryPublishedCache(generation: activeGeneration, delay: 1)
    }

    private func retryPublishedCache(generation: Int, delay: Int) {
        queue.asyncAfter(deadline: .now() + .seconds(delay)) { [weak self] in
            guard let self, self.started, self.activeGeneration == generation else { return }
            if self.downloadInProgress, let source = self.activeSource {
                let status = source.withCString { self.takeString(rpc_download_progress($0)) }
                self.updateDownloadActivity(status)
            }
            self.refreshPublishedCache()
            if self.gapNeedsRefresh && (self.playbackInProgress || self.downloadInProgress) {
                self.retryPublishedCache(generation: generation, delay: min(delay * 2, 4))
            } else {
                self.gapRetryGeneration = nil
            }
        }
    }

    private func updateDownloadActivity(_ status: String?) {
        let task = status.flatMap {
            try? JSONDecoder().decode(DownloadTask.self, from: Data($0.utf8))
        }
        downloadInProgress = task?.state == "running"
    }

    func playbackEnded(_ item: AVPlayerItem) {
        guard item === player?.currentItem else { return }
        let current = generation
        queue.async { [weak self] in
            guard let self, self.activeGeneration == current else { return }
            self.playbackInProgress = false
            self.refreshPublishedCache()
        }
    }

    @discardableResult
    private func refreshPublishedCache() -> Bool? {
        guard started, let source = activeSource else { return nil }
        let current = activeGeneration
        let status = source.withCString { takeString(rpc_cache_status($0)) }
        let snapshot = status.flatMap {
            try? JSONDecoder().decode(PublishedCache.self, from: Data($0.utf8))
        }
        if let sourceId = snapshot?.sourceId { activeSourceId = sourceId }
        if snapshot?.complete == true { gapNeedsRefresh = false }
        DispatchQueue.main.async { [weak self] in
            guard let self, current == generation else { return }
            switch snapshot?.complete {
            case true?: cacheStatus = "Published cache complete."
            case false?: cacheStatus = "Published cache incomplete."
            case nil: cacheStatus = "Published cache status unavailable."
            }
        }
        return snapshot?.complete
    }

    deinit {
        if let eventContext {
            rpc_clear_event_callback({ context in
                if let context { Unmanaged<EventContext>.fromOpaque(context).release() }
            }, eventContext)
        }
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
        playbackObservation = nil
        busy = true
        status = "Starting proxy…"
        cacheStatus = "Published cache status unavailable."
        queue.async { [self] in
            if started { rpc_close(); started = false; activeSource = nil }
            activeSourceId = nil
            playbackInProgress = false
            downloadInProgress = false
            gapRetryGeneration = nil
            gapNeedsRefresh = false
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
            activeGeneration = current
            observeEvents()
            refreshPublishedCache()
            let address = input.source.withCString { takeString(rpc_playback_url($0)) }
            playbackInProgress = address != nil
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
                        else if playerStatus == .failed {
                            self.status = "Playback failed. Check the URL and origin hosts."
                            self.playbackEnded(item)
                        }
                    }
                }
                let newPlayer = AVPlayer(playerItem: item)
                player = newPlayer
                playbackObservation = newPlayer.observe(\.timeControlStatus, options: [.new]) { [weak self] player, _ in
                    guard player.timeControlStatus != .paused else { return }
                    self?.queue.async { [weak self] in
                        guard let self, self.activeGeneration == current, self.started else { return }
                        self.playbackInProgress = true
                        self.startGapRetryIfNeeded()
                    }
                }
                newPlayer.play()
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
            updateDownloadActivity(result)
            refreshPublishedCache()
            startGapRetryIfNeeded()
            DispatchQueue.main.async { [self] in
                guard current == generation else { return }
                downloadStatus = result ?? "No download task or proxy unavailable."
            }
        }
    }

    func refreshFiles() {
        queue.async { [self] in
            refreshPublishedCache()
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
        playbackObservation = nil
        cacheStatus = "Published cache status unavailable."
        queue.async { [self] in
            if started { rpc_close(); started = false; activeSource = nil }
            activeSourceId = nil
            playbackInProgress = false
            downloadInProgress = false
            gapRetryGeneration = nil
            gapNeedsRefresh = false
        }
    }
}
