import AppKit
import GleanItLocal
import SwiftUI

/// 送出去之前：回想时先抹什么、上次送出去的原样、不离开这台机器的词。与管理页「我」里的两段一致。
/// 读不到后台程序时整块不出现。
struct BeforeSending: View {
    let palette: Palette
    /// 后台程序登记好了才去读。
    let ready: Bool

    @State private var view: SentView?
    @State private var terms: [String] = []
    @State private var open = false
    @State private var word = ""
    @State private var said = ""
    @State private var writing = false
    @FocusState private var typing: Bool
    private let daemon = LocalDaemon()

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let view {
                Rectangle().fill(palette.line).frame(height: 1)
                title("送出去之前")
                note("他回想时要用云端模型。认得出的人名、单位、地点和号码先在这台机器上换成代号，回来再换回去；难免有漏的。密码一类始终抹掉。")
                choice(view.hide)
                lastSent(view.last)
                title("不离开这台机器的词").padding(.top, 12)
                note("姓名、电话、邮箱、地址、证件号和密码会先抹掉。还有别的，写在这里。")
                ForEach(terms, id: \.self) { term in
                    HStack(spacing: 12) {
                        Text(term).foregroundStyle(palette.ink)
                        quiet("去掉") { change(term, keep: false) }
                            .accessibilityLabel("去掉「\(term)」")
                    }
                }
                writer
                if !said.isEmpty {
                    note(said).accessibilityIdentifier("sent-said")
                }
            }
        }
        .disabled(writing)
        .task(id: ready) { await load() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            Task { await load() }
        }
    }

    private func title(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 15, weight: .medium))
            .foregroundStyle(palette.ink)
            .accessibilityAddTraits(.isHeader)
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 12))
            .foregroundStyle(palette.support)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func quiet(_ title: String, _ action: @escaping () -> Void) -> some View {
        Button(title, action: action)
            .buttonStyle(.plain)
            .underline()
            .foregroundStyle(palette.support)
    }

    private func choice(_ hide: Bool) -> some View {
        HStack(spacing: 12) {
            Text("你说过的话").foregroundStyle(palette.support)
            HStack(spacing: 2) {
                segment("先抹掉再送", on: hide) { setHide(true) }
                    .accessibilityIdentifier("sent-hide")
                segment("照原样送", on: !hide) { setHide(false) }
                    .accessibilityIdentifier("sent-plain")
            }
            .padding(3)
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(palette.line))
        }
    }

    private func segment(_ label: String, on: Bool, _ action: @escaping () -> Void) -> some View {
        Button { if !on { action() } } label: {
            Text(label)
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(on ? palette.ink : palette.support)
                .padding(.vertical, 4)
                .padding(.horizontal, 11)
                .background(RoundedRectangle(cornerRadius: 4).fill(on ? palette.active : .clear))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    @ViewBuilder
    private func lastSent(_ last: Sent?) -> some View {
        if let last {
            quiet(open ? "收起" : "看上次送出去的样子（\(ago(last.atMs))）") { open.toggle() }
                .accessibilityIdentifier("sent-open")
            if open {
                Text(last.text)
                    .foregroundStyle(palette.ink)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("sent-text")
            }
        } else {
            note("还没有送出去过。")
        }
    }

    private var writer: some View {
        HStack(spacing: 12) {
            TextField(
                "", text: $word,
                prompt: Text("一个词，例如公司名、项目代号、街道名").foregroundStyle(palette.support)
            )
            .textFieldStyle(.plain)
            .foregroundStyle(palette.ink)
            .focused($typing)
            .padding(.vertical, 8)
            .padding(.horizontal, 10)
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(typing ? palette.support : palette.line))
            .onSubmit(add)
            .accessibilityLabel("一个词，例如公司名、项目代号、街道名")
            .accessibilityIdentifier("private-word")
            quiet("加上", add).accessibilityIdentifier("private-add")
        }
    }

    private func load() async {
        guard ready, !writing else { return }
        do {
            let sent = try await daemon.sent()
            terms = try await daemon.privateTerms()
            view = sent
        } catch {
            view = nil
        }
    }

    private func setHide(_ hide: Bool) {
        write("没有改成") {
            view = try await daemon.setHide(hide)
            said = hide ? "以后先抹掉再送。" : "以后照原样送，密码一类仍会抹掉。"
        }
    }

    private func add() {
        let text = word.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.isEmpty {
            said = "写一个词再点。"
        } else {
            change(text, keep: true)
        }
    }

    private func change(_ term: String, keep: Bool) {
        write(keep ? "没有加上" : "没有去掉") {
            terms = try await daemon.setPrivateTerm(term, keep: keep)
            if keep { word = "" }
            said = keep ? "加上了。" : "去掉了。"
        }
    }

    private func write(_ failed: String, _ work: @escaping @MainActor () async throws -> Void) {
        writing = true
        Task {
            do {
                try await work()
            } catch {
                said = "\(failed)：\(error.localizedDescription)"
            }
            writing = false
        }
    }
}
