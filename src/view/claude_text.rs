//! Remove control and format characters before a Claude send.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

pub fn cleaned(text: &str) -> String {
    text.chars()
        .filter(|&c| matches!(c, '\t' | '\n') || (!c.is_control() && !is_format(c)))
        .collect()
}

fn is_format(c: char) -> bool {
    // Unicode 17 General_Category=Cf, except ZWNJ and ZWJ. Variation selectors are Mn.
    matches!(c as u32,
        0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x0890..=0x0891
        | 0x08E2 | 0x180E | 0x200B | 0x200E..=0x200F | 0x202A..=0x202E
        | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB
        | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F
    )
}
