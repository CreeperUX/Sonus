// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "SonusApple",
    defaultLocalization: "zh-Hans",
    platforms: [.macOS(.v14), .iOS(.v17)],
    products: [
        .library(name: "SonusCore", targets: ["SonusCore"]),
        .executable(name: "SonusMac", targets: ["SonusMac"])
    ],
    targets: [
        .target(name: "SonusCore"),
        .executableTarget(name: "SonusMac", dependencies: ["SonusCore"]),
        .testTarget(name: "SonusCoreTests", dependencies: ["SonusCore"]),
        .testTarget(name: "SonusMacTests", dependencies: ["SonusMac", "SonusCore"])
    ]
)
