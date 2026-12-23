// The open usage card: the mascot and which account to use next, one line that says how fresh
// the numbers are, then a block per provider and one line for accounts with no reading.
import SwarmHUDCore
import SwiftUI

struct OpenContent: View {
    let model: UsageModel
    let live: Bool
    let now: Date

    var body: some View {
        let table = ledger(model.accounts)
        let nameColumn = model.nameColumn
        VStack(spacing: 0) {
            status.frame(height: Layout.header(notch: model.notch))
            Spacer().frame(height: Layout.belowStatus)
            if !table.blocks.isEmpty {
                let blocks = VStack(spacing: Layout.blockGap) {
                    ForEach(table.blocks) { block in
                        VStack(spacing: 0) {
                            BlockHead(block: block, nameColumn: nameColumn)
                            // Account order is the reader's inside a provider, so a sign-in never moves a row.
                            ForEach(Array(block.rows.enumerated()), id: \.element.id) { index, account in
                                // Only AGY splits one email into quota groups; two other rows with one email keep both.
                                let above = index > 0 ? block.rows[index - 1] : nil
                                let continues = account.group != nil && above?.group != nil
                                    && account.email != nil && above?.email == account.email
                                AccountRow(account: account, kinds: block.kinds, nameColumn: nameColumn, continues: continues,
                                           now: now, history: model.history, readFailed: model.readError != nil,
                                           readAt: model.readAt)
                                    .overlay(alignment: .top) {
                                        if index > 0 && !continues { Palette.glassRule.frame(height: 1) }
                                    }
                            }
                        }
                    }
                }
                // The card stops at `maxOpenHeight`; past it the rows scroll. Only then, because
                // `--snapshot`'s ImageRenderer draws a ScrollView empty.
                ViewThatFits(in: .vertical) {
                    blocks
                    ScrollView { blocks }
                }
            }
            if !table.signedOut.isEmpty {
                SignedOutLine(accounts: table.signedOut, renewing: model.renewing, onRenew: model.renew)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, Layout.inset)
        // A click that hits no button closes the card; buttons inside take their own clicks first.
        .contentShape(Rectangle())
        .onTapGesture { model.closeHUD?() }
    }

    /// The closed wing shows it on the left, so it stays on the left when the card opens. Who it is
    /// and who drew it shows on hover; the guests' licences ask for that credit.
    private var mascot: some View {
        let turn = model.mascotTurn(now: now)
        return model.mascot(now: now, height: Layout.openMascot, live: live)
            .frame(width: 1.6 * Layout.openMascot, height: Layout.openMascot)
            .help("\(MascotCast.name(turn)) · \(MascotCast.guest(turn)?.credit ?? "swarm's own art")")
    }

    /// The mascot and which account to use next left of the camera; how fresh the numbers are and
    /// the refresh key right of it.
    private var status: some View {
        let wing = max((model.openSize.width - 2 * Layout.inset - model.notch.width) / 2 - 12, 0)
        let best = bestAccount(model.accounts, history: model.history, now: now)
        return HStack(spacing: 0) {
            HStack(spacing: 10) {
                mascot
                VStack(alignment: .leading, spacing: 4) {
                    if let best {
                        // The email has the first line to itself; only a card too narrow for it cuts
                        // it, in the middle, and its tooltip shows it whole.
                        HStack(spacing: 0) {
                            Text("USE NEXT").font(Pixel.font(9)).foregroundStyle(Palette.glassDim).fixedSize()
                                .padding(.trailing, 8)
                            ProviderMark(provider: best.account.provider, size: 12).padding(.trailing, 5)
                            Text(best.account.shownName).fontWeight(.semibold).lineLimit(1).truncationMode(.middle)
                                .help(best.account.shownName)
                        }
                        .foregroundStyle(Palette.lit)
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(best.spoken(now: now))
                        HStack(spacing: 0) {
                            Text(best.paceText(now: now)).fixedSize()
                                .foregroundStyle(best.fullest >= 100 ? Palette.signal : Palette.lit)
                                // The line above already says it to VoiceOver.
                                .accessibilityHidden(true)
                            Text(" · " + roomText(best)).foregroundStyle(Palette.glassDim).lineLimit(1).truncationMode(.tail)
                        }
                        .font(.system(size: 11.5))
                        .help(roomText(best))
                    } else {
                        // The cause names the fix (for example "swarm not found; set SWARM_BIN").
                        Text(model.readError.map { "\($0) · retries each minute" } ?? "No usage reading")
                            .foregroundStyle(Palette.stale)
                            .lineLimit(1).truncationMode(.tail)
                            .help(model.readError ?? "")
                    }
                }
            }
            .frame(width: wing, alignment: .leading)
            Spacer(minLength: 0)
            HStack(spacing: 6) {
                if let refreshError = model.refreshError {
                    Text(refreshError).foregroundStyle(Palette.stale).lineLimit(1).truncationMode(.tail)
                } else {
                    Text(age).monospacedDigit()
                }
                // One line for every old reading, so the rows need no Reading column.
                if let old = oldText {
                    Text("·").accessibilityHidden(true)
                    Text(old).foregroundStyle(Palette.stale).monospacedDigit().lineLimit(1)
                }
                Button { model.refresh() } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 11, weight: .semibold))
                        // A quarter turn in one step while Orca is read, as the pack's knob.
                        .rotationEffect(.degrees(model.canRefresh ? 0 : 90))
                        .frame(width: 24, height: 24)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .foregroundStyle(model.canRefresh ? Palette.lit : Palette.glassOff)
                .disabled(!model.canRefresh)
                .help(model.refreshError ?? (model.canRefresh ? "Read Orca again" : "Reading Orca…"))
                .accessibilityLabel("Refresh usage")
            }
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(Palette.glassDim)
            .frame(width: wing, alignment: .trailing)
        }
        .font(.system(size: 12, weight: .medium))
    }

    /// The other provider's best account, since a limit on one provider leaves the other free.
    private func roomText(_ best: BestAccount) -> String {
        let others = model.accounts.filter { $0.provider != best.account.provider }
        // A full account is no room, so the line falls back to the count.
        if let other = bestAccount(others, history: model.history, now: now), other.fullest < 100 {
            return "then \(providerTitle(other.account.provider)) \(other.account.shownName), \(other.fullest)% used"
        }
        let read = model.accounts.filter { !$0.windows.isEmpty }.count
        return "\(read) \(read == 1 ? "account" : "accounts") read"
    }

    private var age: String {
        if model.readError != nil { return "read failed" }
        guard let readAt = model.readAt else { return "reading…" }
        let minutes = Int(now.timeIntervalSince(readAt) / 60)
        return minutes < 1 ? "updated now" : "updated \(minutes)m ago"
    }

    /// "3 read 3d ago": how many accounts show an old reading, and the oldest one's age. After a
    /// failed read every number is old. Nil when every reading is fresh.
    private var oldText: String? {
        let failed = model.readError != nil
        let old = model.accounts.filter { $0.isOld(readFailed: failed) }
        guard !old.isEmpty else { return nil }
        let ages = old.flatMap { $0.windows.filter { $0.isOld(readFailed: failed) }.compactMap(\.asOf) }
            + (failed ? [model.readAt].compactMap { $0 } : [])
        let count = old.count == model.accounts.filter({ !$0.windows.isEmpty }).count ? "all" : "\(old.count)"
        return ages.min().map { "\(count) read \(ageText(since: $0, now: now)) ago" } ?? "\(count) old"
    }
}
