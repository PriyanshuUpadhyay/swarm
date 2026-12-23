import Foundation
import Synchronization

/// One meter of `swarm usage --json` (`docs/usage-format.md`, schema `swarm.usage.v1`).
public struct UsageMeter: Decodable, Equatable, Sendable {
    public let provider: String
    public let account: String?
    public let label: String
    public let window: String?
    public let windowMinutes: Int?
    public let usedPct: Int?
    public let resetTimeSeconds: Double?
    public let state: String
    public let reason: String?
    public let reasonCode: String?
    public let asOfSeconds: Double?
    public let resetCredits: ResetCredits?
    /// The plan, Orca's (`max_20x`, `pro`, `free`) or the Claude sign-in's (`max`).
    public let plan: String?
    /// Orca starts the provider's next agent on this account; an older swarm leaves it out.
    public let active: Bool?
    /// The sign-in email Orca names, shown in full; an older swarm leaves it out.
    public let email: String?

    public init(provider: String, account: String?, label: String, window: String?, windowMinutes: Int?,
                usedPct: Int?, resetTimeSeconds: Double?, state: String, reason: String? = nil,
                reasonCode: String? = nil, asOfSeconds: Double? = nil, resetCredits: ResetCredits? = nil,
                plan: String? = nil, active: Bool? = nil, email: String? = nil) {
        self.provider = provider
        self.account = account
        self.label = label
        self.window = window
        self.windowMinutes = windowMinutes
        self.usedPct = usedPct
        self.resetTimeSeconds = resetTimeSeconds
        self.state = state
        self.reason = reason
        self.reasonCode = reasonCode
        self.asOfSeconds = asOfSeconds
        self.resetCredits = resetCredits
        self.plan = plan
        self.active = active
        self.email = email
    }
}

/// A Codex account's usage limit resets (`reset_credits`): swarm already dropped the expired ones
/// and sorted the list with a credit that never expires (nil) last.
public struct ResetCredits: Decodable, Equatable, Sendable {
    public let available: Int
    /// Nil when Codex gave only the count; it can be shorter than `available` (Codex caps it).
    public let expiryTimeSeconds: [Double?]?

    public init(available: Int, expiryTimeSeconds: [Double?]?) {
        self.available = available
        self.expiryTimeSeconds = expiryTimeSeconds
    }

    /// "3 resets · expire Oct 4, Oct 23, no expiry"; a list shorter than the count ends in "…".
    /// Nil when there is no reset.
    public func text(timeZone: TimeZone = .current) -> String? {
        guard available > 0 else { return nil }
        let head = "\(available) \(available == 1 ? "reset" : "resets")"
        guard let list = expiryTimeSeconds, !list.isEmpty else { return head }
        var dates = list.map { $0.map { Self.day($0, timeZone) } ?? "no expiry" }
        if dates.count < available { dates.append("…") }
        return "\(head) · \(available == 1 ? "expires" : "expire") \(dates.joined(separator: ", "))"
    }

    /// "3 resets · next Oct 4", for the line under an account name.
    public func short(timeZone: TimeZone = .current) -> String? {
        guard available > 0 else { return nil }
        let head = "\(available) \(available == 1 ? "reset" : "resets")"
        guard let next = expiryTimeSeconds?.compactMap({ $0 }).first else { return head }
        return "\(head) · next \(Self.day(next, timeZone))"
    }

    private static func day(_ seconds: Double, _ timeZone: TimeZone) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = timeZone
        formatter.dateFormat = "MMM d"
        return formatter.string(from: Date(timeIntervalSince1970: seconds))
    }
}

public struct UsageSnapshot: Decodable, Sendable {
    public let schema: String
    public let meters: [UsageMeter]

    /// A reader of `v1` ignores fields it does not know, and refuses another major version.
    public static func decode(_ data: Data) throws -> UsageSnapshot {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let snapshot = try decoder.decode(UsageSnapshot.self, from: data)
        guard snapshot.schema == "swarm.usage.v1" else {
            throw DecodingError.dataCorrupted(.init(codingPath: [], debugDescription: "unknown schema \(snapshot.schema)"))
        }
        return snapshot
    }
}

public enum WindowKind: Int, CaseIterable, Hashable, Sendable {
    case session, week, fable

    /// Claude names its windows; Codex names a slot (`primary`), so its length decides the kind.
    /// A window of another length has no column in the HUD, so it is left out.
    init?(window: String, minutes: Int?) {
        switch (window, minutes) {
        case ("5h", _): self = .session
        case ("7d", _): self = .week
        case ("fb", _): self = .fable
        case (_, 300?): self = .session
        case (_, 10080?): self = .week
        default: return nil
        }
    }

    public var title: String {
        switch self {
        case .session: return "Session"
        case .week: return "Week"
        case .fable: return "Fable"
        }
    }

    /// Short to long, the tie-break order of an account's windows.
    public var order: Int { rawValue }

    /// A provider's columns in the open card: Week first, then Fable week, then 5-hour.
    public var column: Int {
        switch self {
        case .week: return 0
        case .fable: return 1
        case .session: return 2
        }
    }
}

public enum Severity: Int, Comparable, Sendable {
    case calm, warn, critical

    /// The closed wings' warning bands; the open card colours only a full window.
    public init(pct: Int) {
        self = pct >= 95 ? .critical : pct >= 80 ? .warn : .calm
    }

    public static func < (a: Severity, b: Severity) -> Bool { a.rawValue < b.rawValue }
}

public struct UsageWindow: Equatable, Identifiable, Sendable {
    public let kind: WindowKind
    public let usedPct: Int
    public let resetAt: Date?
    public let asOf: Date?
    /// `fresh` is a reading from the last 300 s; anything else is shown with its age.
    public let isFresh: Bool

    public var id: WindowKind { kind }
    public var severity: Severity { Severity(pct: usedPct) }

    /// Shown with its age: a stale reading, or any reading once the last read failed, since the
    /// numbers on screen are then the last good ones.
    public func isOld(readFailed: Bool) -> Bool { readFailed || !isFresh }
}

public struct UsageAccount: Equatable, Identifiable, Sendable {
    public let provider: String
    public let name: String
    public let windows: [UsageWindow]
    /// Why the account has no reading, such as "Token expired"; nil when it has one.
    public let problem: String?
    /// A Claude token can be renewed with a print-mode usage call, without a model turn.
    public let renewalArguments: [String]?
    /// Codex only; nil when the reader gave none.
    public var resetCredits: ResetCredits? = nil
    /// The plan, such as `max_20x` or `pro`; nil when the reader gave none.
    public var plan: String? = nil
    /// Orca starts the provider's next agent on this account.
    public var active = false
    /// The sign-in email Orca names; nil from an older swarm or for a login with none.
    public var email: String? = nil
    /// AGY only: the quota group of this row, such as "Gemini", since one email has two rows.
    public var group: String? = nil

    public var id: String { "\(provider)/\(name)" }
    /// The email in full, else the account name.
    public var shownName: String { email ?? name }
    public var worst: UsageWindow? { windows.max { ($0.usedPct, -$0.kind.order) < ($1.usedPct, -$1.kind.order) } }

    /// Any of its windows is old; an account with no reading has nothing old to show.
    public func isOld(readFailed: Bool) -> Bool { windows.contains { $0.isOld(readFailed: readFailed) } }

    /// A Claude reading with no 5h window: Max and Ultra plans no longer have one, so the
    /// Session column shows that, not a missing reading.
    public var hasNoSessionLimit: Bool {
        provider == "claude" && !windows.isEmpty && !windows.contains { $0.kind == .session }
    }
}

/// The problem of an account with no reading.
public let noReading = "No reading"

/// "30-day limit only": the account has a reading, but only of a limit the HUD has no column for,
/// such as a free Codex account's month.
func otherLimit(_ meters: [UsageMeter]) -> String? {
    guard let minutes = meters.first(where: { $0.usedPct != nil })?.windowMinutes, minutes > 0 else { return nil }
    return minutes % 1440 == 0 ? "\(minutes / 1440)-day limit only" : "\(minutes / 60)-hour limit only"
}

/// One account per provider and name, windows shortest first. A `no_source` row is left out:
/// it has nothing to show.
public func accounts(from meters: [UsageMeter]) -> [UsageAccount] {
    var order: [String] = []
    var grouped: [String: [UsageMeter]] = [:]
    // Only the providers the HUD can draw; a new provider shows once it has a mark.
    for meter in meters where meter.state != "no_source" && ["claude", "codex", "agy"].contains(meter.provider) {
        let key = "\(meter.provider)/\(meter.account ?? meter.label)"
        if grouped[key] == nil { order.append(key) }
        grouped[key, default: []].append(meter)
    }
    return order.map { key in
        let group = grouped[key]!
        var byKind: [WindowKind: UsageWindow] = [:]
        for meter in group {
            guard let window = meter.window, let pct = meter.usedPct,
                  let kind = WindowKind(window: window, minutes: meter.windowMinutes) else { continue }
            let reading = UsageWindow(
                kind: kind,
                usedPct: min(max(pct, 0), 100),
                resetAt: meter.resetTimeSeconds.map(Date.init(timeIntervalSince1970:)),
                asOf: meter.asOfSeconds.map(Date.init(timeIntervalSince1970:)),
                isFresh: meter.state == "fresh"
            )
            // Two Codex limits of one length share a column; the fuller one is the one to watch.
            if reading.usedPct > byKind[kind]?.usedPct ?? -1 { byKind[kind] = reading }
        }
        let windows = byKind.values.sorted { $0.kind.order < $1.kind.order }
        let first = group[0]
        return UsageAccount(
            provider: first.provider,
            name: first.account ?? first.label,
            windows: windows,
            problem: windows.isEmpty ? (group.compactMap(\.reason).first ?? otherLimit(group) ?? noReading) : nil,
            renewalArguments: first.provider == "claude" && group.contains(where: { $0.reasonCode == "token_expired" })
                ? ["run", "claude", "--account", first.account ?? first.label, "--", "-p", "/usage"] : nil,
            resetCredits: group.lazy.compactMap(\.resetCredits).first,
            plan: group.lazy.compactMap(\.plan).first,
            active: group.contains { $0.active == true },
            email: group.lazy.compactMap(\.email).first { !$0.isEmpty },
            // An older AGY row has no account and is named by its group already.
            group: first.provider == "agy" && first.account != nil ? first.label : nil
        )
    }
}

/// One provider's part of the open card, under its own heading: a column per limit kind its
/// accounts have, Week first, so Claude shows Week and Fable week and Codex shows Week and 5-hour.
public struct LedgerBlock: Equatable, Identifiable, Sendable {
    public let provider: String
    public let kinds: [WindowKind]
    /// Its accounts with a reading, in the reader's order.
    public let rows: [UsageAccount]

    public var id: String { provider }

    /// The row is AGY's next quota group of the email above it, so the email shows once over both.
    /// Two other rows with one email keep both, since each is its own account.
    public func continuesAbove(_ index: Int) -> Bool {
        guard rows.indices.contains(index), index > 0, let email = rows[index].email else { return false }
        let above = rows[index - 1]
        return rows[index].group != nil && above.group != nil && above.email == email
    }
}

/// The open card: a block per provider, Claude, then Codex, then AGY, then any other.
public struct Ledger: Equatable, Sendable {
    public let blocks: [LedgerBlock]
    /// Accounts with no reading, folded into one line.
    public let signedOut: [UsageAccount]

    public var rows: [UsageAccount] { blocks.flatMap(\.rows) }
    /// The most columns any block has, which sets the card's width.
    public var widest: Int { blocks.map(\.kinds.count).max() ?? 0 }
}

public func ledger(_ accounts: [UsageAccount]) -> Ledger {
    var providers = ["claude", "codex", "agy"]
    for account in accounts where !providers.contains(account.provider) { providers.append(account.provider) }
    let blocks = providers.compactMap { provider -> LedgerBlock? in
        let rows = accounts.filter { $0.provider == provider && !$0.windows.isEmpty }
        guard !rows.isEmpty else { return nil }
        let kinds = Set(rows.flatMap { $0.windows.map(\.kind) }).sorted { $0.column < $1.column }
        return LedgerBlock(provider: provider, kinds: kinds, rows: rows)
    }
    let signedOut = providers.flatMap { provider in accounts.filter { $0.provider == provider && $0.windows.isEmpty } }
    return Ledger(blocks: blocks, signedOut: signedOut)
}

/// When a window reaches 100% at its pace, before its reset; nil when it lasts, is full, or has no pace.
public func runsOutAt(_ pace: Pace?, now: Date) -> Date? {
    if case .fillsIn(let seconds) = pace { return now.addingTimeInterval(seconds) }
    return nil
}

/// "Sun 9:30 PM", "Sat 9 PM", "Jan 16" when it is 6 days or more away, since a weekday alone
/// would be ambiguous, or "now" when it is less than a minute away or past. `approximate` rounds to
/// the zone's own hour and says so, "Sat ~9 PM", for a pace; it never rounds to an hour gone by.
public func clockText(_ date: Date, now: Date, approximate: Bool = false, timeZone: TimeZone = .current) -> String {
    let ahead = date.timeIntervalSince(now)
    guard ahead >= 60 else { return "now" }
    if ahead >= 6 * 86400 { return formatted(date, "MMM d", timeZone) }
    var shown = date
    if approximate {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        // The zone's hour, since a zone such as +05:30 starts its hours on the half hour of UTC.
        let into = TimeInterval(calendar.component(.minute, from: date) * 60 + calendar.component(.second, from: date))
        let start = date.addingTimeInterval(-into)
        shown = into >= 1800 || start <= now ? start.addingTimeInterval(3600) : start
    }
    let minute = Calendar(identifier: .gregorian).dateComponents(in: timeZone, from: shown).minute ?? 0
    let text = formatted(shown, minute == 0 ? "EEE h a" : "EEE h:mm a", timeZone)
    guard approximate, let space = text.firstIndex(of: " ") else { return text }
    return text[..<space] + " ~" + text[text.index(after: space)...]
}

/// One formatter per format and zone: a card draws a few dozen times, and a new formatter costs
/// a fraction of a millisecond.
private let formatters = Mutex<[String: DateFormatter]>([:])

private func formatted(_ date: Date, _ format: String, _ timeZone: TimeZone) -> String {
    formatters.withLock { cache in
        let key = "\(format)|\(timeZone.identifier)"
        let formatter = cache[key] ?? {
            let formatter = DateFormatter()
            formatter.locale = Locale(identifier: "en_US_POSIX")
            formatter.timeZone = timeZone
            formatter.dateFormat = format
            return formatter
        }()
        cache[key] = formatter
        return formatter.string(from: date)
    }
}

/// "2h 44m", "3d 20h", "12m", "now": the two largest units, for a reset time.
public func shortDuration(until date: Date, now: Date) -> String {
    let interval = date.timeIntervalSince(now)
    // The reset time comes from a provider reply; Int(Double) traps on a value it cannot hold.
    guard interval.isFinite, interval >= 60 else { return "now" }
    let seconds = Int(min(interval, 99 * 86400))
    let days = seconds / 86400, hours = seconds % 86400 / 3600, minutes = seconds % 3600 / 60
    if days > 0 { return hours > 0 ? "\(days)d \(hours)h" : "\(days)d" }
    if hours > 0 { return minutes > 0 ? "\(hours)h \(minutes)m" : "\(hours)h" }
    return "\(minutes)m"
}
