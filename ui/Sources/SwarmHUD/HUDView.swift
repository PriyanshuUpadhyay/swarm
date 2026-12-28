import CoreText
import SwarmHUDCore
import SwiftUI

// "headroom", the design pack in ~/design-packs/swarm-hud: a black shape that grows out of the
// camera notch into a block per provider, a row per account. Lit means used: a meter's cells light
// as an account spends its limit. Orange is only for 100% used, amber for an old or failed reading, and
// a white tag says when a limit will run out before its reset. The rows scroll past the height cap.

extension Color {
    init(hex: UInt32) {
        self.init(red: Double(hex >> 16 & 0xFF) / 255, green: Double(hex >> 8 & 0xFF) / 255, blue: Double(hex & 0xFF) / 255)
    }
}

enum Palette {
    static let secondary = Color(hex: 0xA8A8B0)
    static let warn = Color(hex: 0xFFA049)
    static let critical = Color(hex: 0xFF5A4F)
    /// The mascot's sweat drop: a cue, not a warning, so it is not one of the severity colours.
    static let sweat = Color(hex: 0x7FC4FF)
    /// The closed ring's empty track.
    static let ringTrack = Color.white.opacity(0.18)

    // The open card's glass (headroom pack, tokens.css).
    /// A used cell, and every word on the glass.
    static let lit = Color(hex: 0xF2F2EC)
    /// Quiet words: headings, reset times, USED.
    static let glassDim = Color(hex: 0x8F8F88)
    /// The dotted edge of a free cell.
    static let glassOff = Color(hex: 0x5D5D59)
    /// Rules between rows.
    static let glassRule = Color(hex: 0x2A2A28)
    /// 100% used, and nothing else.
    static let signal = Color(hex: 0xFF5A1F)
    /// A reading older than 5 minutes, or a read that failed.
    static let stale = Color(hex: 0xD9A54A)

    /// The closed ring's colour for a severity: lit while calm, the severity colours past it.
    static func ring(_ severity: Severity) -> Color {
        switch severity {
        case .calm: return lit
        case .warn: return warn
        case .critical: return critical
        }
    }
}

/// Silkscreen, the glass's pixel face, for numbers, headings and tags; names and notes stay in the
/// system face. The system's monospaced face stands in if the font data does not load.
@MainActor
enum Pixel {
    static func font(_ size: CGFloat) -> Font {
        SilkscreenFont.descriptor.map { Font(CTFontCreateWithFontDescriptor($0, size, nil)) }
            ?? .system(size: size, weight: .semibold, design: .monospaced)
    }
}

enum Layout {
    /// Each closed wing beside the camera: the closed ear, then 40 pt for the 24 pt tall mascot or
    /// the 15 pt ring. Wide guests such as the crab shrink to the 40 pt.
    static let wing: CGFloat = 46
    static let closedMascot: CGFloat = 24
    /// The open card's mascot, in the header beside the answer.
    static let openMascot: CGFloat = 40
    /// The closed shape's concave top corners.
    static let closedEar: CGFloat = 6
    /// The widest open card; fewer limit kinds and shorter emails make it narrower.
    static let openWidth: CGFloat = 1400
    /// The narrowest: the header's two sides still fit beside the camera.
    static let minOpenWidth: CGFloat = 820
    /// About 12 accounts in three blocks fit, then the rows scroll; the panel adds room for the shadow.
    static let maxOpenHeight: CGFloat = 660
    /// The open shape's concave top corners, which the content must clear.
    static let ear: CGFloat = 14
    static let inset: CGFloat = ear + 12
    static let rowPadding: CGFloat = 8
    static let belowStatus: CGFloat = 6
    /// The header: the mascot and two lines of answer, never shorter than the notch.
    static func header(notch: CGSize) -> CGFloat { max(notch.height, 56) }
    /// A provider's heading, over its rule.
    static let blockHead: CGFloat = 24
    /// Between two provider blocks.
    static let blockGap: CGFloat = 10
    /// An account row: the email over its plan, the cells on one line.
    static let row: CGFloat = 40
    /// The line for accounts with no reading, with its gap above.
    static let needs: CGFloat = 40
    static let bottom: CGFloat = 10
    /// The next-pick square.
    static let markColumn: CGFloat = 12
    /// The email column is as wide as the longest email, and at least this.
    static let minNameColumn: CGFloat = 170
    /// Holds "100%" in the pixel face.
    static let valueColumn: CGFloat = 44
    /// The meter: a cell per 10%, with a gap between cells.
    static let meterCells = 10
    static let meterCell: CGFloat = 5
    static let meterStep: CGFloat = meterCell + 2
    static let meterWidth: CGFloat = CGFloat(meterCells) * meterStep - (meterStep - meterCell)
    /// A limit column's width when the card is not at its widest: number, USED, meter and the note
    /// ("runs out Sat ~9 PM").
    static let idealCell: CGFloat = 300
    /// The narrowest that still holds a "back Sun 11:13 AM" tag.
    static let minCell: CGFloat = 270
    static let gap: CGFloat = 12
    /// Kept free beside the open card on a screen it would fill.
    static let screenMargin: CGFloat = 8
    /// An email in the row's face.
    static let nameFont: CGFloat = 13

    /// Wide enough for the longest shown name. `card` narrows it on a screen with no room, where a
    /// long email is cut in the middle and its tooltip shows it whole.
    static func nameColumn(_ accounts: [UsageAccount]) -> CGFloat {
        let widest = accounts.map { textWidth($0.shownName, size: nameFont, digits: false, weight: .medium) }.max() ?? 0
        return max(widest + 4, minNameColumn)
    }

    /// The header's mascot, "USE NEXT" and provider mark, before the email, and its gap to the camera.
    static let answerLead: CGFloat = 1.6 * openMascot + 100

    /// The open card's width and its email column. Wide enough for `kinds` columns of `idealCell`
    /// beside the names, and for the longest email in the header left of the camera, so a card of
    /// short emails has no wide empty bar. With less room the limit columns give way to `minCell`,
    /// then the email column.
    static func card(kinds: Int, nameColumn: CGFloat, notch: CGFloat, screen: CGFloat) -> (width: CGFloat, nameColumn: CGFloat) {
        let columns = CGFloat(kinds)
        let edges = 2 * inset + 2 * rowPadding + markColumn + gap + columns * gap
        let table = edges + nameColumn + columns * idealCell
        let header = 2 * (inset + answerLead + nameColumn) + notch
        let width = min(max(table, header, minOpenWidth), openWidth, screen - 2 * screenMargin)

        return (width, min(nameColumn, max(width - edges - columns * minCell, minNameColumn)))
    }

    /// Between the items in a closed wing.
    static let wingGap: CGFloat = 4
    /// The closed wings' count, "needs you" and percent; the model tags are a size smaller.
    static let wingFont: CGFloat = 11
    static let tagFont: CGFloat = 10
    static let tagPadding: CGFloat = 5

    /// The width of `text` in the system font at `size` and `weight`, rounded up: a closed wing's
    /// words, or an open card's email. `digits` measures fixed-width digits, as the count and the
    /// percent draw.
    static func textWidth(_ text: String, size: CGFloat, digits: Bool, weight: NSFont.Weight = .semibold) -> CGFloat {
        let font = digits ? NSFont.monospacedDigitSystemFont(ofSize: size, weight: weight)
                          : NSFont.systemFont(ofSize: size, weight: weight)
        return ceil((text as NSString).size(withAttributes: [.font: font]).width)
    }

    /// How much each closed wing grows for `text`: the wider side, so the shape stays centred.
    static func wingExtra(_ text: WingText) -> CGFloat {
        let left = text.left.map { wingGap + textWidth($0, size: wingFont, digits: true) } ?? 0
        let right = text.tags.reduce(0) { $0 + wingGap + textWidth($1, size: tagFont, digits: false) + 2 * tagPadding }
            + (text.number.map { wingGap + textWidth($0, size: wingFont, digits: true) } ?? 0)
        return max(left, right)
    }


    /// The least notch height the HUD assumes, also the closed height on a Mac with no notch reading.
    static let minNotch: CGFloat = 37
}

extension UsageModel {
    /// The hover check reads this on every mouse move, so it is plain arithmetic on the cached wings.
    var closedSize: CGSize {
        CGSize(width: max(notch.width, 32) + 2 * (Layout.wing + wingExtra), height: notch.height)
    }

    /// What the owner sees now: the open card or the closed wings.
    var shownSize: CGSize { isOpen ? openSize : closedSize }

    /// The open card's width and email column on this screen.
    func card(_ table: Ledger) -> (width: CGFloat, nameColumn: CGFloat) {
        Layout.card(kinds: table.widest, nameColumn: nameColumn, notch: notch.width, screen: screenWidth)
    }

    var openSize: CGSize {
        let table = ledger(accounts)
        var height = Layout.header(notch: notch) + Layout.belowStatus + Layout.bottom
        for block in table.blocks {
            height += Layout.blockHead + CGFloat(block.rows.count) * Layout.row
        }
        height += CGFloat(max(table.blocks.count - 1, 0)) * Layout.blockGap
        if !table.signedOut.isEmpty { height += Layout.needs }
        return CGSize(width: card(table).width, height: min(height, Layout.maxOpenHeight))
    }
}

/// The notch outline: concave ears at the top corners, rounded bottom corners.
struct NotchShape: Shape {
    var ear: CGFloat
    var radius: CGFloat

    var animatableData: AnimatablePair<CGFloat, CGFloat> {
        get { AnimatablePair(ear, radius) }
        set { (ear, radius) = (newValue.first, newValue.second) }
    }

    func path(in rect: CGRect) -> Path {
        let ear = min(ear, rect.height / 3), radius = min(radius, rect.height / 2)
        var path = Path()
        path.move(to: CGPoint(x: rect.minX, y: rect.minY))
        path.addQuadCurve(to: CGPoint(x: rect.minX + ear, y: rect.minY + ear), control: CGPoint(x: rect.minX + ear, y: rect.minY))
        path.addLine(to: CGPoint(x: rect.minX + ear, y: rect.maxY - radius))
        path.addQuadCurve(to: CGPoint(x: rect.minX + ear + radius, y: rect.maxY), control: CGPoint(x: rect.minX + ear, y: rect.maxY))
        path.addLine(to: CGPoint(x: rect.maxX - ear - radius, y: rect.maxY))
        path.addQuadCurve(to: CGPoint(x: rect.maxX - ear, y: rect.maxY - radius), control: CGPoint(x: rect.maxX - ear, y: rect.maxY))
        path.addLine(to: CGPoint(x: rect.maxX - ear, y: rect.minY + ear))
        path.addQuadCurve(to: CGPoint(x: rect.maxX, y: rect.minY), control: CGPoint(x: rect.maxX - ear, y: rect.minY))
        path.closeSubpath()
        return path
    }
}

struct HUDView: View {
    let model: UsageModel
    /// False in `--snapshot`, where the clock is fixed and nothing animates.
    let live: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var open: Bool { model.isOpen }
    private var size: CGSize { model.shownSize }
    private var shape: NotchShape {
        NotchShape(ear: open ? Layout.ear : Layout.closedEar, radius: open ? 28 : 13)
    }

    private var geometryAnimation: Animation? {
        guard live, !reduceMotion else { return nil }
        // Opening may overshoot a little; closing must look like the panel simply left.
        return open ? .spring(response: 0.42, dampingFraction: 0.82) : .spring(response: 0.45, dampingFraction: 1)
    }

    var body: some View {
        TimelineView(.periodic(from: .now, by: live ? 30 : 3600)) { context in
            let now = model.now ?? context.date
            ZStack(alignment: .top) {
                Color.black
                if open {
                    OpenContent(model: model, live: live, now: now)
                        .transition(reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 0.97, anchor: .top)))
                } else {
                    ClosedWings(model: model, live: live, now: now)
                }
            }
            .frame(width: size.width, height: size.height, alignment: .top)
            .clipShape(shape)
            .shadow(color: .black.opacity(open ? 0.46 : 0), radius: open ? 13 : 0, y: open ? 10 : 0)
            .animation(geometryAnimation, value: open)
            // A new count or model tag widens the closed wings with the same spring, not a snap.
            .animation(geometryAnimation, value: model.wingExtra)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        }
        .environment(\.colorScheme, .dark)
    }
}

func providerTitle(_ provider: String) -> String {
    switch provider {
    case "claude": return "Claude"
    case "codex": return "Codex"
    case "agy": return "AGY"
    default: return provider
    }
}

/// Gray, so only warnings carry colour; the shapes still tell the providers apart.
struct ProviderMark: View {
    let provider: String
    var size: CGFloat = 14

    var body: some View {
        Canvas { context, canvas in
            let s = canvas.width / 14
            if provider == "claude" {
                for angle in stride(from: 0.0, to: 180, by: 45) {
                    var line = Path()
                    line.move(to: CGPoint(x: 7 * s, y: 1.5 * s))
                    line.addLine(to: CGPoint(x: 7 * s, y: 12.5 * s))
                    let turn = CGAffineTransform(translationX: 7 * s, y: 7 * s).rotated(by: angle * .pi / 180).translatedBy(x: -7 * s, y: -7 * s)
                    context.stroke(line.applying(turn), with: .color(Palette.secondary), style: .init(lineWidth: 1.7 * s, lineCap: .round))
                }
            } else if provider == "agy" {
                context.fill(Self.sparkle(cx: 5.8 * s, cy: 6.2 * s, r: 5.0 * s), with: .color(Palette.secondary))
                context.fill(Self.sparkle(cx: 11.3 * s, cy: 10.6 * s, r: 2.2 * s), with: .color(Palette.secondary.opacity(0.78)))
            } else {
                context.stroke(Path(roundedRect: CGRect(x: s, y: s, width: 12 * s, height: 12 * s), cornerRadius: 3.5 * s),
                               with: .color(Palette.secondary), lineWidth: 1.6 * s)
                var prompt = Path()
                prompt.move(to: CGPoint(x: 4.3 * s, y: 5.2 * s))
                prompt.addLine(to: CGPoint(x: 6.3 * s, y: 7 * s))
                prompt.addLine(to: CGPoint(x: 4.3 * s, y: 8.8 * s))
                prompt.move(to: CGPoint(x: 7.6 * s, y: 9 * s))
                prompt.addLine(to: CGPoint(x: 10 * s, y: 9 * s))
                context.stroke(prompt, with: .color(Palette.secondary), style: .init(lineWidth: 1.4 * s, lineCap: .round))
            }
        }
        .frame(width: size, height: size)
        .accessibilityLabel(providerTitle(provider))
    }

    /// A four-pointed star with concave sides, matching AGY's twin-star mascot.
    private static func sparkle(cx: CGFloat, cy: CGFloat, r: CGFloat) -> Path {
        var path = Path()
        let center = CGPoint(x: cx, y: cy)
        path.move(to: CGPoint(x: cx, y: cy - r))
        path.addQuadCurve(to: CGPoint(x: cx + r, y: cy), control: center)
        path.addQuadCurve(to: CGPoint(x: cx, y: cy + r), control: center)
        path.addQuadCurve(to: CGPoint(x: cx - r, y: cy), control: center)
        path.addQuadCurve(to: CGPoint(x: cx, y: cy - r), control: center)
        path.closeSubpath()
        return path
    }
}

extension BestAccount {
    /// "2% used", "82% used · runs out Sat ~9 PM", "all full · back Sun 11:13 AM": the fullest
    /// limit's use, then a time only when one fills before its reset, so a HUD with no pace yet
    /// never claims that the account lasts.
    func paceText(now: Date) -> String {
        let used = "\(fullest)% used"
        switch outlook {
        case .left(let seconds): return "\(used) · runs out \(clockText(now.addingTimeInterval(seconds), now: now, rounding: .hour))"
        case .lasts: return used
        case .allFull(let resetAt): return "all full" + (resetAt.map { " · back \(clockText($0, now: now))" } ?? "")
        }
    }

    /// The same times as `paceText`, so VoiceOver and the card agree.
    func spoken(now: Date) -> String {
        let used = "Best account \(account.shownName), \(fullest) percent used"
        switch outlook {
        case .left(let seconds):
            return "\(used), runs out about \(clockText(now.addingTimeInterval(seconds), now: now, rounding: .spokenHour))"
        case .lasts: return used
        case .allFull(let resetAt):
            return "All accounts full" + (resetAt.map { ", \(account.shownName) back \(clockText($0, now: now))" } ?? "")
        }
    }
}
