#if os(macOS)
import CryptoKit
import Foundation
import Security

protocol MacUpdateVerifying {
    func installedTeam() async throws -> String
    func verify(_ file: URL, release: MacUpdateRelease, team: String) async throws
}

struct MacUpdateVerification: MacUpdateVerifying {
    static let identifier = "com.creeperux.sonus.mac"
    static let installation = URL(fileURLWithPath: "/Applications/Sonus.app", isDirectory: true)
    static let developmentMessage = "应用内安装更新需要 /Applications/Sonus.app 中的正式 Developer ID 签名版本。开发版可手动检查和阅读更新说明。"
    private static let developerID = "anchor apple generic and identifier \"\(identifier)\" and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"

    func installedTeam() async throws -> String {
        let flags = SecCSFlags()
        var running: SecCode?
        var staticCode: SecStaticCode?
        var requirement: SecRequirement?
        var info: CFDictionary?
        guard Bundle.main.bundleURL.resolvingSymlinksInPath().path == Self.installation.path,
              Bundle.main.bundleURL.path == Self.installation.path,
              SecCodeCopySelf(flags, &running) == errSecSuccess, let running,
              SecRequirementCreateWithString(Self.developerID as CFString, flags, &requirement) == errSecSuccess,
              let requirement, SecCodeCheckValidity(running, flags, requirement) == errSecSuccess,
              SecCodeCopyStaticCode(running, flags, &staticCode) == errSecSuccess, let staticCode,
              SecCodeCopySigningInformation(staticCode, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
              let team = (info as? [String: Any])?[kSecCodeInfoTeamIdentifier as String] as? String,
              Self.validTeam(team) else { throw MacUpdateError(Self.developmentMessage) }
        try Self.verifyApp(Self.installation, team: team)
        return team
    }

    func verify(_ file: URL, release: MacUpdateRelease, team: String) async throws {
        try Self.verifyDigest(file, release: release)
        guard Self.validTeam(team) else { throw MacUpdateError(Self.developmentMessage) }
        let signature = try Self.run("/usr/sbin/pkgutil", ["--check-signature", file.path], failure: "安装包签名无效。")
        guard Self.hasInstallerLeaf(signature, team: team) else { throw MacUpdateError("安装包未使用同一开发团队的 Developer ID Installer 证书。") }
        let assessment = try Self.run("/usr/sbin/spctl", ["--assess", "--type", "install", "--ignore-cache", "--raw", file.path], failure: "Gatekeeper 未批准安装包，请确认包已经 Apple 公证。")
        guard Self.isNotarized(assessment) else { throw MacUpdateError("无法确认安装包的 Apple 公证结果。") }

        // Only expand after authenticated installer signature, team and Gatekeeper checks.
        let contents = file.deletingLastPathComponent().appendingPathComponent(UUID().uuidString, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: contents) }
        _ = try Self.run("/usr/sbin/pkgutil", ["--expand-full", file.path, contents.path], failure: "无法安全展开安装包以验证内容。")
        let app = try Self.payload(in: contents, release: release)
        try Self.verifyApp(app, team: team)
        let installed = try Self.bundleInfo(Self.installation)
        let candidate = try Self.bundleInfo(app)
        guard let current = installed["CFBundleShortVersionString"].flatMap(MacUpdateVersion.init), release.version > current,
              let oldBuild = installed["CFBundleVersion"].flatMap(Int.init), let newBuild = candidate["CFBundleVersion"].flatMap(Int.init),
              newBuild > oldBuild else { throw MacUpdateError("安装包的版本或构建号未高于已安装版本。") }
    }

    static func verifyDigest(_ file: URL, release: MacUpdateRelease) throws {
        let values = try file.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey, .isSymbolicLinkKey])
        guard values.isRegularFile == true, values.isSymbolicLink == false, let size = values.fileSize, Int64(size) == release.size else {
            throw MacUpdateError("安装包大小与发布资产不符。")
        }
        let handle = try FileHandle(forReadingFrom: file)
        defer { try? handle.close() }
        var hash = SHA256()
        while let chunk = try handle.read(upToCount: 256 * 1024), !chunk.isEmpty { hash.update(data: chunk) }
        let actual = hash.finalize().map { String(format: "%02x", $0) }.joined()
        guard actual == release.sha256 else { throw MacUpdateError("安装包的 SHA-256 不匹配。") }
    }

    static func hasInstallerLeaf(_ data: Data, team: String) -> Bool {
        let leaf = String(decoding: data, as: UTF8.self).components(separatedBy: .newlines)
            .map { $0.trimmingCharacters(in: .whitespaces) }.filter { $0.hasPrefix("1. ") }
        return validTeam(team) && leaf.count == 1 && leaf[0].hasPrefix("1. Developer ID Installer: ") && leaf[0].hasSuffix(" (\(team))")
    }

    static func isNotarized(_ data: Data) -> Bool {
        guard let assessment = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any],
              assessment["assessment:verdict"] as? Bool == true,
              let authority = assessment["assessment:authority"] as? [String: Any] else { return false }
        return authority["assessment:authority:source"] as? String == "Notarized Developer ID"
            && assessment["assessment:override"] == nil && authority["assessment:authority:override"] == nil
    }

    private static func validTeam(_ team: String) -> Bool {
        team.utf8.count == 10 && team.utf8.allSatisfy { (65...90).contains($0) || (48...57).contains($0) }
    }

    private static func verifyApp(_ app: URL, team: String) throws {
        var code: SecStaticCode?
        var requirement: SecRequirement?
        let expression = "\(developerID) and certificate leaf[subject.OU] = \"\(team)\""
        let flags = SecCSFlags(rawValue: kSecCSCheckAllArchitectures | kSecCSCheckNestedCode | kSecCSStrictValidate)
        guard SecStaticCodeCreateWithPath(app as CFURL, [], &code) == errSecSuccess, let code,
              SecRequirementCreateWithString(expression as CFString, [], &requirement) == errSecSuccess, let requirement,
              SecStaticCodeCheckValidity(code, flags, requirement) == errSecSuccess else {
            throw MacUpdateError("Sonus.app 的 Developer ID 签名、应用标识或开发团队校验失败。")
        }
    }

    static func payload(in directory: URL, release: MacUpdateRelease) throws -> URL {
        let fm = FileManager.default
        let payload = directory.appendingPathComponent("Payload")
        let invalid = MacUpdateError("安装包的安装位置、组件或应用内容不符合 Sonus 更新格式。")
        let members = try fm.contentsOfDirectory(at: directory, includingPropertiesForKeys: [.isRegularFileKey, .isDirectoryKey, .isSymbolicLinkKey])
        guard Set(members.map(\.lastPathComponent)) == ["PackageInfo", "Bom", "Payload"] else { throw invalid }
        for member in members {
            let type = try member.resourceValues(forKeys: [.isRegularFileKey, .isDirectoryKey, .isSymbolicLinkKey])
            guard type.isSymbolicLink == false, (member.lastPathComponent == "Payload" ? type.isDirectory : type.isRegularFile) == true else { throw invalid }
        }
        guard try fm.contentsOfDirectory(atPath: payload.path) == ["Sonus.app"] else { throw invalid }
        let xml = try XMLDocument(contentsOf: directory.appendingPathComponent("PackageInfo"), options: [.nodeLoadExternalEntitiesNever])
        guard let root = xml.rootElement(), root.name == "pkg-info", root.attribute(forName: "identifier")?.stringValue == identifier + ".pkg",
              root.attribute(forName: "version")?.stringValue == release.version.description,
              root.attribute(forName: "install-location")?.stringValue == "/Applications",
              root.attribute(forName: "relocatable")?.stringValue == "false", root.attribute(forName: "postinstall-action")?.stringValue == "none",
              try root.nodes(forXPath: ".//scripts | relocate/*").isEmpty,
              root.elements(forName: "bundle").count == 1, let bundle = root.elements(forName: "bundle").first,
              bundle.attribute(forName: "id")?.stringValue == identifier, bundle.attribute(forName: "path")?.stringValue == "./Sonus.app",
              bundle.attribute(forName: "CFBundleShortVersionString")?.stringValue == release.version.description else { throw invalid }
        var enumerationError: Error?
        guard let files = fm.enumerator(at: payload, includingPropertiesForKeys: [.isRegularFileKey, .isDirectoryKey, .isSymbolicLinkKey],
                                        errorHandler: { _, error in enumerationError = error; return false }) else { throw invalid }
        for case let file as URL in files {
            let values = try file.resourceValues(forKeys: [.isRegularFileKey, .isDirectoryKey, .isSymbolicLinkKey])
            guard values.isSymbolicLink == false, values.isRegularFile == true || values.isDirectory == true else { throw invalid }
        }
        if let enumerationError { throw enumerationError }
        let app = payload.appendingPathComponent("Sonus.app")
        let info = try bundleInfo(app)
        guard info["CFBundleIdentifier"] == identifier, info["CFBundleShortVersionString"] == release.version.description,
              info["CFBundleExecutable"] == "SonusMac", info["CFBundlePackageType"] == "APPL",
              let build = info["CFBundleVersion"], build == bundle.attribute(forName: "CFBundleVersion")?.stringValue else { throw invalid }
        let binary = try FileHandle(forReadingFrom: app.appendingPathComponent("Contents/MacOS/SonusMac"))
        defer { try? binary.close() }
        // Thin little-endian 64-bit Mach-O, CPU type and MH_EXECUTE. Fat releases use a different contract.
        let header = [UInt8](try binary.read(upToCount: 32) ?? Data())
        let cpu: UInt8 = release.architecture == .arm64 ? 12 : 7
        guard header.count == 32, header[0..<8].elementsEqual([0xcf, 0xfa, 0xed, 0xfe, cpu, 0, 0, 1]),
              header[12..<16].elementsEqual([2, 0, 0, 0]) else { throw MacUpdateError("包内可执行文件与发布架构不符。") }
        return app
    }

    private static func bundleInfo(_ app: URL) throws -> [String: String] {
        let data = try Data(contentsOf: app.appendingPathComponent("Contents/Info.plist"))
        guard let dict = try PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any] else {
            throw MacUpdateError("无法读取应用版本信息。")
        }
        return dict.compactMapValues { $0 as? String }
    }

    // Fixed system binaries. Collect output before waiting so a full pipe cannot block the child.
    private static func run(_ path: String, _ arguments: [String], failure: String) throws -> Data {
        let process = Process(), pipe = Pipe()
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = arguments
        process.currentDirectoryURL = URL(fileURLWithPath: "/")
        process.environment = ["LC_ALL": "C", "LANG": "C", "PATH": "/usr/bin:/bin:/usr/sbin:/sbin"]
        process.standardOutput = pipe
        process.standardError = pipe
        try process.run()
        let output = pipe.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else { throw MacUpdateError(failure) }
        return output
    }
}
#endif
