import Foundation
import Testing

@testable import GleanItLocal

private let liveHome = ProcessInfo.processInfo.environment["GLEANIT_TEST_HOME"]

/// 对着一个真的后台程序走一遍：把 GLEANIT_TEST_HOME 指向它的临时家目录。
@Test(.enabled(if: liveHome != nil))
func talksToARealDaemon() async throws {
    let daemon = LocalDaemon(home: URL(fileURLWithPath: try #require(liveHome)))
    let before = try await daemon.sent()
    #expect(try await daemon.setHide(!before.hide).hide == !before.hide)
    #expect(try await daemon.setHide(before.hide) == before)

    let products = try await daemon.products()
    #expect(products.products.map(\.product) == ["jellit", "sayit"])
    await #expect(throws: LocalDaemon.Failure.self) { try await daemon.productAct("tasteit", "link") }

    let word = "合成代号甲"
    #expect(try await daemon.setPrivateTerm(word, keep: true).contains(word))
    #expect(try await daemon.privateTerms().contains(word))
    #expect(try await !daemon.setPrivateTerm(word, keep: false).contains(word))
    await #expect(throws: LocalDaemon.Failure(text: "至少写两个字：单个字会把别的话也抹掉。")) {
        try await daemon.setPrivateTerm("甲", keep: true)
    }
}

@Test func saysSoWhenNothingIsRunning() async {
    let daemon = LocalDaemon(home: URL(fileURLWithPath: "/nonexistent"))
    await #expect(throws: LocalDaemon.Failure.unreachable) { try await daemon.sent() }
}

@Test func writesTimeLikeTheConsole() throws {
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = try #require(TimeZone(identifier: "UTC"))
    let now = Date(timeIntervalSince1970: 1_800_000_000)  // 2027-01-15 08:00 UTC
    let before = { (seconds: Double) in
        ago(UInt64((1_800_000_000 - seconds) * 1000), now: now, calendar: calendar)
    }
    #expect(before(10) == "刚刚")
    #expect(before(300) == "5 分钟前")
    #expect(before(3 * 3600) == "3 小时前")
    #expect(before(9 * 3600) == "昨天")
    #expect(before(5 * 86400) == "5 天前")
    #expect(before(60 * 86400) == "2026-11-16")
}
