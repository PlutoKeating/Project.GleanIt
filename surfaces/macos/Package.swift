// swift-tools-version: 6.0
import PackageDescription

// 与后台程序说话的部分只用 Foundation，任何系统上都能编译和测试；窗口只在 macOS 上编译。
var targets: [Target] = [
    .target(name: "GleanItLocal", swiftSettings: [.swiftLanguageMode(.v6)]),
    .testTarget(
        name: "GleanItLocalTests",
        dependencies: ["GleanItLocal"],
        swiftSettings: [.swiftLanguageMode(.v6)]
    ),
]
var products: [Product] = []

#if os(macOS)
// 一个窗口：登记自启、接上编程工具、打开管理页、停用、送出去之前抹什么。没有对话。
targets += [
        .executableTarget(
            name: "GleanItMac",
            dependencies: ["GleanItLocal"],
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
]
products.append(.executable(name: "GleanItMac", targets: ["GleanItMac"]))
#endif

let package = Package(
    name: "GleanItMac",
    defaultLocalization: "zh-Hans",
    platforms: [.macOS(.v14)],
    products: products,
    targets: targets
)
