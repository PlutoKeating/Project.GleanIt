import AppKit
import SwiftUI

@main
struct GleanItMacApp: App {
    var body: some Scene {
        WindowGroup("GleanIt") {
            HomeView()
                .frame(minWidth: 460, minHeight: 300)
        }
        .windowResizability(.contentMinSize)
        .defaultSize(width: 540, height: 640)
    }
}

/// 唯一的窗口：第一次打开时在后台登记并接上编程工具，之后用来打开管理页、重新接上或停用，
/// 也看得到、改得了送出去之前抹什么。
struct HomeView: View {
    @State private var status = "正在准备…"
    @State private var busy = true
    @State private var confirming = false
    @AppStorage("gleanit.theme") private var theme = "dark"
    private var morning: Bool { theme == "morning" }
    private var palette: Palette { morning ? .morning : .dark }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 28) {
                controls
                YourProducts(palette: palette, ready: !busy)
                BeforeSending(palette: palette, ready: !busy)
            }
            .padding(32)
            .frame(maxWidth: .infinity, alignment: .topLeading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(palette.void)
        .preferredColorScheme(morning ? .light : .dark)
        .task { await prepare() }
    }

    private var controls: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                Text("GleanIt")
                    .font(.system(size: 26, weight: .medium))
                    .foregroundStyle(palette.ink)
                Spacer()
                quiet(morning ? "深色" : "晨光") { theme = morning ? "dark" : "morning" }
                    .accessibilityIdentifier("theme")
            }
            Text(status)
                .foregroundStyle(palette.support)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("status")
            Button("打开管理页") { act("已经在浏览器里打开。") { try Glit.run(["open"]) } }
                .buttonStyle(PrimaryButtonStyle(palette: palette))
                .accessibilityIdentifier("open-governance")
            HStack(spacing: 18) {
                quiet("接上编程工具") { act("接好了，打开你的编程工具就能用。") { try Glit.run(["connect"]) } }
                    .accessibilityIdentifier("connect")
                if confirming {
                    quiet("停用，记忆留着") {
                        confirming = false
                        act("停用了，记忆还在这台 Mac 上。再打开 GleanIt 就会重新接上。") {
                            try Glit.run(["uninstall"])
                            UserDefaults.standard.removeObject(forKey: Glit.registeredKey)
                        }
                    }
                    quiet("取消") { confirming = false }
                } else {
                    quiet("停用") { confirming = true }
                        .accessibilityIdentifier("disable")
                }
            }
        }
        .disabled(busy)
    }

    private func quiet(_ title: String, _ action: @escaping () -> Void) -> some View {
        Button(title, action: action)
            .buttonStyle(.plain)
            .underline()
            .foregroundStyle(palette.support)
    }

    private func prepare() async {
        guard Glit.movable else {
            status = "先把 GleanIt 拖进「应用程序」，再从那里打开。"
            return
        }
        let outcome = await Task.detached { Glit.register() }.value
        status = outcome
        busy = false
    }

    private func act(_ done: String, _ work: @escaping @Sendable () throws -> Void) {
        busy = true
        Task {
            status = await Task.detached {
                do {
                    try work()
                    return done
                } catch {
                    return error.localizedDescription
                }
            }.value
            busy = false
        }
    }
}

/// 应用里自带的 `glit`。
enum Glit {
    static let registeredKey = "gleanit.registered"

    struct Failure: LocalizedError {
        let text: String
        var errorDescription: String? { text }
    }

    static var bin: URL { Bundle.main.bundleURL.appending(path: "Contents/Resources/bin") }

    /// 从磁盘映像或系统的临时只读位置打开时，登记下来的路径会失效。
    static var movable: Bool {
        let path = Bundle.main.bundlePath
        return !path.hasPrefix("/Volumes/") && !path.contains("/AppTranslocation/")
    }

    @discardableResult
    static func run(_ arguments: [String]) throws -> String {
        let process = Process()
        let output = Pipe()
        process.executableURL = bin.appending(path: "glit")
        process.arguments = arguments
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = output
        process.standardError = output
        try process.run()
        let data = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        let text = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        guard process.terminationStatus == 0 else { throw Failure(text: text) }
        return text
    }

    /// 登记登录自启并接上编程工具。同一版、同一位置只做一次。
    static func register() -> String {
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? ""
        let mark = "\(version) \(Bundle.main.bundlePath)"
        if UserDefaults.standard.string(forKey: registeredKey) == mark {
            return "他在这台 Mac 上，打开你的编程工具就能说话。"
        }
        do {
            try run([
                "install", "--runtime-root", Bundle.main.bundlePath, "--version", version,
                "--entry", "installer", "--register", "--daemon", bin.appending(path: "gleanitd").path,
            ])
        } catch {
            return "后台程序没有启动：\(error.localizedDescription)"
        }
        UserDefaults.standard.set(mark, forKey: registeredKey)
        do {
            try run(["connect"])
            return "接好了，打开你的编程工具就能用。"
        } catch {
            return error.localizedDescription
        }
    }
}

/// 设计系统的颜色（tokens/colors.css 与 tokens/morning.css）。
struct Palette {
    let void, ink, support, inverse, line, active: Color

    static let dark = Palette(
        void: rgb(0x161827), ink: rgb(0xe9e7f2), support: rgb(0xc9c8d8), inverse: rgb(0x0e0f1c),
        line: .white.opacity(0.14), active: .white.opacity(0.1))
    static let morning = Palette(
        void: rgb(0xf6f5f1), ink: rgb(0x1b1a17), support: rgb(0x4b4740), inverse: rgb(0xf6f5f1),
        line: rgb(0xa9a59c), active: rgb(0xe3e0d8))

    private static func rgb(_ value: UInt32) -> Color {
        Color(.sRGB, red: Double(value >> 16) / 255, green: Double((value >> 8) & 255) / 255, blue: Double(value & 255) / 255)
    }
}

/// `.gleanit-btn-white`：前景反相，没有阴影；按下时只改透明度。
struct PrimaryButtonStyle: ButtonStyle {
    let palette: Palette
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 13, weight: .medium))
            .foregroundStyle(palette.inverse)
            .padding(.vertical, 9)
            .padding(.horizontal, 18)
            .background(RoundedRectangle(cornerRadius: 8).fill(palette.ink))
            .opacity(configuration.isPressed ? 0.88 : 1)
    }
}
