import AppKit
import GleanItLocal
import SwiftUI

/// 接你的产品：JellIt 与 SayIt 各一行。点一下去浏览器里同意，回来在这里核对六位数。与管理页「工具」里的一致。
/// 读不到后台程序时整块不出现。
struct YourProducts: View {
    let palette: Palette
    /// 后台程序登记好了才去读。
    let ready: Bool

    @State private var rows: [ProductRow] = []
    @State private var failed: [String: String] = [:]
    @State private var working = false
    private let daemon = LocalDaemon()

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if !rows.isEmpty {
                Rectangle().fill(palette.line).frame(height: 1)
                Text("接你的产品")
                    .font(.system(size: 15, weight: .medium))
                    .foregroundStyle(palette.ink)
                    .accessibilityAddTraits(.isHeader)
                ForEach(rows) { product($0) }
            }
        }
        .disabled(working)
        .task(id: ready) { await watch() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            Task { await load() }
        }
    }

    private func product(_ row: ProductRow) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 12) {
                Text(row.name).fontWeight(.medium).foregroundStyle(palette.ink)
                Text(row.state).foregroundStyle(palette.support)
                    .accessibilityIdentifier("product-\(row.product)-state")
            }
            note(row.note)
            if let code = row.spacedCode {
                Text(code)
                    .font(.system(size: 28, weight: .medium).monospacedDigit())
                    .foregroundStyle(palette.ink)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("product-\(row.product)-code")
            }
            if let problem = failed[row.product] ?? row.problem {
                note(problem).accessibilityIdentifier("product-\(row.product)-problem")
            }
            HStack(spacing: 16) {
                ForEach(row.buttons, id: \.label) { button in
                    Button(button.label) { press(row, button) }
                        .buttonStyle(.plain)
                        .underline()
                        .foregroundStyle(palette.ink)
                        .accessibilityLabel("\(row.name)：\(button.label)")
                        .accessibilityIdentifier("product-\(row.product)-\(button.act)")
                }
            }
        }
        .padding(.vertical, 4)
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 12))
            .foregroundStyle(palette.support)
            .fixedSize(horizontal: false, vertical: true)
    }

    /// 在等你同意、等你核对的时候，隔两秒看一次；窗口关了就停。
    private func watch() async {
        await load()
        while !Task.isCancelled {
            try? await Task.sleep(for: .seconds(2))
            if !Task.isCancelled, rows.contains(where: \.waiting) { await load() }
        }
    }

    private func load() async {
        guard ready, !working else { return }
        do {
            let view = try await daemon.products()
            if !working { rows = view.products }
        } catch {
            // 等着的时候断一下不清空，免得六位数闪没了。
            if !rows.contains(where: \.waiting) { rows = [] }
        }
    }

    private func press(_ row: ProductRow, _ button: ProductRow.Button) {
        if let url = button.url.flatMap(URL.init(string:)) {
            NSWorkspace.shared.open(url)
            return
        }
        working = true
        Task {
            do {
                let view = try await daemon.productAct(row.product, button.act)
                failed[row.product] = nil
                rows = view.products
                if let url = view.open.flatMap(URL.init(string:)) { NSWorkspace.shared.open(url) }
            } catch {
                failed[row.product] = error.localizedDescription
            }
            working = false
        }
    }
}
