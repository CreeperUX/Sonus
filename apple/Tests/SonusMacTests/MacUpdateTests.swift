#if os(macOS)
import CryptoKit
import Foundation
import Testing
@testable import SonusMac

struct MacUpdateTests {
    private static let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    private static let current = MacUpdateVersion("0.2.0")!
    private static let release = MacUpdateRelease(version: MacUpdateVersion("0.10.0")!, notes: "更新说明", architecture: .arm64,
                                                  assetID: 2, size: 3, sha256: digest)

    private func entry(_ tag: String, names: [String]? = nil, sha: String? = "sha256:" + digest,
                       draft: Bool = false, prerelease: Bool = false) -> MacUpdateFeedEntry {
        let assets = (names ?? [Self.release.filename]).map { MacUpdateFeedEntry.Asset(id: 2, name: $0, size: 3, digest: sha, state: "uploaded") }
        return MacUpdateFeedEntry(tag_name: tag, draft: draft, prerelease: prerelease, body: "更新说明", assets: assets)
    }

    @Test func selectsDedicatedStableMacReleaseAndNativeAsset() throws {
        let ignored = [entry("v9.0.0"), entry("android-v9.0.0"), entry("macos-v9.0.0-test.1"),
                       entry("macos-v9.0.0", draft: true), entry("macos-v9.0.0", prerelease: true),
                       entry("macos-v0.11.0", names: ["setup.exe", "Sonus.apk", "Sonus-macOS-0.11.0-x86_64.pkg"])]
        let feed = ignored + [entry("macos-v0.10.0", names: ["Sonus.apk", Self.release.filename]),
                              entry("macos-v0.9.9", names: ["Sonus-macOS-0.9.9-arm64.pkg"])]
        #expect(try MacUpdateFeedEntry.newest(in: feed, after: Self.current, for: .arm64) == Self.release)
        #expect(try MacUpdateFeedEntry.newest(in: feed, after: Self.current, for: .x86_64)?.version.description == "0.11.0")
        #expect(try MacUpdateFeedEntry.newest(in: feed, after: Self.release.version, for: .arm64) == nil)
        for version in ["1.0", "01.0.0", "1.0.0-beta.1", "1.0.0+build", "1.0.-1", "1.0.0\n", "+1.0.0"] {
            #expect(MacUpdateVersion(version) == nil)
        }
    }

    @Test func requiresUnambiguousDigestAndAsset() {
        let entries = [entry("macos-v0.10.0", sha: nil), entry("macos-v0.10.0", sha: "sha256:123"),
                       entry("macos-v0.10.0", sha: "sha256:" + String(repeating: "z", count: 64)),
                       entry("macos-v0.10.0", names: [Self.release.filename, Self.release.filename])]
        for item in entries {
            #expect(throws: MacUpdateError.self) { try MacUpdateFeedEntry.newest(in: [item], after: Self.current, for: .arm64) }
        }
    }

    @Test func requiresAppleNotarizationAndMatchingInstallerLeaf() throws {
        let team = "12345ABCDE"
        let signature = "  1. Developer ID Installer: Example (12345ABCDE)\n  2. Developer ID Certification Authority"
        #expect(MacUpdateVerification.hasInstallerLeaf(Data(signature.utf8), team: team))
        #expect(!MacUpdateVerification.hasInstallerLeaf(Data(signature.utf8), team: "12345ABCDF"))
        let wrongLeaf = "1. Developer ID Application: Example (12345ABCDE)\n2. Developer ID Installer: Example (12345ABCDE)"
        #expect(!MacUpdateVerification.hasInstallerLeaf(Data(wrongLeaf.utf8), team: team))
        func verdict(_ accepted: Bool, _ source: String, override: Bool = false) throws -> Bool {
            var authority = ["assessment:authority:source": source]
            if override { authority["assessment:authority:override"] = "security disabled" }
            let plist: [String: Any] = ["assessment:verdict": accepted, "assessment:authority": authority]
            return MacUpdateVerification.isNotarized(try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0))
        }
        #expect(try verdict(true, "Notarized Developer ID"))
        #expect(try !verdict(false, "Notarized Developer ID"))
        #expect(try !verdict(true, "Developer ID"))
        #expect(try !verdict(true, "Notarized Developer ID", override: true))
    }

    private final class Fixture: MacUpdateTransport, MacUpdateVerifying {
        var found: MacUpdateRelease? = MacUpdateTests.release
        var checks = 0, downloads = 0, verifications = 0
        var trusted = true
        var bytes = Data("abc".utf8)
        var downloaded: URL?
        func latest(after: MacUpdateVersion, for architecture: MacUpdateArchitecture) async throws -> MacUpdateRelease? {
            checks += 1
            return found
        }
        func download(_ release: MacUpdateRelease, to file: URL) async throws {
            downloads += 1
            downloaded = file
            try bytes.write(to: file)
        }
        func installedTeam() async throws -> String {
            guard trusted else { throw MacUpdateError(MacUpdateVerification.developmentMessage) }
            return "12345ABCDE"
        }
        func verify(_ file: URL, release: MacUpdateRelease, team: String) async throws {
            verifications += 1
            try MacUpdateVerification.verifyDigest(file, release: release)
        }
    }

    @MainActor private func updater(_ fixture: Fixture, defaults: UserDefaults, at date: Date = Date(),
                                    automatic: Bool = true, open: @escaping (URL) -> Void = { _ in }) -> MacUpdater {
        MacUpdater(transport: fixture, verification: fixture, current: "0.2.0", architecture: .arm64, defaults: defaults,
                   now: { date }, allowAutomatic: automatic, openInstaller: { file in open(file) })
    }

    @MainActor @Test func dailyCheckManualOverrideRollbackAndAvailableReminder() async {
        let suite = UUID().uuidString, fixture = Fixture(), date = Date()
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        fixture.found = nil
        let first = updater(fixture, defaults: defaults, at: date)
        defaults.set(false, forKey: MacUpdater.automaticKey)
        await first.checkIfDue()
        #expect(fixture.checks == 0)
        defaults.set(true, forKey: MacUpdater.automaticKey)
        await first.checkIfDue()
        await updater(fixture, defaults: defaults, at: date.addingTimeInterval(22 * 3600)).checkIfDue()
        #expect(fixture.checks == 1)
        await first.checkManually()
        #expect(fixture.checks == 2)
        await updater(fixture, defaults: defaults, at: date.addingTimeInterval(-1)).checkIfDue()
        #expect(fixture.checks == 3)
        fixture.found = Self.release
        await updater(fixture, defaults: defaults, at: date.addingTimeInterval(23 * 3600)).checkIfDue()
        await updater(fixture, defaults: defaults, at: date.addingTimeInterval(23 * 3600 + 1)).checkIfDue()
        #expect(fixture.checks == 5)
    }

    @MainActor @Test func developmentBuildReadsNotesManuallyAndBlocksInstallation() async {
        let suite = UUID().uuidString, fixture = Fixture()
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        await updater(fixture, defaults: defaults, automatic: false).checkIfDue()
        fixture.trusted = false
        let model = updater(fixture, defaults: defaults)
        await model.checkIfDue()
        #expect(fixture.checks == 0)
        await model.checkManually()
        #expect(model.release?.notes == "更新说明")
        #expect(model.installRestriction == MacUpdateVerification.developmentMessage)
        await model.download()
        #expect(fixture.downloads == 0)
    }

    @MainActor @Test func downloadAndRevalidationPrecedeExplicitInstallerHandoff() async throws {
        let suite = UUID().uuidString, fixture = Fixture()
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        var opened: [URL] = []
        let model = updater(fixture, defaults: defaults) { opened.append($0) }
        await model.checkManually()
        await model.installAfterConfirmation()
        #expect(fixture.downloads == 0 && opened.isEmpty)
        fixture.bytes = Data("bad".utf8)
        await model.download()
        #expect(model.phase == .available && model.message.contains("SHA-256"))
        #expect(!FileManager.default.fileExists(atPath: try #require(fixture.downloaded).path))
        fixture.bytes = Data("abc".utf8)
        await model.download()
        #expect(model.phase == .ready && opened.isEmpty)
        let file = try #require(fixture.downloaded)
        try Data("bad".utf8).write(to: file, options: .atomic)
        await model.installAfterConfirmation()
        #expect(opened.isEmpty && model.phase == .available)
        #expect(!FileManager.default.fileExists(atPath: file.path))
        await model.download()
        await model.installAfterConfirmation()
        await model.installAfterConfirmation()
        #expect(model.phase == .opened && opened.count == 1 && fixture.verifications == 5)
        if let file = opened.first { try FileManager.default.removeItem(at: file.deletingLastPathComponent()) }
    }

    @Test func actualSystemVerifierRejectsUnsignedLocalPackageEvenWithCorrectDigest() async throws {
        let fm = FileManager.default, root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? fm.removeItem(at: root) }
        let file = root.appendingPathComponent(Self.release.filename)
        let build = Process()
        build.executableURL = URL(fileURLWithPath: "/usr/bin/pkgbuild")
        build.arguments = ["--nopayload", "--identifier", MacUpdateVerification.identifier + ".pkg", "--version", "0.10.0", file.path]
        build.standardOutput = FileHandle.nullDevice
        try build.run()
        build.waitUntilExit()
        try #require(build.terminationStatus == 0)
        let bytes = try Data(contentsOf: file) // Tiny, locally generated no-payload test fixture.
        let digest = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
        let release = MacUpdateRelease(version: Self.release.version, notes: "", architecture: .arm64, assetID: 2,
                                       size: Int64(bytes.count), sha256: digest)
        try MacUpdateVerification.verifyDigest(file, release: release)
        await #expect(throws: MacUpdateError.self) { try await MacUpdateVerification().verify(file, release: release, team: "12345ABCDE") }
        await #expect(throws: MacUpdateError.self) { try await MacUpdateVerification().installedTeam() }
    }

    @Test func validatesInnerPackageMetadataAndExecutableArchitecture() throws {
        let fm = FileManager.default, root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let app = root.appendingPathComponent("Payload/Sonus.app"), contents = app.appendingPathComponent("Contents")
        try fm.createDirectory(at: contents.appendingPathComponent("MacOS"), withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: root) }
        let xml = """
        <pkg-info identifier="com.creeperux.sonus.mac.pkg" version="0.10.0" install-location="/Applications" relocatable="false" postinstall-action="none"><bundle id="com.creeperux.sonus.mac" path="./Sonus.app" CFBundleShortVersionString="0.10.0" CFBundleVersion="3"/><relocate/></pkg-info>
        """
        let metadata = root.appendingPathComponent("PackageInfo")
        try Data(xml.utf8).write(to: metadata)
        try Data().write(to: root.appendingPathComponent("Bom"))
        let info = ["CFBundleIdentifier": MacUpdateVerification.identifier, "CFBundleVersion": "3", "CFBundleShortVersionString": "0.10.0",
                    "CFBundleExecutable": "SonusMac", "CFBundlePackageType": "APPL"]
        try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0).write(to: contents.appendingPathComponent("Info.plist"))
        var header = Data([0xcf, 0xfa, 0xed, 0xfe, 12, 0, 0, 1, 0, 0, 0, 0, 2, 0, 0, 0] + Array(repeating: 0, count: 16))
        let binary = contents.appendingPathComponent("MacOS/SonusMac")
        try header.write(to: binary)
        #expect(try MacUpdateVerification.payload(in: root, release: Self.release).path == app.path)
        let substitutions = [("/Applications", "/tmp"), ("0.10.0", "0.2.0"), ("com.creeperux.sonus.mac", "other.app"),
                             ("<relocate/>", "<relocate><bundle id=\"other\"/></relocate>"), ("<relocate/>", "<scripts/>" )]
        for (original, bad) in substitutions {
            try Data(xml.replacingOccurrences(of: original, with: bad).utf8).write(to: metadata)
            #expect(throws: MacUpdateError.self) { try MacUpdateVerification.payload(in: root, release: Self.release) }
        }
        try Data(xml.utf8).write(to: metadata)
        let link = contents.appendingPathComponent("link")
        try fm.createSymbolicLink(at: link, withDestinationURL: root)
        #expect(throws: MacUpdateError.self) { try MacUpdateVerification.payload(in: root, release: Self.release) }
        try fm.removeItem(at: link)
        header[4] = 7
        try header.write(to: binary)
        #expect(throws: MacUpdateError.self) { try MacUpdateVerification.payload(in: root, release: Self.release) }
    }
}
#endif
