// The open card's provider blocks: a heading per provider, a row per account, a cell per limit.
// Every number says USED and lights cells as the account spends its limit (headroom pack).
import SwarmHUDCore
import SwiftUI

/// A provider's heading: its mark and name over the email column, then its own limit columns.
struct BlockHead: View {
    let block: LedgerBlock
    let nameColumn: CGFloat

    var body: some View {
        HStack(spacing: Layout.gap) {
            HStack(spacing: 6) {
                ProviderMark(provider: block.provider, size: 11)
                Text(providerTitle(block.provider).uppercased())
            }
            .frame(width: Layout.markColumn + Layout.gap + nameColumn, alignment: .leading)

            ForEach(block.kinds, id: \.self) { kind in
                Text(columnTitle(kind)).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .font(Pixel.font(9))
        .foregroundStyle(Palette.glassDim)
        .padding(.horizontal, Layout.rowPadding)
        .frame(height: Layout.blockHead)
        // The head line: a thin lit rule, as on the pack's ledger.
        .overlay(alignment: .bottom) { Palette.lit.opacity(0.55).frame(height: 1) }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }
}

func columnTitle(_ kind: WindowKind) -> String {
    switch kind {
    case .session: return "5-HOUR"
    case .week: return "WEEK"
    case .fable: return "FABLE WEEK"
    }
}

/// One account: the next-pick square, its email over its plan, then a cell per column.
struct AccountRow: View {
    let account: UsageAccount
    let kinds: [WindowKind]
    let nameColumn: CGFloat
    /// AGY's second quota group of one email: the email shows once, over both rows.
    let continues: Bool
    let now: Date
    let history: [HistorySample]
    /// The last read failed, so every number on screen is at least as old as `readAt`.
    let readFailed: Bool
    let readAt: Date?

    var body: some View {
        HStack(spacing: Layout.gap) {
            NextMark(active: account.active, hidden: continues)
            AccountName(account: account, continues: continues)
                .frame(width: nameColumn, alignment: .leading)

            ForEach(kinds, id: \.self) { kind in
                if let window = account.windows.first(where: { $0.kind == kind }) {
                    WindowCell(window: window, pace: pace(account: account, window: window, history: history, now: now),
                               old: oldAge(window), now: now)
                } else {
                    // The column is the provider's, so this account may have no such limit.
                    let noLimit = kind == .session && account.hasNoSessionLimit
                    Text(noLimit ? "no 5-hour limit" : "—")
                        .font(.system(size: 11.5)).foregroundStyle(Palette.glassDim)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .help(noLimit ? "This Claude plan has no 5-hour limit" : "No \(kind.title) reading")
                        .accessibilityLabel(noLimit ? "no 5-hour limit" : "\(kind.title) no reading")
                }
            }
        }
        .padding(.horizontal, Layout.rowPadding)
        .frame(height: Layout.row)
        .accessibilityElement(children: .combine)
    }

    /// "3d", for a window whose reading is older than 5 minutes; a failed read makes every number
    /// at least as old as the last good read. Nil for a fresh one.
    private func oldAge(_ window: UsageWindow) -> String? {
        guard window.isOld(readFailed: readFailed) else { return nil }
        let at = [window.asOf, readFailed ? readAt : nil].compactMap { $0 }.min()
        // One unit, "4h" or "3d", so the note fits beside the meter.
        return at.map { ageText(since: $0, now: now).split(separator: " ").first.map(String.init) ?? "" } ?? "a while"
    }
}

/// "<1m", "45m", "3d": how long ago a reading was taken.
func ageText(since date: Date, now: Date) -> String {
    // shortDuration says "now" under a minute, which reads wrong for an age.
    now.timeIntervalSince(date) < 60 ? "<1m" : shortDuration(until: now, now: date)
}

/// A lit square on the account Orca uses next, a dotted one elsewhere.
struct NextMark: View {
    let active: Bool
    var hidden = false

    var body: some View {
        Group {
            if hidden {
                Color.clear
            } else if active {
                Rectangle().fill(Palette.lit).frame(width: 7, height: 7)
                    .help("Orca uses this account next")
                    .accessibilityLabel("Orca uses this account next")
            } else {
                Rectangle().strokeBorder(Palette.glassOff, style: StrokeStyle(lineWidth: 1, dash: [1, 1]))
                    .frame(width: 7, height: 7)
                    .accessibilityHidden(true)
            }
        }
        .frame(width: Layout.markColumn, height: 7)
    }
}

/// The email in full, over the plan tag or the AGY quota group and any Codex resets.
struct AccountName: View {
    let account: UsageAccount
    let continues: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            if !continues {
                Text(account.shownName)
                    .font(.system(size: Layout.nameFont, weight: .medium))
                    .foregroundStyle(Palette.lit)
                    // The column fits the longest email; only a narrow screen cuts one, in the middle.
                    .lineLimit(1).truncationMode(.middle)
                    .help(account.shownName)
            }
            HStack(spacing: 6) {
                if let group = account.group {
                    Text(group.uppercased()).font(Pixel.font(8)).foregroundStyle(Palette.glassDim)
                } else if let plan = account.plan {
                    Text(plan.replacingOccurrences(of: "_", with: " ").uppercased())
                        .font(Pixel.font(8))
                        .foregroundStyle(Palette.glassDim)
                        .padding(.horizontal, 3).padding(.vertical, 1)
                        .overlay(Rectangle().strokeBorder(Palette.glassOff, lineWidth: 1))
                        .fixedSize()
                }
                if let credits = account.resetCredits, let short = credits.short() {
                    Text(short).font(.system(size: 10.5)).foregroundStyle(Palette.glassDim).lineLimit(1)
                        .help("\(credits.text() ?? short)\nRedeem one in ChatGPT settings.")
                }
            }
        }
        // One label, so a second AGY row, which draws no email, still names it.
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
    }

    private var spoken: String {
        [account.shownName, account.group ?? account.plan.map { "\($0.replacingOccurrences(of: "_", with: " ")) plan" },
         account.resetCredits?.text()].compactMap { $0 }.joined(separator: ", ")
    }
}

/// "28% USED", ten cells, then one note: the orange tag of a full window ("back Sun 11:13 AM"),
/// the white tag of one that runs out before its reset ("runs out Sat ~9 PM"), else its reset time.
/// An old reading adds its age in amber.
struct WindowCell: View {
    let window: UsageWindow
    let pace: Pace?
    /// The reading's age when it is older than 5 minutes.
    let old: String?
    let now: Date

    private var full: Bool { window.usedPct >= 100 }
    private var runsOut: Date? { runsOutAt(pace, now: now) }

    var body: some View {
        HStack(spacing: 6) {
            Text("\(window.usedPct)%")
                .font(Pixel.font(13))
                .lineLimit(1).fixedSize()
                .foregroundStyle(full ? Palette.signal : Palette.lit)
                .frame(width: Layout.valueColumn, alignment: .trailing)
            Text("USED").font(Pixel.font(7)).foregroundStyle(Palette.glassDim).fixedSize()
            CellMeter(usedPct: window.usedPct)
            note

            if let old {
                // The age keeps its number in a narrow cell; the reset time gives way first.
                ViewThatFits(in: .horizontal) {
                    ageText("read \(old) ago")
                    ageText("\(old) ago")
                    ageText(old)
                }
                .layoutPriority(1)
            }
            Spacer(minLength: 0)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
    }

    private func ageText(_ text: String) -> some View {
        Text(text).font(.system(size: 11)).foregroundStyle(Palette.stale).lineLimit(1).fixedSize()
    }

    @ViewBuilder private var note: some View {
        if full {
            Tag(text: window.resetAt.map { "back \(clockText($0, now: now))" } ?? "full · reset time unknown",
                fill: Palette.signal)
        } else if let runsOut {
            Tag(text: "runs out \(clockText(runsOut, now: now, approximate: true))", fill: Palette.lit)
        } else if let reset = window.resetAt {
            Text(resetText(reset)).font(.system(size: 11.5).monospacedDigit())
                .foregroundStyle(Palette.glassDim).lineLimit(1)
                .help("Resets \(clockText(reset, now: now)), in \(shortDuration(until: reset, now: now))")
        }
    }

    /// "Sun 9:30 PM", or "resets now" once the time has come.
    private func resetText(_ reset: Date) -> String {
        let text = clockText(reset, now: now)
        return text == "now" ? "resets now" : text
    }

    private var spoken: String {
        var parts = ["\(window.kind.title) \(window.usedPct) percent used"]
        if full {
            parts.append(window.resetAt.map { "full, back \(clockText($0, now: now))" } ?? "full, reset time unknown")
        } else if let runsOut {
            parts.append("runs out about \(clockText(runsOut, now: now, approximate: true).replacingOccurrences(of: "~", with: ""))")
        } else if let reset = window.resetAt {
            parts.append("resets \(clockText(reset, now: now))")
        }
        if let old { parts.append("read \(old) ago") }
        return parts.joined(separator: ", ")
    }
}

/// Ten cells, one per 10%: lit cells are used, dotted ones free. Any use above zero lights one,
/// and a full window lights all ten in orange.
struct CellMeter: View {
    let usedPct: Int

    var body: some View {
        let lit = usedPct <= 0 ? 0 : min(10, Int((Double(usedPct) / 10).rounded(.up)))

        Canvas { context, size in
            let cell = CGSize(width: 5, height: size.height)
            for index in 0..<10 {
                let rect = CGRect(x: CGFloat(index) * 7, y: 0, width: cell.width, height: cell.height)
                if index < lit {
                    context.fill(Path(rect), with: .color(usedPct >= 100 ? Palette.signal : Palette.lit))
                } else {
                    context.stroke(Path(rect.insetBy(dx: 0.5, dy: 0.5)), with: .color(Palette.glassOff),
                                   style: StrokeStyle(lineWidth: 1, dash: [1, 1]))
                }
            }
        }
        .frame(width: Layout.meterWidth, height: 9)
        .accessibilityHidden(true)
    }
}

/// An inverted note: dark words on lit (it will run out early) or on orange (it is full).
struct Tag: View {
    let text: String
    let fill: Color

    var body: some View {
        Text(text)
            .font(.system(size: 10.5, weight: .semibold).monospacedDigit())
            .foregroundStyle(Color.black)
            .lineLimit(1)
            .padding(.horizontal, 5).padding(.vertical, 1.5)
            .background(RoundedRectangle(cornerRadius: 2).fill(fill))
            .fixedSize()
    }
}

/// Every account with no reading on one line, so three expired tokens cost one row, not three.
struct SignedOutLine: View {
    let accounts: [UsageAccount]
    let renewing: Set<String>
    let onRenew: (UsageAccount) -> Void

    var body: some View {
        let renewable = accounts.filter { $0.renewalArguments != nil }

        HStack(spacing: 10) {
            if Set(accounts.map(\.provider)).count == 1 { ProviderMark(provider: accounts[0].provider, size: 14) }
            Text(summary(renewable: renewable.count))
                .lineLimit(1).truncationMode(.tail)
                .help(accounts.map { "\($0.shownName): \($0.problem ?? noReading)" }.joined(separator: "\n"))

            if !renewable.isEmpty {
                if renewable.contains(where: { renewing.contains($0.id) }) {
                    ProgressView().controlSize(.mini).accessibilityLabel("Renewing tokens")
                } else {
                    Button(renewable.count == 1 ? "Renew" : "Renew all") { renewable.forEach(onRenew) }
                        .buttonStyle(.plain)
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(Palette.lit)
                        .underline()
                        .help("Run Claude on \(renewable.map(\.shownName).joined(separator: ", ")) in the background to renew the tokens, then refresh")
                        .fixedSize()
                }
            }
            Spacer(minLength: 0)
        }
        .font(.system(size: 12))
        .foregroundStyle(Palette.glassDim)
        .padding(.horizontal, 10)
        .frame(height: Layout.needs - 8)
        .overlay(Rectangle().strokeBorder(Palette.glassOff, style: StrokeStyle(lineWidth: 1, dash: [1, 2])))
        .padding(.top, 8)
    }

    /// "3 accounts need sign-in: a, b, c". An account that Renew cannot fix names its cause on the
    /// card, not only on hover.
    private func summary(renewable: Int) -> String {
        guard renewable < accounts.count else {
            let names = accounts.map(\.shownName).joined(separator: ", ")
            return "\(accounts.count) \(accounts.count == 1 ? "account needs" : "accounts need") sign-in: \(names)"
        }
        return "No reading: " + accounts.map { account in
            guard account.renewalArguments == nil, account.problem != noReading, let problem = account.problem else {
                return account.shownName
            }
            return "\(account.shownName) (\(problem))"
        }.joined(separator: ", ")
    }
}
