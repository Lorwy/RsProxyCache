import Foundation

@main
struct InputTests {
    static func main() throws {
        let input = try PlaybackInput(source: " https://media.example.com/video.mp4?token=a%2Fb ", additionalHosts: "cdn.example.com, media.example.com, CDN.example.com")
        precondition(input.source == "https://media.example.com/video.mp4?token=a%2Fb")
        precondition(input.hosts == ["media.example.com", "cdn.example.com"])
        do {
            _ = try PlaybackInput(source: "file:///tmp/video.mp4", additionalHosts: "")
            fatalError("file URL must be rejected")
        } catch PlaybackInput.Error.invalidURL { }
        for source in ["https://media.example.com/a b.mp4", "https://media.example.com/a\\b.mp4",
                       "https://media.example.com/é.mp4"] {
            do {
                _ = try PlaybackInput(source: source, additionalHosts: "")
                fatalError("Unexpected unencoded source: \(source)")
            } catch PlaybackInput.Error.invalidURL { }
        }
        do {
            _ = try PlaybackInput(source: "https://media.example.com/v.mp4", additionalHosts: "https://cdn.example.com")
            fatalError("additional host must not be a URL")
        } catch PlaybackInput.Error.invalidHost { }
        print("Input tests passed")
    }
}
