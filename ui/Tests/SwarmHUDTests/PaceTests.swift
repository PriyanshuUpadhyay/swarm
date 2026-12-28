import Foundation
import Testing
@testable import SwarmHUDCore

@Test func historyDropsRepeatsAndOldSamples() {
    let now = Date(timeIntervalSince1970: 10 * 86400)
    let old = HistorySample(account: "a", window: "week", pct: 1, asOf: now.timeIntervalSince1970 - 8 * 86400)
    let one = HistorySample(account: "a", window: "week", pct: 5, asOf: now.timeIntervalSince1970 - 60)
    #expect(appendHistory([old, one], [one], now: now) == [one])
    let many = (0..<6000).map { HistorySample(account: "a", window: "session", pct: 1, asOf: now.timeIntervalSince1970 - Double($0)) }
    #expect(appendHistory(many, [], now: now).count == 5000)
}

@Test func sessionPaceFillsBeforeTheResetFromTheLastHour() {
    let now = Date(timeIntervalSince1970: 100_000)
    let owner = account("claude", "a", [])
    let history = [
        // Older than the hour: left out of the burn.
        HistorySample(account: "claude/a", window: "session", pct: 10, asOf: 100_000 - 3 * 3600),
        HistorySample(account: "claude/a", window: "session", pct: 40, asOf: 100_000 - 3600),
        HistorySample(account: "claude/a", window: "session", pct: 70, asOf: 100_000),
    ]
    #expect(pace(account: owner, window: window(.session, 70, resetIn: 3), history: history, now: now) == .fillsIn(3600))
    #expect(pace(account: owner, window: window(.session, 70, resetIn: 0.5), history: history, now: now) == .lasts)
    #expect(pace(account: owner, window: window(.session, 70, resetIn: 3), history: [], now: now) == nil)
}

@Test func aResetStartsANewSegment() {
    let samples = [90, 95, 10, 20].enumerated().map {
        HistorySample(account: "a", window: "session", pct: $1, asOf: Double($0) * 600)
    }
    #expect(currentSegment(samples).map(\.pct) == [10, 20])
    // Right after a reset there is one sample in the new segment, so no pace from the old one.
    let now = Date(timeIntervalSince1970: 1200)
    let afterReset = Array(samples.prefix(3)).map { HistorySample(account: "claude/a", window: $0.window, pct: $0.pct, asOf: $0.asOf) }
    #expect(pace(account: account("claude", "a", []), window: window(.session, 10, resetIn: 5, now: now), history: afterReset, now: now) == nil)
}

@Test func weekPaceWaitsForADayThenUsesTheWholeWindow() {
    let now = Date(timeIntervalSince1970: 100_000)
    let owner = account("claude", "a", [])
    // 20 h into the week: no pace yet.
    #expect(pace(account: owner, window: window(.week, 50, resetIn: 148), history: [], now: now) == nil)
    // 48 h in at 48%: 1%/h, full in 52 h, before the reset 120 h away.
    #expect(pace(account: owner, window: window(.fable, 48, resetIn: 120), history: [], now: now) == .fillsIn(52 * 3600))
    // 96 h in at 24%: 0.25%/h lasts to the reset.
    #expect(pace(account: owner, window: window(.week, 24, resetIn: 72), history: [], now: now) == .lasts)
    #expect(pace(account: owner, window: window(.week, 100, resetIn: 72), history: [], now: now) == .full)
}

@Test func bestAccountIsTheLowestFullestWindowFirstOnATie() {
    let now = Date(timeIntervalSince1970: 100_000)
    let busy = account("claude", "busy", [window(.session, 10, resetIn: 2), window(.week, 60, resetIn: 50)])
    let tiedFirst = account("codex", "tied-first", [window(.week, 30, resetIn: 160)])
    let tiedSecond = account("claude", "tied-second", [window(.session, 30, resetIn: 2)])
    let signedOut = account("claude", "signed-out", [])
    let agyFree = account("agy", "Claude & GPT", [window(.session, 0, resetIn: 5), window(.week, 0, resetIn: 160)])
    let best = bestAccount([signedOut, agyFree, busy, tiedFirst, tiedSecond], history: [], now: now)
    #expect(best == BestAccount(account: tiedFirst, outlook: .lasts))
    #expect(bestAccount([signedOut, agyFree], history: [], now: now) == nil)
    // Its shortest fill time before a reset: the fable window (1%/h, 52 h) beats a week that lasts.
    let filling = account("claude", "filling", [window(.week, 24, resetIn: 72), window(.fable, 48, resetIn: 120)])
    #expect(bestAccount([filling], history: [], now: now)?.outlook == .left(52 * 3600))
}

@Test func allFullShowsTheEarliestTimeAnAccountIsUsableAgain() {
    let now = Date(timeIntervalSince1970: 100_000)
    // Usable again when its later full window resets: 30 h.
    let both = account("claude", "both", [window(.session, 100, resetIn: 2), window(.week, 100, resetIn: 30)])
    // One full window resetting in 5 h.
    let one = account("codex", "one", [window(.week, 100, resetIn: 5), window(.session, 40, resetIn: 1)])
    let best = bestAccount([both, one], history: [], now: now)
    #expect(best?.account.name == "one")
    #expect(best?.outlook == .allFull(resetAt: now.addingTimeInterval(5 * 3600)))
    let unknown = account("claude", "unknown", [window(.week, 100)])
    #expect(bestAccount([unknown], history: [], now: now)?.outlook == .allFull(resetAt: nil))
    // One account with room left ends the all-full state.
    let room = account("codex", "room", [window(.week, 99, resetIn: 5)])
    #expect(bestAccount([both, room], history: [], now: now)?.account.name == "room")
}
