//! CMaps. [`CMap`] is a `/ToUnicode` one (ISO 32000-1 9.10.3): `codespacerange`, `bfchar` and
//! `bfrange`. Every other operator is skipped, and a syntax error keeps what was read before it.
//! [`CidMap`] is the encoding of a composite font (9.7.5), and is read strictly.

use crate::content::{Kind, Lexer};
use crate::error::{Error, Result};
use crate::limits::{Limits, check_cancel};
use std::sync::atomic::AtomicBool;

/// The longest destination string kept, in bytes.
const MAX_DST: usize = 512;
/// The most code space ranges kept.
const MAX_SPACES: usize = 256;
/// How many earlier ranges a lookup tries when ranges overlap.
// ponytail: an interval tree if a real file nests more than this.
const MAX_LOOKBACK: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Other,
    Space,
    Char,
    Range,
}

/// A `bfrange`, unexpanded, or a `bfchar` (`lo == hi`).
#[derive(Debug)]
struct Range {
    lo: u32,
    hi: u32,
    /// The largest `hi` of this range and every one sorted before it.
    reach: u32,
    /// UTF-16 of `lo`; the last unit counts up through the range.
    dst: Box<[u16]>,
}

/// The code space ranges of a CMap: code length, lowest and highest code.
#[derive(Debug, Default)]
struct Spaces(Vec<(usize, [u8; 4], [u8; 4])>);

impl Spaces {
    /// Adds a range. False, with nothing added, for codes of two lengths and past the cap.
    fn push(&mut self, lo: &[u8], hi: &[u8]) -> bool {
        if lo.len() != hi.len() || self.0.len() >= MAX_SPACES {
            return false;
        }
        let (mut l, mut h) = ([0; 4], [0; 4]);
        for (to, from) in l.iter_mut().zip(lo) {
            *to = *from;
        }
        for (to, from) in h.iter_mut().zip(hi) {
            *to = *from;
        }
        self.0.push((lo.len(), l, h));
        true
    }

    /// The length of the code at the start of `bytes`, or `None` when no range holds it.
    fn code_len(&self, bytes: &[u8]) -> Option<usize> {
        (1..=4).find(|&n| {
            bytes.get(..n).is_some_and(|c| {
                self.0.iter().any(|(len, lo, hi)| {
                    *len == n
                        && c.iter()
                            .zip(lo.iter().zip(hi))
                            .all(|(b, (l, h))| (l..=h).contains(&b))
                })
            })
        })
    }

    /// Whether a code can start with a shorter one, so that a string can be read in two ways.
    fn ambiguous(&self) -> bool {
        self.0.iter().any(|(len, lo, hi)| {
            self.0.iter().any(|(longer, low, high)| {
                let mut bytes = lo.iter().zip(hi).zip(low.iter().zip(high)).take(*len);
                len < longer && bytes.all(|((l, h), (low, high))| l <= high && low <= h)
            })
        })
    }
}

/// A parsed `/ToUnicode` CMap.
#[derive(Debug, Default)]
pub struct CMap {
    spaces: Spaces,
    /// Sorted by `lo`, later definitions after earlier ones.
    ranges: Vec<Range>,
    bytes: u64,
}

/// A source code: 1 to 4 bytes, big-endian.
fn code(s: &[u8]) -> Option<u32> {
    (1..=4)
        .contains(&s.len())
        .then(|| s.iter().fold(0u32, |v, &b| (v << 8) | u32::from(b)))
}

impl CMap {
    /// Parses the decoded bytes of a CMap stream.
    ///
    /// # Errors
    /// [`Error::Alloc`] when the map would pass `max_alloc`, [`Error::OutOfMemory`],
    /// [`Error::Cancelled`].
    pub fn parse(data: &[u8], limits: &Limits, cancel: &AtomicBool) -> Result<CMap> {
        let max = limits.alloc_limit();
        let mut map = CMap::default();
        let mut lex = Lexer::new(data);
        let mut section = Section::Other;
        // The source codes read so far: the bytes of each.
        let mut src: Vec<Vec<u8>> = Vec::new();
        // Inside a `bfrange` destination array: the next code and the last.
        let mut array: Option<(u32, u32)> = None;
        while let Ok(Some(t)) = lex.next_token() {
            check_cancel(cancel)?;
            match t.kind {
                Kind::Keyword => {
                    section = match t.text.as_ref() {
                        b"begincodespacerange" => Section::Space,
                        b"beginbfchar" => Section::Char,
                        b"beginbfrange" => Section::Range,
                        _ => Section::Other,
                    };
                    src.clear();
                    array = None;
                }
                Kind::String if section != Section::Other => {
                    if let Some((next, last)) = array {
                        if next <= last {
                            map.push(next, next, &t.text, max)?;
                        }
                        array = Some((next.saturating_add(1), last));
                        continue;
                    }
                    let want = if section == Section::Char { 1 } else { 2 };
                    if src.len() < want {
                        if code(&t.text).is_none() {
                            src.clear();
                            continue;
                        }
                        src.push(t.text.into_owned());
                        if section == Section::Space
                            && let [lo, hi] = src.as_slice()
                        {
                            map.spaces.push(lo, hi);
                            src.clear();
                        }
                        continue;
                    }
                    let lo = src.first().and_then(|s| code(s));
                    let hi = src.last().and_then(|s| code(s));
                    if let (Some(lo), Some(hi)) = (lo, hi) {
                        map.push(lo, hi, &t.text, max)?;
                    }
                    src.clear();
                }
                Kind::ArrayOpen if section == Section::Range => {
                    if let [lo, hi] = src.as_slice() {
                        array = code(lo).zip(code(hi));
                    }
                    src.clear();
                }
                _ => {
                    // A name takes its slot of the destination array and stays unmapped.
                    if t.kind == Kind::Name
                        && let Some((next, last)) = array
                    {
                        array = Some((next.saturating_add(1), last));
                    }
                    if t.kind == Kind::ArrayClose {
                        array = None;
                    }
                    src.clear();
                }
            }
        }
        // Stable, so that of two definitions of a code the later one is found first.
        map.ranges.sort_by_key(|r| r.lo);
        let mut reach = 0;
        for r in &mut map.ranges {
            reach = reach.max(r.hi);
            r.reach = reach;
        }
        Ok(map)
    }

    fn push(&mut self, lo: u32, hi: u32, dst: &[u8], max: u64) -> Result<()> {
        if hi < lo || dst.is_empty() || dst.len() > MAX_DST {
            return Ok(());
        }
        // Twice the entry, for the vector's growth.
        let cost = 2 * size_of::<Range>() + dst.len() + 1;
        self.bytes = self.bytes.saturating_add(cost as u64);
        if self.bytes > max {
            return Err(Error::Alloc {
                got: self.bytes,
                max,
            });
        }
        let dst = dst
            .chunks(2)
            .map(|c| c.iter().fold(0u16, |v, &b| (v << 8) | u16::from(b)))
            .collect();
        self.ranges.try_reserve(1)?;
        self.ranges.push(Range {
            lo,
            hi,
            reach: hi,
            dst,
        });
        Ok(())
    }

    /// Appends the text of `code`. False, with `out` unchanged, when the map has none.
    pub fn lookup(&self, code: u32, out: &mut String) -> bool {
        let end = self.ranges.partition_point(|r| r.lo <= code);
        let below = self.ranges.get(..end).unwrap_or_default();
        for r in below.iter().rev().take(MAX_LOOKBACK) {
            if r.reach < code {
                break;
            }
            if code <= r.hi {
                let mut units = r.dst.to_vec();
                if let Some(last) = units.last_mut() {
                    *last = last.wrapping_add((code - r.lo) as u16);
                }
                let before = out.len();
                out.extend(char::decode_utf16(units).filter_map(|c| c.ok()));
                return out.len() > before;
            }
        }
        false
    }

    /// The length of the code at the start of `bytes` by the code space ranges, or `None`
    /// when no range holds it.
    pub fn code_len(&self, bytes: &[u8]) -> Option<usize> {
        self.spaces.code_len(bytes)
    }

    /// The work of [`Self::code_len`].
    pub(crate) fn code_work(&self) -> u64 {
        self.spaces.0.len() as u64
    }

    /// What the map holds, for the caller's allocation ledger.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

/// The CIDs from `cid` of the codes of `len` bytes from `lo` to `hi`.
#[derive(Debug)]
struct CidRange {
    len: u8,
    lo: u32,
    hi: u32,
    cid: u32,
}

impl CidRange {
    /// `None` for codes of two lengths or in the wrong order, and for what is not a CID.
    fn new(lo: &[u8], hi: &[u8], cid: f64) -> Option<CidRange> {
        let range = CidRange {
            len: u8::try_from(lo.len()).ok()?,
            lo: code(lo)?,
            hi: code(hi)?,
            cid: cid as u32,
        };
        let whole = cid.fract() == 0.0 && (0.0..=65535.0).contains(&cid);
        let fits = whole && lo.len() == hi.len() && range.lo <= range.hi;
        fits.then_some(range)
    }
}

/// The CMap that is the encoding of a composite font: `codespacerange`, `cidchar` and `cidrange`.
///
/// [`CMap`] passes over what it cannot read. Here a code that is read the wrong way is a wrong
/// glyph on the page, so damage, two CIDs for one code and a reference to another CMap are errors.
#[derive(Debug, Default)]
pub(crate) struct CidMap {
    spaces: Spaces,
    /// Sorted by `len` and `lo`; no two share a code.
    ranges: Vec<CidRange>,
    /// `/WMode` is 1: the text runs down.
    pub(crate) vertical: bool,
}

impl CidMap {
    /// What [`Self::parse`] can hold for each byte it reads: the shortest entry has five, and the
    /// vector grows by copies.
    pub(crate) const PARSE_BYTES: u64 = 12;

    /// Parses the decoded bytes of a CMap stream.
    ///
    /// # Errors
    /// [`Error::Malformed`] as described above, [`Error::OutOfMemory`], [`Error::Cancelled`].
    pub(crate) fn parse(data: &[u8], cancel: &AtomicBool) -> Result<CidMap> {
        let bad = || Error::Malformed("byblos: damaged or unsupported CMap".to_string());
        let mut map = CidMap::default();
        let mut lex = Lexer::new(data);
        let mut section = Section::Other;
        // The codes read so far of an entry.
        let mut src: Vec<Vec<u8>> = Vec::new();
        // The token before is the name WMode.
        let mut mode = false;
        while let Some(t) = lex.next_token()? {
            check_cancel(cancel)?;
            let is_mode = mode;
            mode = t.kind == Kind::Name && t.text.as_ref() == b"WMode";
            match (section, t.kind) {
                (Section::Other, Kind::Keyword) => match t.text.as_ref() {
                    b"begincodespacerange" => section = Section::Space,
                    b"begincidchar" => section = Section::Char,
                    b"begincidrange" => section = Section::Range,
                    b"usecmap" | b"usefont" | b"beginusematrix" | b"beginrearrangedfont" => {
                        return Err(bad());
                    }
                    _ => {}
                },
                (Section::Other, Kind::Number) if is_mode => {
                    if t.num != 0.0 && t.num != 1.0 {
                        return Err(bad());
                    }
                    map.vertical = t.num == 1.0;
                }
                (Section::Other, _) => {}
                (_, Kind::Keyword) => {
                    let end: &[u8] = match section {
                        Section::Space => b"endcodespacerange",
                        Section::Char => b"endcidchar",
                        _ => b"endcidrange",
                    };
                    if t.text.as_ref() != end || !src.is_empty() {
                        return Err(bad());
                    }
                    section = Section::Other;
                }
                (_, Kind::String) if code(&t.text).is_some() && src.len() < 2 => {
                    src.push(t.text.into_owned());
                    if section == Section::Space
                        && let [lo, hi] = src.as_slice()
                    {
                        if !map.spaces.push(lo, hi) {
                            return Err(bad());
                        }
                        src.clear();
                    }
                }
                (Section::Char | Section::Range, Kind::Number) if !t.damaged => {
                    let range = match (section, src.as_slice()) {
                        (Section::Char, [one]) => CidRange::new(one, one, t.num),
                        (Section::Range, [lo, hi]) => CidRange::new(lo, hi, t.num),
                        _ => None,
                    };
                    map.ranges.try_reserve(1)?;
                    map.ranges.push(range.ok_or_else(bad)?);
                    src.clear();
                }
                _ => return Err(bad()),
            }
        }
        map.ranges.sort_unstable_by_key(|r| (r.len, r.lo));
        let mut clash = false;
        map.ranges.dedup_by(|next, last| {
            if next.len != last.len || next.lo > last.hi {
                return false;
            }
            // They share codes: one range, when both say the same.
            clash |= last.cid.checked_add(next.lo - last.lo) != Some(next.cid);
            last.hi = last.hi.max(next.hi);
            true
        });
        if section != Section::Other || clash || map.spaces.ambiguous() {
            return Err(bad());
        }
        Ok(map)
    }

    /// The length of the code at the start of `bytes`, or `None` when it is not a code.
    pub(crate) fn code_len(&self, bytes: &[u8]) -> Option<usize> {
        self.spaces.code_len(bytes)
    }

    /// The work of [`Self::code_len`].
    pub(crate) fn code_work(&self) -> i64 {
        self.spaces.0.len() as i64
    }

    /// The CID of the code `bytes`, or `None` when the map has none.
    pub(crate) fn cid(&self, bytes: &[u8]) -> Option<u16> {
        let (len, code) = (bytes.len(), code(bytes)?);
        let key = |r: &CidRange| (usize::from(r.len), r.lo);
        let end = self.ranges.partition_point(|r| key(r) <= (len, code));
        let r = self.ranges.get(end.checked_sub(1)?)?;
        if usize::from(r.len) != len || code > r.hi {
            return None;
        }
        u16::try_from(r.cid.checked_add(code - r.lo)?).ok()
    }

    /// What the map holds, for the caller's allocation ledger.
    pub(crate) fn bytes(&self) -> u64 {
        let (spaces, ranges) = (self.spaces.0.capacity(), self.ranges.capacity());
        (24 * spaces + size_of::<CidRange>() * ranges) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> CMap {
        CMap::parse(s.as_bytes(), &Limits::default(), &AtomicBool::new(false)).unwrap()
    }

    fn text(m: &CMap, code: u32) -> String {
        let mut out = String::new();
        m.lookup(code, &mut out);
        out
    }

    #[test]
    fn bfchar_bfrange_and_codespace() {
        let m = parse(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
             2 begincodespacerange <00> <7F> <8000> <FFFF> endcodespacerange \
             2 beginbfrange <0100> <01FF> <0041> <0010> <0012> [<0078> <00660069> <007A>] \
             endbfrange 3 beginbfchar <0105> <2014> <05> <D83DDE00> <06> /space endbfchar \
             endcmap end end",
        );
        assert_eq!(text(&m, 0x100), "A");
        assert_eq!(text(&m, 0x102), "C");
        // A bfchar inside a range wins, and the range goes on past it.
        assert_eq!(text(&m, 0x105), "\u{2014}");
        assert_eq!(text(&m, 0x106), "G");
        assert_eq!(text(&m, 0x10), "x");
        assert_eq!(text(&m, 0x11), "fi");
        assert_eq!(text(&m, 0x12), "z");
        assert_eq!(text(&m, 0x13), "");
        assert_eq!(text(&m, 5), "\u{1f600}");
        assert_eq!(text(&m, 6), "");
        assert_eq!(m.code_len(b"\x41\x41"), Some(1));
        assert_eq!(m.code_len(b"\x81\x00"), Some(2));
        assert_eq!(m.code_len(b"\x81"), None);
        let m = parse("1 beginbfrange <10> <12> [/space <0042> <0043>] endbfrange");
        assert_eq!([0x10, 0x11, 0x12].map(|c| text(&m, c)), ["", "B", "C"]);
    }

    #[test]
    fn damage_cancel_and_alloc() {
        assert_eq!(text(&parse("1 beginbfchar <01> <0041> )"), 1), "A");
        assert_eq!(text(&parse("1 beginbfrange <02> <01> <0041>"), 1), "");
        let data = b"1 beginbfchar <01> <0041> endbfchar";
        let tight = Limits {
            max_alloc: 8,
            ..Limits::default()
        };
        let cancel = AtomicBool::new(false);
        let got = CMap::parse(data, &tight, &cancel);
        assert!(matches!(got, Err(Error::Alloc { .. })));
        let got = CMap::parse(data, &Limits::default(), &AtomicBool::new(true));
        assert!(matches!(got, Err(Error::Cancelled)));
    }

    fn cids(s: &str) -> Result<CidMap> {
        CidMap::parse(s.as_bytes(), &AtomicBool::new(false))
    }

    #[test]
    fn an_encoding_gives_codes_of_every_length_their_cids() {
        let m = cids(
            "%!PS-Adobe-3.0 Resource-CMap\n/CIDInit /ProcSet findresource begin 12 dict begin \
             begincmap /CIDSystemInfo 3 dict dup begin /Registry (Adobe) def end def \
             /WMode 1 def 1 begincodespacerange <00> <7F> endcodespacerange \
             2 begincodespacerange <8140> <9FFC> <E0000000> <E0FFFFFF> endcodespacerange \
             2 begincidchar <41> 7 <8141> 65535 endcidchar \
             4 begincidrange <42> <44> 100 <8142> <8150> 1 <E0000000> <E0FFFFFF> 0 \
             <43> <50> 101 endcidrange 1 beginnotdefrange <00> <1F> 1 endnotdefrange \
             endcmap CMapName currentdict /CMap defineresource pop end end",
        );
        let m = m.unwrap();
        assert!(m.vertical);
        let cases: [(&[u8], Option<u16>); 14] = [
            (b"\x41", Some(7)),
            (b"\x42", Some(100)),
            // Two ranges that say the same of the codes they share.
            (b"\x44", Some(102)),
            (b"\x50", Some(114)),
            (b"\x40", None),
            (b"\x51", None),
            // Only for a code that has no glyph.
            (b"\x01", None),
            (b"\x81\x41", Some(65535)),
            (b"\x81\x42", Some(1)),
            (b"\x81\x51", None),
            (b"\xe0\x00\xff\xff", Some(65535)),
            // Past the last CID.
            (b"\xe0\x01\x00\x00", None),
            // The same number as <41>, in another length.
            (b"\x00\x41", None),
            (b"", None),
        ];
        for (code, cid) in cases {
            assert_eq!(m.cid(code), cid, "{code:x?}");
        }
        assert_eq!(m.code_len(b"\x41\x81"), Some(1));
        assert_eq!(m.code_len(b"\x81\x40"), Some(2));
        assert_eq!(m.code_len(b"\xe0\x01\x02\x03\x04"), Some(4));
        // The second byte is not in the range, and the string ends inside a code.
        assert_eq!(m.code_len(b"\x81\x20"), None);
        assert_eq!(m.code_len(b"\x81"), None);
        assert!(!cids("").unwrap().vertical);
    }

    #[test]
    fn an_encoding_that_cannot_be_read_in_full_is_an_error() {
        for bad in [
            "/Adobe-Japan1-0 usecmap",
            "1 usefont",
            "/WMode 2 def",
            "1 begincidchar <41> 1",
            "1 begincidchar <41> endcidchar",
            "1 begincidchar <41> <42> 1 endcidchar",
            "1 begincidchar <41> 1.5 endcidchar",
            "1 begincidchar <41> 65536 endcidchar",
            "1 begincidchar <41> -1 endcidchar",
            "1 begincidchar <41> /A endcidchar",
            "1 begincidchar <4142434445> 1 endcidchar",
            "1 begincidchar <> 1 endcidchar",
            "1 begincidchar <41> 1 endcidrange",
            "1 begincidrange <41> 1 endcidrange",
            "1 begincidrange <42> <41> 1 endcidrange",
            "1 begincidrange <41> <0042> 1 endcidrange",
            "1 begincidrange <41> <42> [1 2] endcidrange",
            "1 begincodespacerange <00> endcodespacerange",
            "1 begincodespacerange <00> <FFFF> endcodespacerange",
            "1 begincidchar <41> 1 endcidchar )",
            // Two CIDs for one code.
            "2 begincidchar <41> 1 <41> 2 endcidchar",
            "1 begincidrange <41> <50> 1 endcidrange 1 begincidchar <45> 9 endcidchar",
            // <41> is a code, and starts one.
            "2 begincodespacerange <00> <7F> <4000> <41FF> endcodespacerange",
        ] {
            let got = cids(bad);
            assert!(matches!(got, Err(Error::Malformed(_))), "{bad}: {got:?}");
        }
        let got = CidMap::parse(b"begincmap", &AtomicBool::new(true));
        assert!(matches!(got, Err(Error::Cancelled)));
    }
}
