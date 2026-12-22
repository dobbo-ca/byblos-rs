//! Substitute glyphs for non-embedded fonts: port of byblos `internal/render/substitute.go`,
//! with the faces changed.
//!
//! A PDF that names a face without embedding a program gets one of the fourteen Foxit faces of
//! PDFium (BSD 3-Clause; the licence sits beside the fonts in `fonts/`), chosen by name with the
//! `/FontDescriptor` flag bits as the fallback. Each is a bare CFF, so it takes the CFF path of
//! an embedded one, with its codes mapped to glyphs by name ([`super::encodings`]) and its
//! advances read from the charstrings, except for the few glyphs whose charstring width differs
//! from the AFM one. See docs/decisions/foxit-substitute-fonts.md.

use super::encodings::{SYMBOL, WIN_ANSI, ZAPF_DINGBATS};

/// FontDescriptor flag bits (ISO 32000-1 table 123; the spec numbers bits from 1, so Serif is
/// "bit 2" = 1<<1).
pub const FLAG_FIXED_PITCH: i64 = 1;
pub const FLAG_SERIF: i64 = 1 << 1;
pub const FLAG_SYMBOLIC: i64 = 1 << 2;
pub const FLAG_ITALIC: i64 = 1 << 6;

/// One bundled face: its path under `fonts/`, its bytes, its code to glyph-name table and the
/// advances that replace its charstrings'.
struct Face {
    path: &'static str,
    data: &'static [u8],
    glyphs: &'static [(u8, &'static str)],
    widths: &'static [(u8, f64)],
}

macro_rules! face {
    ($f:literal, $glyphs:ident, $widths:expr) => {
        Face {
            path: concat!("fonts/Foxit", $f, ".cff"),
            data: include_bytes!(concat!("fonts/Foxit", $f, ".cff")),
            glyphs: &$glyphs,
            widths: $widths,
        }
    };
}

// The Adobe AFM advances of the (face, code) pairs where the Foxit charstring differs. In order
// of code: five (53), at (64), Euro (128), guilsinglleft (139), guilsinglright (155),
// guillemotleft (171), guillemotright (187), oslash (248).
const SANS_AFM: &[(u8, f64)] = &[(128, 556.0), (155, 333.0), (171, 556.0), (187, 556.0)];
const SANS_BOLD_AFM: &[(u8, f64)] = &[(64, 975.0), (128, 556.0)];
const SANS_ITALIC_AFM: &[(u8, f64)] = &[(64, 1015.0), (128, 556.0), (139, 333.0)];
const SANS_BOLD_ITALIC_AFM: &[(u8, f64)] = &[(53, 556.0), (64, 975.0), (128, 556.0), (248, 611.0)];
const SERIF_AFM: &[(u8, f64)] = &[(128, 500.0)];

/// Indexed `[family][style]`: Sans, Serif, Fixed by Regular, Bold, Italic, BoldItalic.
static FACES: [[Face; 4]; 3] = [
    [
        face!("Sans", WIN_ANSI, SANS_AFM),
        face!("SansBold", WIN_ANSI, SANS_BOLD_AFM),
        face!("SansItalic", WIN_ANSI, SANS_ITALIC_AFM),
        face!("SansBoldItalic", WIN_ANSI, SANS_BOLD_ITALIC_AFM),
    ],
    [
        face!("Serif", WIN_ANSI, SERIF_AFM),
        face!("SerifBold", WIN_ANSI, SERIF_AFM),
        face!("SerifItalic", WIN_ANSI, &[]),
        face!("SerifBoldItalic", WIN_ANSI, SERIF_AFM),
    ],
    [
        face!("Fixed", WIN_ANSI, &[]),
        face!("FixedBold", WIN_ANSI, &[]),
        face!("FixedItalic", WIN_ANSI, &[]),
        face!("FixedBoldItalic", WIN_ANSI, &[]),
    ],
];

static SYMBOL_FACE: Face = face!("Symbol", SYMBOL, &[]);
static DINGBATS_FACE: Face = face!("Dingbats", ZAPF_DINGBATS, &[]);

/// Go's `strings.ToLower` for the characters that matter here: simple case mapping, so U+0130
/// lowers to `i`, where Rust's full mapping would add a combining dot.
fn lower(c: char) -> char {
    if c == '\u{130}' {
        'i'
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

fn face(base_font: &[u8], flags: i64) -> Option<&'static Face> {
    let name = match base_font.iter().position(|&b| b == b'+') {
        Some(i) => base_font.get(i + 1..).unwrap_or(&[]), // subset tag ("ABCDEF+...")
        None => base_font,
    };
    let name: String = String::from_utf8_lossy(name).chars().map(lower).collect();
    let family = if name.contains("courier") {
        2 // Fixed
    } else if name.contains("times") {
        1 // Serif
    } else if name.contains("helvetica") || name.contains("arial") {
        0 // Sans
    } else if name.starts_with("symbol") {
        return Some(&SYMBOL_FACE);
    } else if name.contains("zapfdingbats") {
        return Some(&DINGBATS_FACE);
    } else if name.contains("symbol") || name.contains("dingbat") {
        return None; // some other symbol face, with an encoding of its own
    } else if flags & FLAG_SYMBOLIC != 0 {
        // An unknown-name symbolic face (Wingdings, a TeX math font): Latin glyphs for symbol
        // codes would misrender, so degrade to widths-only like the other symbol faces above.
        return None;
    } else if flags & FLAG_FIXED_PITCH != 0 {
        2
    } else if flags & FLAG_SERIF != 0 {
        1
    } else {
        0
    };
    let bold = name.contains("bold");
    let italic = name.contains("italic") || name.contains("oblique") || flags & FLAG_ITALIC != 0;
    let style = match (bold, italic) {
        (true, true) => 3,
        (true, false) => 1,
        (false, true) => 2,
        (false, false) => 0,
    };
    FACES.get(family)?.get(style)
}

/// `substituteFace`: maps a `/BaseFont` name plus descriptor flags to a bundled face path
/// (`fonts/FoxitSansBold.cff`), or `None` for an unknown symbolic face. Name wins over flags: the
/// standard-14 names and their everyday aliases (Arial for Helvetica, Times New Roman for Times,
/// Courier New for Courier) carry style in the name; anything unrecognised falls back to the
/// fixed-pitch/serif/italic flag bits.
pub fn substitute_face(base_font: &[u8], flags: i64) -> Option<&'static str> {
    face(base_font, flags).map(|f| f.path)
}

/// `substituteProgram`: the bundled bare CFF for a non-embedded font, or `None` for an unknown
/// symbolic face.
pub fn substitute_program(base_font: &[u8], flags: i64) -> Option<&'static [u8]> {
    face(base_font, flags).map(|f| f.data)
}

/// The code to glyph-name table of the face [`substitute_program`] returns.
pub fn substitute_glyphs(base_font: &[u8], flags: i64) -> Option<&'static [(u8, &'static str)]> {
    face(base_font, flags).map(|f| f.glyphs)
}

/// The advances that replace the charstring's in the face [`substitute_program`] returns.
pub fn substitute_widths(base_font: &[u8], flags: i64) -> Option<&'static [(u8, f64)]> {
    face(base_font, flags).map(|f| f.widths)
}

#[cfg(test)]
mod tests {
    use super::super::cff::cff_to_sfnt_named;
    use super::super::sfnt::{self, GlyphIndex, fixed::Int26_6};
    use super::*;
    use crate::limits::Limits;

    /// The standard-14 name mapping, the common aliases, the subset-tag strip, the
    /// descriptor-flag fallback for unknown names, and the faces with no substitute.
    #[test]
    fn face_mapping() {
        let cases: &[(&str, i64, Option<&str>)] = &[
            ("Helvetica", 0, Some("Sans")),
            ("Helvetica-Bold", 0, Some("SansBold")),
            ("Helvetica-Oblique", 0, Some("SansItalic")),
            ("Helvetica-BoldOblique", 0, Some("SansBoldItalic")),
            ("Times-Roman", 0, Some("Serif")),
            ("Times-Bold", 0, Some("SerifBold")),
            ("Times-Italic", 0, Some("SerifItalic")),
            ("Times-BoldItalic", 0, Some("SerifBoldItalic")),
            ("Courier", 0, Some("Fixed")),
            ("Courier-Bold", 0, Some("FixedBold")),
            ("Courier-Oblique", 0, Some("FixedItalic")),
            ("Courier-BoldOblique", 0, Some("FixedBoldItalic")),
            ("Symbol", 0, Some("Symbol")),
            ("ZapfDingbats", 0, Some("Dingbats")),
            ("SymbolMT", FLAG_SYMBOLIC, Some("Symbol")),
            // Aliases and subset tags seen across the corpus.
            ("Arial", 0, Some("Sans")),
            ("ArialMT", 0, Some("Sans")),
            ("Arial-BoldMT", 0, Some("SansBold")),
            ("ABCDEF+Arial-ItalicMT", 0, Some("SansItalic")),
            ("TimesNewRoman", 0, Some("Serif")),
            ("TimesNewRomanPS-BoldMT", 0, Some("SerifBold")),
            ("CourierNew", 0, Some("Fixed")),
            // Unknown names fall back by descriptor flags: fixed-pitch bit, serif bit, italic bit
            // (ISO 32000-1 table 123), else sans.
            ("Garamond", FLAG_SERIF, Some("Serif")),
            ("SomeMono", FLAG_FIXED_PITCH, Some("Fixed")),
            ("Whatever", FLAG_ITALIC, Some("SansItalic")),
            ("Whatever", 0, Some("Sans")),
            ("", 0, Some("Sans")),
            // An unknown-name SYMBOLIC face gets no Latin substitute, nor does another symbol
            // face; a recognised standard-14 name still wins over a stray symbolic bit.
            ("Wingdings", FLAG_SYMBOLIC, None),
            ("SegoeUISymbol", 0, None),
            ("Helvetica", FLAG_SYMBOLIC, Some("Sans")),
            // A proportional Monotype face must NOT be claimed for the fixed-pitch family by name.
            ("MonotypeCorsiva", 0, Some("Sans")),
            // Beyond the Go cases: the simple-case-mapping quirk and an invalid UTF-8 name.
            ("\u{130}talic", 0, Some("SansItalic")),
            ("Arial\u{fffd}", 0, Some("Sans")),
            ("TIMES-BOLD", 0, Some("SerifBold")),
        ];
        for &(name, flags, want) in cases {
            let want = want.map(|f| format!("fonts/Foxit{f}.cff"));
            assert_eq!(
                substitute_face(name.as_bytes(), flags),
                want.as_deref(),
                "substitute_face({name:?}, {flags:#x})"
            );
        }
        assert_eq!(
            substitute_face(b"Arial\xff", 0),
            Some("fonts/FoxitSans.cff")
        );
    }

    /// Every face passes the work gate and parses; every code of its table has a glyph that
    /// loads; the sampled advances are those of the standard-14 metrics.
    #[test]
    fn all_faces_load() {
        // The face, then (code, advance) pairs from the Adobe AFM files.
        let faces: &[(&str, &[(u8, f64)])] = &[
            (
                "Helvetica",
                &[
                    (b' ', 278.0),
                    (b'A', 667.0),
                    (b'W', 944.0),
                    (128, 556.0),
                    (171, 556.0),
                ],
            ),
            (
                "Helvetica-Bold",
                &[(b' ', 278.0), (b'A', 722.0), (b'@', 975.0)],
            ),
            ("Helvetica-Oblique", &[(b'A', 667.0), (b'@', 1015.0)]),
            (
                "Helvetica-BoldOblique",
                &[(b'A', 722.0), (b'5', 556.0), (b'@', 975.0), (248, 611.0)],
            ),
            ("Times-Roman", &[(b' ', 250.0), (b'A', 722.0), (128, 500.0)]),
            ("Times-Bold", &[(b'W', 1000.0)]),
            ("Times-Italic", &[(b'A', 611.0), (b'W', 833.0)]),
            ("Times-BoldItalic", &[(b'A', 667.0), (b'W', 889.0)]),
            ("Courier", &[(b' ', 600.0), (b'W', 600.0)]),
            ("Courier-Bold", &[(b'A', 600.0)]),
            ("Courier-Oblique", &[(b'A', 600.0)]),
            ("Courier-BoldOblique", &[(b'A', 600.0)]),
            // "a" is alpha in Symbol's encoding, "!" is a1 in ZapfDingbats'.
            ("Symbol", &[(b' ', 250.0), (b'A', 722.0)]),
            ("ZapfDingbats", &[(b' ', 278.0), (b'!', 974.0)]),
        ];
        let lim = Limits::default();
        let mut buf = sfnt::Buffer::default();
        for &(name, widths) in faces {
            let program = substitute_program(name.as_bytes(), 0).expect(name);
            let glyphs = substitute_glyphs(name.as_bytes(), 0).expect(name);
            let afm = substitute_widths(name.as_bytes(), 0).expect(name);
            let c = cff_to_sfnt_named(program, glyphs, afm).expect(name);
            let f = sfnt::Font::parse(&c.sfnt.otf, &lim).expect(name);
            for &(code, glyph) in glyphs {
                let gid = c.code2gid[usize::from(code)];
                assert_ne!(gid, 0, "{name}: no glyph {glyph}");
                f.load_glyph(&mut buf, GlyphIndex(gid), Int26_6(1000))
                    .unwrap_or_else(|e| panic!("{name} {glyph}: {e}"));
            }
            for &(code, want) in widths {
                assert_eq!(c.advance[usize::from(code)], want, "{name} code {code}");
            }
        }
    }
}
