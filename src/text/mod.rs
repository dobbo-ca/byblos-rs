//! Text extraction. So far the font decoding it rests on: the `/ToUnicode` CMap ([`cmap`]) and
//! glyph names to Unicode (Adobe Glyph List specification section 2). `glyphlist.txt` is
//! Adobe's (BSD 3-Clause, see NOTICE).

pub mod cmap;

use std::collections::HashMap;
use std::sync::OnceLock;

/// The longest name a PDF may use (ISO 32000-1 annex C).
const MAX_GLYPH_NAME: usize = 127;

fn glyph_list() -> &'static HashMap<&'static str, &'static str> {
    static LIST: OnceLock<HashMap<&str, &str>> = OnceLock::new();
    LIST.get_or_init(|| {
        include_str!("glyphlist.txt")
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once(';'))
            .collect()
    })
}

/// A scalar value written as upper-case hexadecimal digits.
fn hex_char(s: &str) -> Option<char> {
    if !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')) {
        return None;
    }
    char::from_u32(u32::from_str_radix(s, 16).ok()?)
}

fn component(part: &str, out: &mut String) {
    if let Some(values) = glyph_list().get(part) {
        out.extend(values.split_whitespace().filter_map(hex_char));
        return;
    }
    if let Some(hex) = part.strip_prefix("uni")
        && !hex.is_empty()
        && hex.len().is_multiple_of(4)
    {
        let chars: Option<String> = (0..hex.len())
            .step_by(4)
            .map(|i| hex.get(i..i + 4).and_then(hex_char))
            .collect();
        if let Some(chars) = chars {
            out.push_str(&chars);
            return;
        }
    }
    if let Some(hex) = part.strip_prefix('u')
        && (4..=6).contains(&hex.len())
    {
        out.extend(hex_char(hex));
    }
}

/// Appends the text of the glyph called `name`: a `.suffix` is dropped, `_` joins ligature
/// parts, and each part is looked up in the glyph list or read as `uniXXXX` or `uXXXXXX`.
/// False, with `out` unchanged, when nothing is known.
pub fn glyph_to_unicode(name: &[u8], out: &mut String) -> bool {
    if name.len() > MAX_GLYPH_NAME {
        return false;
    }
    let Ok(name) = std::str::from_utf8(name) else {
        return false;
    };
    let before = out.len();
    let stem = name.split('.').next().unwrap_or_default();
    for part in stem.split('_') {
        component(part, out);
    }
    out.len() > before
}

#[cfg(test)]
mod tests {
    use super::glyph_to_unicode;

    #[test]
    fn glyph_names() {
        for (name, want) in [
            ("A", "A"),
            ("afii10017", "\u{410}"),
            ("Tcommaaccent", "\u{162}"),
            ("dalethatafpatah", "\u{5d3}\u{5b2}"),
            ("uni00410042", "AB"),
            ("u1F600", "\u{1f600}"),
            ("a.sc", "a"),
            ("f_f_i", "ffi"),
            (".notdef", ""),
            ("uniD800", ""),
            ("g42", ""),
        ] {
            let mut out = String::new();
            let known = glyph_to_unicode(name.as_bytes(), &mut out);
            assert_eq!((out.as_str(), known), (want, !want.is_empty()), "{name}");
        }
    }
}
