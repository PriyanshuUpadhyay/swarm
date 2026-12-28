// Silkscreen Regular by The Silkscreen Project Authors, SIL Open Font License 1.1
// (ui/Fonts/OFL-Silkscreen.txt), from Google Fonts. SwiftPM keeps the file in the binary, because
// SwarmHUD.app ships only its executable (ui/Tools/build.sh). The open card sets its numbers,
// headings and tags in it.
import CoreText
import Foundation

enum SilkscreenFont {
    /// The font, made straight from its data, so nothing is registered with the system; nil when
    /// the data is not a font, and the card falls back to the system font. Views draw on the main
    /// actor, and CoreText does not mark the descriptor `Sendable`.
    @MainActor static let descriptor =
        CTFontManagerCreateFontDescriptorFromData(Data(PackageResources.Silkscreen_Regular_ttf) as CFData)
}
