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
        // 最小窗口：一个说明窗口 + 打开本机管理页的按钮，没有对话、输入框或流。
        .executableTarget(
            name: "GleanItMac",
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
    ]
)
