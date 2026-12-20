#if os(macOS)
import Foundation

struct MacUpdateError: LocalizedError {
    let errorDescription: String?
    init(_ message: String) { errorDescription = message }
}

struct MacUpdateVersion: Comparable, CustomStringConvertible {
    let description: String
    private let parts: [Int]

    init?(_ string: String) {
        let fields = string.split(separator: ".", omittingEmptySubsequences: false)
        let numbers = fields.compactMap { Int($0) }
        guard fields.count == 3, numbers.count == 3, numbers.allSatisfy({ $0 >= 0 }),
              numbers.map(String.init).joined(separator: ".") == string else { return nil }
        description = string
        parts = numbers
    }

    static func < (lhs: Self, rhs: Self) -> Bool { lhs.parts.lexicographicallyPrecedes(rhs.parts) }
}

enum MacUpdateArchitecture: String {
    case arm64, x86_64

    static var current: Self {
        // Rosetta processes also report hw.optional.arm64 on Apple Silicon.
        var arm: Int32 = 0
        var length = MemoryLayout.size(ofValue: arm)
        sysctlbyname("hw.optional.arm64", &arm, &length, nil, 0)
        return arm == 1 ? .arm64 : .x86_64
    }
}

struct MacUpdateRelease: Equatable {
    let version: MacUpdateVersion
    let notes: String
    let architecture: MacUpdateArchitecture
    let assetID: Int64
    let size: Int64
    let sha256: String
    var filename: String { Self.filename(version, architecture) }
    static func filename(_ version: MacUpdateVersion, _ architecture: MacUpdateArchitecture) -> String {
        "Sonus-macOS-\(version)-\(architecture.rawValue).pkg"
    }
}

struct MacUpdateFeedEntry: Decodable {
    struct Asset: Decodable {
        let id: Int64
        let name: String
        let size: Int64
        let digest: String?
        let state: String
    }
    let tag_name: String
    let draft: Bool
    let prerelease: Bool
    let body: String?
    let assets: [Asset]

    static func newest(in entries: [Self], after current: MacUpdateVersion, for architecture: MacUpdateArchitecture) throws -> MacUpdateRelease? {
        var latest: (MacUpdateVersion, Self, [Asset])?
        for entry in entries where !entry.draft && !entry.prerelease && entry.tag_name.hasPrefix("macos-v") {
            guard let version = MacUpdateVersion(String(entry.tag_name.dropFirst(7))), version > current else { continue }
            let matches = entry.assets.filter { $0.name == MacUpdateRelease.filename(version, architecture) }
            guard !matches.isEmpty, latest.map({ version > $0.0 }) ?? true else { continue }
            latest = (version, entry, matches)
        }
        guard let (version, entry, assets) = latest else { return nil }
        guard assets.count == 1, let asset = assets.first, asset.state == "uploaded", asset.id > 0,
              (1...536_870_912).contains(asset.size), let digest = asset.digest, digest.hasPrefix("sha256:") else {
            throw MacUpdateError("macOS 发布资产不完整，无法验证安装包。")
        }
        let hex = String(digest.dropFirst(7))
        guard hex.utf8.count == 64, hex.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else {
            throw MacUpdateError("macOS 发布资产缺少有效的 SHA-256。")
        }
        return MacUpdateRelease(version: version, notes: entry.body ?? "", architecture: architecture,
                                assetID: asset.id, size: asset.size, sha256: hex)
    }
}

protocol MacUpdateTransport {
    func latest(after: MacUpdateVersion, for architecture: MacUpdateArchitecture) async throws -> MacUpdateRelease?
    func download(_ release: MacUpdateRelease, to file: URL) async throws
}

final class MacUpdateGitHub: NSObject, MacUpdateTransport, URLSessionTaskDelegate {
    private static let releases = "https://api.github.com/repos/CreeperUX/Sonus/releases"
    private let session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.urlCredentialStorage = nil
        config.httpShouldSetCookies = false
        config.urlCache = nil
        config.timeoutIntervalForRequest = 30
        config.timeoutIntervalForResource = 900
        return URLSession(configuration: config)
    }()

    func latest(after version: MacUpdateVersion, for architecture: MacUpdateArchitecture) async throws -> MacUpdateRelease? {
        var entries: [MacUpdateFeedEntry] = []
        for page in 1...20 {
            let query = request("\(Self.releases)?per_page=100&page=\(page)", accept: "application/vnd.github+json")
            let (data, response) = try await session.data(for: query, delegate: self)
            try requireSuccess(response)
            let batch = try JSONDecoder().decode([MacUpdateFeedEntry].self, from: data)
            entries += batch
            if batch.count < 100 { return try MacUpdateFeedEntry.newest(in: entries, after: version, for: architecture) }
        }
        throw MacUpdateError("GitHub 版本列表过长，未能确认最新版本。")
    }

    func download(_ release: MacUpdateRelease, to file: URL) async throws {
        let query = request("\(Self.releases)/assets/\(release.assetID)", accept: "application/octet-stream")
        let (temporary, response) = try await session.download(for: query, delegate: self)
        defer { try? FileManager.default.removeItem(at: temporary) }
        try requireSuccess(response)
        try FileManager.default.moveItem(at: temporary, to: file)
    }

    private func request(_ url: String, accept: String) -> URLRequest {
        var request = URLRequest(url: URL(string: url)!)
        request.setValue(accept, forHTTPHeaderField: "Accept")
        request.setValue("SonusMac", forHTTPHeaderField: "User-Agent")
        request.setValue("2022-11-28", forHTTPHeaderField: "X-GitHub-Api-Version")
        return request
    }

    private func requireSuccess(_ response: URLResponse) throws {
        guard let http = response as? HTTPURLResponse, http.statusCode == 200 else {
            throw MacUpdateError("GitHub 未能返回更新资料（HTTP \((response as? HTTPURLResponse)?.statusCode ?? 0)）。")
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        let hosts = ["api.github.com", "release-assets.githubusercontent.com", "objects.githubusercontent.com"]
        guard let url = request.url, url.scheme == "https", let host = url.host, hosts.contains(host),
              url.user == nil, url.password == nil, url.port == nil || url.port == 443 else { completionHandler(nil); return }
        completionHandler(request)
    }
}
#endif
