import AVKit
import SwiftUI

struct ContentView: View {
    @StateObject private var proxy = ProxyController()
    @State private var source = ""
    @State private var hosts = ""
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        NavigationView {
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    TextField("Video URL (MP4 or HLS)", text: $source)
                        .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                        .textFieldStyle(.roundedBorder)
                        .accessibilityIdentifier("sourceURL")
                    TextField("Additional origin hosts (comma-separated)", text: $hosts)
                        .textInputAutocapitalization(.never).autocorrectionDisabled()
                        .textFieldStyle(.roundedBorder)
                    Button("Play through proxy") { proxy.play(source: source, additionalHosts: hosts) }
                        .disabled(proxy.busy)
                        .accessibilityIdentifier("playProxy")
                    if let player = proxy.player {
                        VideoPlayer(player: player).frame(height: 220)
                    } else {
                        Color.black.frame(height: 220).overlay(Text("Video").foregroundColor(.white))
                    }
                    Text(proxy.status).accessibilityIdentifier("proxyStatus")
                    Text("Offline cache").font(.headline)
                    HStack {
                        Button("Download") { proxy.download() }
                        Button("Progress") { proxy.refreshDownload() }
                        Button("Cancel") { proxy.cancelDownload() }
                    }.disabled(proxy.busy)
                    Text(proxy.downloadStatus).font(.caption).textSelection(.enabled)
                    HStack {
                        Text("Cache files").font(.headline)
                        Spacer()
                        Button("Refresh") { proxy.refreshFiles() }
                    }
                    if proxy.cacheFiles.isEmpty { Text("No files found.").font(.caption) }
                    ForEach(proxy.cacheFiles, id: \.self) { file in
                        Text(file).font(.caption).textSelection(.enabled)
                    }
                }.padding()
            }
            .navigationTitle("RsProxyCache")
        }
        .onChange(of: scenePhase) { phase in
            if phase != .active { proxy.player?.pause() }
        }
    }
}
