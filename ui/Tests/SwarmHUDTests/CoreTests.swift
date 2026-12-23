import Foundation
import Testing
@testable import SwarmHUDCore

private let fixture = """
{"schema":"swarm.usage.v1","future_field":1,"meters":[
 {"provider":"codex","account":"default","label":"default","window":"codex:primary","window_minutes":10080,
  "used_pct":27,"reset_time_seconds":1792473726,"state":"stale","source":"codex_app_server",
  "reason":"Usage refresh failed; old reading","reason_code":"refresh_failed","as_of_seconds":1792008335},
 {"provider":"claude","account":"work","label":"work","window":"fb","window_minutes":10080,"used_pct":96,
  "reset_time_seconds":1792382399,"state":"fresh","source":"claude_api","reason":null,"reason_code":null,"as_of_seconds":1792050000},
 {"provider":"claude","account":"work","label":"work","window":"5h","window_minutes":300,"used_pct":13,
  "reset_time_seconds":1792060199,"state":"fresh","source":"claude_api","reason":null,"reason_code":null,"as_of_seconds":1792050000},
 {"provider":"claude","account":"spare","label":"spare","window":null,"window_minutes":null,"used_pct":null,
  "reset_time_seconds":null,"state":"failed","source":"claude_api","reason":"Sign in again","reason_code":"relogin_required","as_of_seconds":null},
 {"provider":"agy","account":null,"label":"agy","window":null,"window_minutes":null,"used_pct":null,
  "reset_time_seconds":null,"state":"no_source","source":null,"reason":"No usage source","reason_code":"no_source","as_of_seconds":null}
]}
"""

@Test func decodesV1AndGroupsAccountsInColumnOrder() throws {
    let snapshot = try UsageSnapshot.decode(Data(fixture.utf8))
    let list = accounts(from: snapshot.meters)
    #expect(list.map(\.id) == ["codex/default", "claude/work", "claude/spare"])
    #expect(list[0].windows.map(\.kind) == [.week])
    #expect(list[0].windows[0].isFresh == false)
    #expect(list[1].windows.map(\.kind) == [.session, .fable])
    #expect(list[1].worst?.usedPct == 96)
    #expect(list[2].windows.isEmpty && list[2].problem == "Sign in again")
}

@Test func refusesAnotherSchema() {
    #expect(throws: (any Error).self) {
        try UsageSnapshot.decode(Data(#"{"schema":"swarm.usage.v2","meters":[]}"#.utf8))
    }
}

@Test func expiredClaudeTokenOffersRenewWithTheExactAccountArgument() throws {
    let json = #"{"schema":"swarm.usage.v1","meters":[{"provider":"claude","account":"work space; $(echo no)","label":"Work","state":"failed","reason":"New warning text","reason_code":"token_expired"}]}"#
    let list = accounts(from: try UsageSnapshot.decode(Data(json.utf8)).meters)
    #expect(list[0].problem == "New warning text")
    #expect(list[0].renewalArguments == ["run", "claude", "--account", "work space; $(echo no)", "--", "-p", "/usage"])
}

@Test func renewRequiresClaudeAndTheExpiredReasonCode() {
    for provider in ["claude", "codex", "agy"] {
        for code in [nil, "relogin_required", "refresh_failed", "no_credentials", "future_code", "token_expired"] {
            let meter = UsageMeter(provider: provider, account: "a", label: "a", window: nil, windowMinutes: nil,
                                   usedPct: nil, resetTimeSeconds: nil, state: "failed", reason: "Token expired", reasonCode: code)
            let row = accounts(from: [meter])[0]
            #expect((row.renewalArguments != nil) == (provider == "claude" && code == "token_expired"))
        }
    }
}

@Test func codexSlotsTakeTheirKindFromTheWindowLength() {
    #expect(WindowKind(window: "codex:primary", minutes: 300) == .session)
    #expect(WindowKind(window: "codex:secondary", minutes: 10080) == .week)
    #expect(WindowKind(window: "spark:primary", minutes: 60) == nil)
}

@Test func severityBandsAreFixed() {
    #expect(Severity(pct: 79) == .calm)
    #expect(Severity(pct: 80) == .warn)
    #expect(Severity(pct: 94) == .warn)
    #expect(Severity(pct: 95) == .critical)
}

@Test func shortDurationKeepsTwoUnits() {
    let now = Date(timeIntervalSince1970: 0)
    #expect(shortDuration(until: Date(timeIntervalSince1970: 9840), now: now) == "2h 44m")
    #expect(shortDuration(until: Date(timeIntervalSince1970: 3 * 86400 + 20 * 3600 + 59), now: now) == "3d 20h")
    #expect(shortDuration(until: Date(timeIntervalSince1970: 720), now: now) == "12m")
    #expect(shortDuration(until: Date(timeIntervalSince1970: 30), now: now) == "now")
    #expect(shortDuration(until: Date(timeIntervalSince1970: 1e300), now: now) == "99d")
    #expect(shortDuration(until: Date(timeIntervalSince1970: -1e300), now: now) == "now")
    #expect(shortDuration(until: Date(timeIntervalSince1970: 9_000), now: now) == "2h 30m")
    #expect(shortDuration(until: Date(timeIntervalSince1970: 59.5), now: now) == "now")
    #expect(shortDuration(until: Date(timeIntervalSince1970: 60), now: now) == "1m")
}

@Test func clockTextNamesTheDayUnderSixDaysAndRoundsAPaceToTheHour() {
    let utc = TimeZone(identifier: "UTC")!
    let now = Date(timeIntervalSince1970: 100_000) // Fri Jan 2 1970, 03:46:40 UTC
    let at = { (hours: Double) in now.addingTimeInterval(hours * 3600) }
    #expect(clockText(at(2), now: now, timeZone: utc) == "Fri 5:46 AM")
    #expect(clockText(at(2), now: now, approximate: true, timeZone: utc) == "Fri ~6 AM")
    #expect(clockText(Date(timeIntervalSince1970: 172_800 + 21 * 3600), now: now, timeZone: utc) == "Sat 9 PM")
    #expect(clockText(at(6 * 24), now: now, timeZone: utc) == "Jan 8")
    // A time gone by, or under a minute away, is "now", never a weekday that reads as to come.
    #expect(clockText(at(-72), now: now, timeZone: utc) == "now")
    #expect(clockText(now.addingTimeInterval(30), now: now, timeZone: utc) == "now")
    // A pace never rounds back to an hour already gone: 3:46 AM + 10m rounds up to 4 AM.
    #expect(clockText(now.addingTimeInterval(600), now: now, approximate: true, timeZone: utc) == "Fri ~4 AM")
    // A zone on the half hour rounds to its own hour: 5:46 AM UTC is 11:16 AM in +05:30.
    let kolkata = TimeZone(secondsFromGMT: 5 * 3600 + 1800)!
    #expect(clockText(at(2), now: now, approximate: true, timeZone: kolkata) == "Fri ~11 AM")
    #expect(clockText(at(2.5), now: now, approximate: true, timeZone: kolkata) == "Fri ~12 PM")
    #expect(runsOutAt(.fillsIn(3600), now: now) == at(1))
    #expect(runsOutAt(.lasts, now: now) == nil && runsOutAt(.full, now: now) == nil && runsOutAt(nil, now: now) == nil)
}

@Test func twoLimitsOfOneLengthKeepTheFullerInOneColumn() {
    let meter = { (window: String, pct: Int) in
        UsageMeter(provider: "codex", account: "two-limits", label: "two-limits", window: window, windowMinutes: 10080,
                   usedPct: pct, resetTimeSeconds: nil, state: "fresh")
    }
    let list = accounts(from: [meter("codex:primary", 20), meter("spark:primary", 70), meter("other:primary", 40)])
    #expect(list[0].windows.map(\.kind) == [.week])
    #expect(list[0].windows[0].usedPct == 70)
}

func window(_ kind: WindowKind, _ pct: Int, resetIn hours: Double? = nil, now: Date = Date(timeIntervalSince1970: 100_000),
                    fresh: Bool = true) -> UsageWindow {
    UsageWindow(kind: kind, usedPct: pct, resetAt: hours.map { now.addingTimeInterval($0 * 3600) }, asOf: now, isFresh: fresh)
}

func account(_ provider: String, _ name: String, _ windows: [UsageWindow]) -> UsageAccount {
    UsageAccount(provider: provider, name: name, windows: windows, problem: windows.isEmpty ? "Token expired" : nil,
                 renewalArguments: nil)
}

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

@Test func ledgerHasABlockPerProviderWithItsOwnColumnsWeekFirst() {
    let codexA = account("codex", "a", [window(.week, 1)])
    let claudeA = account("claude", "a", [window(.week, 1), window(.fable, 1)])
    let codexB = account("codex", "b", [window(.session, 1), window(.week, 1)])
    let claudeB = account("claude", "b", [window(.week, 1)])
    let signedOut = account("claude", "c", [])
    let table = ledger([codexA, claudeA, codexB, signedOut, claudeB, account("agy", "x", [window(.session, 1)])])
    #expect(table.blocks.map(\.provider) == ["claude", "codex", "agy"])
    // Claude has Week and Fable week, Codex Week and 5-hour: no column for another provider's limit.
    #expect(table.blocks.map(\.kinds) == [[.week, .fable], [.week, .session], [.session]])
    #expect(table.rows.map(\.id) == ["claude/a", "claude/b", "codex/a", "codex/b", "agy/x"])
    #expect(table.signedOut.map(\.id) == ["claude/c"])
    #expect(table.widest == 2)
    #expect(ledger([signedOut]).blocks.isEmpty)
}

@Test func onlyAnAgyQuotaGroupSharesTheEmailOfTheRowAbove() {
    func row(_ provider: String, _ name: String, group: String? = nil) -> UsageAccount {
        var row = account(provider, name, [window(.week, 1)])
        row.email = "bo@example.com"
        row.group = group
        return row
    }
    let claude = LedgerBlock(provider: "claude", kinds: [.week], rows: [row("claude", "a"), row("claude", "b")])
    let agy = LedgerBlock(provider: "agy", kinds: [.week],
                          rows: [row("agy", "bo-gemini", group: "Gemini"), row("agy", "bo-claude", group: "Claude")])
    // Two Claude accounts that Orca gives one email each keep their email and next-pick square.
    #expect(!claude.continuesAbove(1))
    #expect(agy.continuesAbove(1) && !agy.continuesAbove(0))
}

@Test func anAccountShowsOrcasEmailInFullAndAnAgyRowItsGroup() throws {
    let json = #"{"schema":"swarm.usage.v1","meters":[{"provider":"claude","account":"ana.example.com","label":"ana.example.com","window":"7d","window_minutes":10080,"used_pct":1,"state":"fresh","email":"ana@example.com","plan":"max_20x"},{"provider":"agy","account":"bo.example.com-gemini","label":"Gemini","window":"gemini-weekly","window_minutes":10080,"used_pct":2,"state":"fresh","email":"bo@example.com"},{"provider":"codex","account":"system","label":"system","window":"primary","window_minutes":10080,"used_pct":3,"state":"fresh"}]}"#
    let list = accounts(from: try UsageSnapshot.decode(Data(json.utf8)).meters)
    #expect(list.map(\.shownName) == ["ana@example.com", "bo@example.com", "system"])
    #expect(list.map(\.group) == [nil, "Gemini", nil])
    #expect(list[0].plan == "max_20x")
}

@Test func agyGroupsDecodeIntoSeparateRowsWithSessionAndWeekWindows() throws {
    let json = """
    {"schema":"swarm.usage.v1","meters":[
     {"provider":"agy","account":null,"label":"Gemini","window":"gemini-weekly","window_minutes":10080,"used_pct":1,"reset_time_seconds":1797323689,"state":"fresh","source":"agy_cli","as_of_seconds":1796720000},
     {"provider":"agy","account":null,"label":"Gemini","window":"gemini-5h","window_minutes":300,"used_pct":4,"reset_time_seconds":1796736889,"state":"fresh","source":"agy_cli","as_of_seconds":1796720000},
     {"provider":"agy","account":null,"label":"Claude & GPT","window":"3p-weekly","window_minutes":10080,"used_pct":0,"reset_time_seconds":null,"state":"fresh","source":"agy_cli","as_of_seconds":1796720000},
     {"provider":"agy","account":null,"label":"Claude & GPT","window":"3p-5h","window_minutes":300,"used_pct":0,"reset_time_seconds":null,"state":"fresh","source":"agy_cli","as_of_seconds":1796720000}
    ]}
    """
    let list = accounts(from: try UsageSnapshot.decode(Data(json.utf8)).meters)
    #expect(list.map(\.id) == ["agy/Gemini", "agy/Claude & GPT"])
    #expect(list[0].windows.map(\.kind) == [.session, .week])
    #expect(list[0].windows.map(\.usedPct) == [4, 1])
    #expect(list[1].windows.map(\.resetAt) == [nil, nil])
}

@Test func codexMetersCarryResetCreditsToTheAccount() throws {
    let json = #"{"schema":"swarm.usage.v1","meters":[{"provider":"codex","account":"w","label":"w","window":"primary","window_minutes":300,"used_pct":40,"state":"fresh","reset_credits":{"available":2,"expiry_time_seconds":[1792703000,null]}},{"provider":"claude","account":"c","label":"c","window":"5h","used_pct":1,"state":"fresh","reset_credits":null}]}"#
    let list = accounts(from: try UsageSnapshot.decode(Data(json.utf8)).meters)
    try #require(list.count == 2)
    #expect(list[0].resetCredits == ResetCredits(available: 2, expiryTimeSeconds: [1792703000, nil]))
    #expect(list[1].resetCredits == nil)
}

@Test func resetCreditsTextListsDatesWithNoExpiryLastAndAShortForm() {
    let utc = TimeZone(identifier: "UTC")!
    let oct4 = 1791115200.0, oct23 = 1792756800.0 // 2026-10-04 and 2026-10-23, 12:00 UTC
    let three = ResetCredits(available: 3, expiryTimeSeconds: [oct4, oct23, nil])
    #expect(three.text(timeZone: utc) == "3 resets · expire Oct 4, Oct 23, no expiry")
    #expect(three.short(timeZone: utc) == "3 resets · next Oct 4")
    #expect(ResetCredits(available: 1, expiryTimeSeconds: [oct4]).text(timeZone: utc) == "1 reset · expires Oct 4")
    #expect(ResetCredits(available: 3, expiryTimeSeconds: [oct4]).text(timeZone: utc) == "3 resets · expire Oct 4, …")
    #expect(ResetCredits(available: 2, expiryTimeSeconds: nil).text(timeZone: utc) == "2 resets")
    #expect(ResetCredits(available: 2, expiryTimeSeconds: [nil, nil]).short(timeZone: utc) == "2 resets")
    #expect(ResetCredits(available: 0, expiryTimeSeconds: [oct4]).text(timeZone: utc) == nil)
}

@Test func aStrainedCodexBestAccountWithAResetOffersIt() {
    var codex = account("codex", "w", [window(.session, 90)])
    codex.resetCredits = ResetCredits(available: 2, expiryTimeSeconds: nil)
    #expect(BestAccount(account: codex, outlook: .lasts).strained)
    #expect(BestAccount(account: codex, outlook: .lasts).offersReset)
    var calm = account("codex", "w", [window(.session, 10)])
    calm.resetCredits = codex.resetCredits
    #expect(!BestAccount(account: calm, outlook: .lasts).strained)
    #expect(BestAccount(account: calm, outlook: .left(1800)).offersReset)
    #expect(!BestAccount(account: calm, outlook: .lasts).offersReset)
    #expect(!BestAccount(account: account("codex", "w", [window(.session, 90)]), outlook: .lasts).offersReset)
    var claude = account("claude", "c", [window(.session, 99)])
    claude.resetCredits = codex.resetCredits
    #expect(!BestAccount(account: claude, outlook: .lasts).offersReset)
}

@Test func aClaudeReadingWithNoFiveHourWindowHasNoSessionLimit() throws {
    #expect(account("claude", "max", [window(.week, 1), window(.fable, 0)]).hasNoSessionLimit)
    #expect(!account("claude", "pro", [window(.session, 64), window(.week, 38)]).hasNoSessionLimit)
    #expect(!account("codex", "w", [window(.week, 3)]).hasNoSessionLimit)
    #expect(!account("claude", "out", []).hasNoSessionLimit)
    let json = #"{"schema":"swarm.usage.v1","meters":[{"provider":"claude","account":"c","label":"c","window":"7d","window_minutes":10080,"used_pct":1,"state":"fresh","plan":"max"},{"provider":"codex","account":"w","label":"w","window":"primary","window_minutes":10080,"used_pct":4,"state":"fresh"}]}"#
    let list = accounts(from: try UsageSnapshot.decode(Data(json.utf8)).meters)
    #expect(list.map(\.plan) == ["max", nil])
}
