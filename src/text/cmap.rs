//! The `/ToUnicode` CMap (ISO 32000-1 9.10.3): `codespacerange`, `bfchar` and `bfrange`.
//! Every other operator is skipped, and a syntax error keeps what was read before it.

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

/// A parsed `/ToUnicode` CMap.
#[derive(Debug, Default)]
pub struct CMap {
    /// Code length, lowest and highest code.
    spaces: Vec<(usize, [u8; 4], [u8; 4])>,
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
                            map.push_space(lo, hi);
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

    fn push_space(&mut self, lo: &[u8], hi: &[u8]) {
        if lo.len() != hi.len() || self.spaces.len() >= MAX_SPACES {
            return;
        }
        let (mut l, mut h) = ([0; 4], [0; 4]);
        for (to, from) in l.iter_mut().zip(lo) {
            *to = *from;
        }
        for (to, from) in h.iter_mut().zip(hi) {
            *to = *from;
        }
        self.spaces.push((lo.len(), l, h));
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
        (1..=4).find(|&n| {
            bytes.get(..n).is_some_and(|c| {
                self.spaces.iter().any(|(len, lo, hi)| {
                    *len == n
                        && c.iter()
                            .zip(lo.iter().zip(hi))
                            .all(|(b, (l, h))| (l..=h).contains(&b))
                })
            })
        })
    }

    /// What the map holds, for the caller's allocation ledger.
    pub fn bytes(&self) -> u64 {
        self.bytes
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
}
