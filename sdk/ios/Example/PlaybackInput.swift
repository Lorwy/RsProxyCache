import Foundation

struct PlaybackInput {
    enum Error: Swift.Error { case invalidURL, invalidHost }
    let source: String
    let hosts: [String]

    init(source: String, additionalHosts: String) throws {
        let source = source.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URLComponents(string: source), url.string == source,
              let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme),
              let host = url.host, !host.isEmpty, url.user == nil, url.password == nil,
              url.fragment == nil else { throw Error.invalidURL }
        var hosts = [host.lowercased()]
        for part in additionalHosts.split(separator: ",") {
            let value = part.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            if value.isEmpty { continue }
            guard !value.contains(where: { "/:@?#\\ ".contains($0) }),
                  URLComponents(string: "https://\(value)")?.host == value else {
                throw Error.invalidHost
            }
            if !hosts.contains(value) { hosts.append(value) }
        }
        self.source = source
        self.hosts = hosts
    }
}
