"""Writes Sources/SwarmHUD/SilkscreenFont.swift from Silkscreen-Regular.ttf (SIL OFL 1.1, Google
Fonts), so the HUD binary carries its pixel face: SwarmHUD.app ships only its executable.

    python3 -I Tools/embed-font.py <path to Silkscreen-Regular.ttf>
"""
import base64
import hashlib
import pathlib
import sys
import textwrap

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "Sources/SwarmHUD/SilkscreenFont.swift"

TEMPLATE = '''// Silkscreen Regular by The Silkscreen Project Authors, SIL Open Font License 1.1 (ui/Fonts/OFL-Silkscreen.txt), from
// Google Fonts, sha256 {sha}. Written by Tools/embed-font.py; kept in the binary, because SwarmHUD.app
// ships only its executable (ui/Tools/build.sh). The open card sets its numbers, headings and tags in it.
import CoreText
import Foundation

enum SilkscreenFont {{
    /// The font's PostScript name once it is registered for this process; nil when that failed,
    /// and the card falls back to the system font.
    static let name: String? = {{
        guard let data = Data(base64Encoded: base64, options: .ignoreUnknownCharacters),
              let provider = CGDataProvider(data: data as CFData),
              let font = CGFont(provider) else {{ return nil }}
        // A second HUD process registers its own copy; a font already known by name still draws.
        _ = CTFontManagerRegisterGraphicsFont(font, nil)
        return font.postScriptName as String?
    }}()

    private static let base64 = """
{body}
"""
}}
'''


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    data = pathlib.Path(sys.argv[1]).read_bytes()
    if data[:4] != b"\x00\x01\x00\x00":
        sys.exit("not a TrueType font: " + sys.argv[1])
    body = "\n".join(textwrap.wrap(base64.b64encode(data).decode(), 120))
    OUT.write_text(TEMPLATE.format(sha=hashlib.sha256(data).hexdigest(), body=body))
    print(OUT)


if __name__ == "__main__":
    main()
