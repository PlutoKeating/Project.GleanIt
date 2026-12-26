// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "GleanItMac",
    defaultLocalization: "zh-Hans",
    platforms: [.macOS(.v14)],
    products: [
        .executable(name: "GleanItMac", targets: ["GleanItMac"]),
    ],
    targets: [
        // 一个窗口：登记自启、接上编程工具、打开管理页、停用。没有对话、输入框或流。
        .executableTarget(
            name: "GleanItMac",
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
    ]
)
