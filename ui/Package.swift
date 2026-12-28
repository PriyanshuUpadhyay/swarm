// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "Swarm",
    platforms: [.macOS(.v26)],
    products: [
        .executable(name: "SwarmNotify", targets: ["SwarmNotify"]),
        .executable(name: "SwarmHUD", targets: ["SwarmHUD"]),
        .executable(name: "SwarmApp", targets: ["SwarmApp"]),
        .executable(name: "SwarmName", targets: ["SwarmName"]),
    ],
    targets: [
        .executableTarget(name: "SwarmNotify", swiftSettings: [.swiftLanguageMode(.v6)]),
        .executableTarget(name: "SwarmApp", swiftSettings: [.swiftLanguageMode(.v6)]),
        .executableTarget(name: "SwarmName", swiftSettings: [.swiftLanguageMode(.v6)]),
        .target(name: "SwarmHUDCore", swiftSettings: [.swiftLanguageMode(.v6)]),
        .executableTarget(name: "SwarmHUD", dependencies: ["SwarmHUDCore"], resources: [.embedInCode("Silkscreen-Regular.ttf")], swiftSettings: [.swiftLanguageMode(.v6)]),
        .testTarget(name: "SwarmHUDTests", dependencies: ["SwarmHUDCore", "SwarmHUD"], exclude: ["fixtures"], swiftSettings: [.swiftLanguageMode(.v6)]),
    ]
)
