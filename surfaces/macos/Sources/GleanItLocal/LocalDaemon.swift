import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// 他回想时送给云端模型的一次，原样。
public struct Sent: Decodable, Equatable, Sendable {
    public let atMs: UInt64
    public let text: String

    enum CodingKeys: String, CodingKey {
        case atMs = "at_ms"
        case text
    }
}

/// 送之前抹不抹，以及上一次送出去的样子。
public struct SentView: Decodable, Equatable, Sendable {
    public let hide: Bool
    public let last: Sent?
}

/// 本机后台程序的接口。它每次启动都会换端口和令牌，所以每次调用都现读运行文件。
public struct LocalDaemon: Sendable {
    public struct Failure: LocalizedError, Equatable {
        public let text: String
        public var errorDescription: String? { text }
        static let unreachable = Failure(text: "联系不上本机的后台程序。")
    }

    let home: URL

    public init(home: URL = LocalDaemon.defaultHome) {
        self.home = home
    }

    public static var defaultHome: URL {
        if let explicit = ProcessInfo.processInfo.environment["GLEANIT_HOME"], !explicit.isEmpty {
            return URL(fileURLWithPath: explicit, isDirectory: true)
        }
        return FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".gleanit", isDirectory: true)
    }

    public func sent() async throws -> SentView {
        try await call("sea_sent")
    }

    public func setHide(_ hide: Bool) async throws -> SentView {
        try await call("sea_sent_hide_set", ["hide": hide])
    }

    public func privateTerms() async throws -> [String] {
        let reply: Terms = try await call("sea_private_terms")
        return reply.terms
    }

    /// 加上或去掉一个不离开这台机器的词。
    public func setPrivateTerm(_ text: String, keep: Bool) async throws -> [String] {
        let reply: Terms = try await call("sea_private_term_set", ["text": text, "keep": keep])
        return reply.terms
    }

    private struct Terms: Decodable { let terms: [String] }
    private struct RuntimeInfo: Decodable { let ipc_http_addr: String }
    private struct Kind: Decodable { let kind: String }
    private struct Reply<T: Decodable>: Decodable { let data: T }
    private struct Refusal: Decodable { let code, detail: String }

    private func call<T: Decodable>(_ method: String, _ params: [String: Any]? = nil) async throws -> T {
        let run = home.appendingPathComponent("run", isDirectory: true)
        guard
            let raw = try? Data(contentsOf: run.appendingPathComponent("daemon.json")),
            let info = try? JSONDecoder().decode(RuntimeInfo.self, from: raw),
            let token = try? String(contentsOf: run.appendingPathComponent("daemon.token"), encoding: .utf8),
            let url = URL(string: "http://\(info.ipc_http_addr)/v1/rpc")
        else { throw Failure.unreachable }

        var body: [String: Any] = ["method": method]
        body["params"] = params
        var request = URLRequest(url: url, timeoutInterval: 8)
        request.httpMethod = "POST"
        request.httpBody = try JSONSerialization.data(withJSONObject: body)
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue(
            token.trimmingCharacters(in: .whitespacesAndNewlines), forHTTPHeaderField: "x-glit-ipc-token")

        // 本机调用不经系统代理。
        let configuration = URLSessionConfiguration.ephemeral
        configuration.connectionProxyDictionary = [:]
        let session = URLSession(configuration: configuration)
        defer { session.finishTasksAndInvalidate() }
        let data: Data
        do {
            (data, _) = try await session.data(for: request)
        } catch {
            throw Failure.unreachable
        }

        let decoder = JSONDecoder()
        if let refused = try? decoder.decode(Reply<Refusal>.self, from: data),
            (try? decoder.decode(Kind.self, from: data))?.kind == "error"
        {
            let detail = refused.data.detail
            throw Failure(text: detail.isEmpty ? "后台程序拒绝了这次请求（\(refused.data.code)）。" : detail)
        }
        guard let reply = try? decoder.decode(Reply<T>.self, from: data) else {
            throw Failure(text: "后台程序的答复读不懂，可能是版本太旧。")
        }
        return reply.data
    }
}

/// 离现在多久，写法与管理页一致。
public func ago(_ ms: UInt64, now: Date = Date(), calendar: Calendar = .current) -> String {
    let then = Date(timeIntervalSince1970: Double(ms) / 1000)
    let elapsed = now.timeIntervalSince(then)
    if elapsed < 60 { return "刚刚" }
    if elapsed < 3600 { return "\(Int(elapsed / 60)) 分钟前" }
    let days = calendar.dateComponents(
        [.day], from: calendar.startOfDay(for: then), to: calendar.startOfDay(for: now)).day ?? 0
    if days <= 0 { return "\(Int(elapsed / 3600)) 小时前" }
    if days == 1 { return "昨天" }
    if days <= 30 { return "\(days) 天前" }
    let date = calendar.dateComponents([.year, .month, .day], from: then)
    return String(format: "%04d-%02d-%02d", date.year ?? 0, date.month ?? 0, date.day ?? 0)
}
