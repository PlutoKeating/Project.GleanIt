import Foundation

/// 能接的一款产品。现状和按钮都由后台程序写好，照着画。
public struct ProductRow: Decodable, Equatable, Sendable, Identifiable {
    public struct Button: Decodable, Equatable, Sendable {
        public let act: String
        public let label: String
        /// 只是打开一个地址，不必告诉后台程序。
        public let url: String?
    }

    public let product: String
    public let name: String
    public let state: String
    public let connected: Bool
    public let note: String
    /// 要核对的六位数。
    public let code: String?
    public let problem: String?
    public let buttons: [Button]
    /// 在等：隔两秒再问一次。
    public let waiting: Bool

    public var id: String { product }

    /// 六位数中间空一格，好念。
    public var spacedCode: String? {
        code.map { $0.count == 6 ? "\($0.prefix(3)) \($0.suffix(3))" : $0 }
    }
}

public struct ProductsView: Decodable, Equatable, Sendable {
    public let products: [ProductRow]
    /// 刚按下的按钮要在浏览器里打开的地址。
    public let open: String?
}

extension LocalDaemon {
    public func products() async throws -> ProductsView {
        try await call("sea_products")
    }

    public func productAct(_ product: String, _ act: String) async throws -> ProductsView {
        try await call("sea_product_act", ["product": product, "act": act])
    }
}
