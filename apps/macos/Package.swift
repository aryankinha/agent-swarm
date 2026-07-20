// swift-tools-version: 6.0

import PackageDescription

let package = Package(
    name: "AgentSwarmMac",
    platforms: [
        .macOS(.v14),
    ],
    products: [
        .executable(name: "AgentSwarm", targets: ["AgentSwarmApp"]),
        .library(name: "AgentSwarmCore", targets: ["AgentSwarmCore"]),
    ],
    targets: [
        .target(name: "AgentSwarmCore"),
        .executableTarget(
            name: "AgentSwarmApp",
            dependencies: ["AgentSwarmCore"]
        ),
        .testTarget(
            name: "AgentSwarmCoreTests",
            dependencies: ["AgentSwarmCore", "AgentSwarmApp"]
        ),
    ]
)
