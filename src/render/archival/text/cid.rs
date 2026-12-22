//! Composite fonts: Type 0 with a CIDFont of either kind (ISO 32000-1 9.7).
//!
//! The encoding makes the codes of a string CIDs, and the CIDFont gives each its glyph and its
//! metrics. The encoding is an identity or a CMap in the file, and the program is in the file too:
//! the predefined CMaps are not here, and what a CID means without a program is not known.

use super::*;
use crate::render::cff::{cff_font_dicts, cff_wrap_sfnt, parse_cff};
use crate::render::sfnt::cff_table;
use crate::text::cmap::CidMap;

/// The most subroutines that [`parse_cff`] takes for a font DICT.
const MAX_SUBRS: u64 = 40_000;

/// What the dictionaries of a composite font say.
pub(super) struct Composite {
    /// The CIDFont.
    dict: Dict,
    /// The CIDFont is of the TrueType kind.
    truetype: bool,
    /// `None` for an identity: two bytes to a code, which is the CID.
    cmap: Option<CidMap>,
    widths: Metrics<1>,
    default_width: f64,
    /// In the vertical writing mode, the advance of a CID and the x and y of the point that it
    /// hangs from, and y and advance for a CID without.
    vertical: Option<(Metrics<3>, [f64; 2])>,
    _held: [Held; 2],
}

/// `/W` or `/W2` in ems, by CID.
struct Metrics<const N: usize> {
    table: Vec<Option<[f64; N]>>,
    held: Held,
}

impl<const N: usize> Metrics<N> {
    fn get(&self, cid: u16) -> Option<[f64; N]> {
        self.table.get(usize::from(cid)).copied().flatten()
    }

    fn set(&mut self, first: u16, last: u16, metric: [f64; N]) {
        let (first, end) = (usize::from(first), usize::from(last) + 1);
        if self.table.len() < end {
            self.table.resize(end, None);
        }
        if let Some(slots) = self.table.get_mut(first..end) {
            slots.fill(Some(metric));
        }
    }
}

impl Composite {
    /// The CID of the first code of `s`, whether `Tw` widens that code, and what follows. `None`
    /// when `s` does not start with a code that has a CID.
    pub(super) fn next_code<'s>(&self, s: &'s [u8]) -> Option<(u16, bool, &'s [u8])> {
        let Some(map) = &self.cmap else {
            let (code, after) = s.split_first_chunk()?;
            return Some((u16::from_be_bytes(*code), false, after));
        };
        let (code, after) = s.split_at_checked(map.code_len(s)?)?;
        Some((map.cid(code)?, code == b" ", after))
    }

    /// The work of [`Self::next_code`].
    pub(super) fn code_work(&self) -> i64 {
        1 + self.cmap.as_ref().map_or(0, CidMap::code_work)
    }

    pub(super) fn is_vertical(&self) -> bool {
        self.vertical.is_some()
    }

    fn width(&self, cid: u16) -> f64 {
        self.widths.get(cid).map_or(self.default_width, |[w]| w)
    }

    /// The advance of `cid` in ems, along the writing mode.
    pub(super) fn advance(&self, cid: u16) -> f64 {
        match &self.vertical {
            None => self.width(cid),
            Some((metrics, [_, down])) => metrics.get(cid).map_or(*down, |[down, ..]| down),
        }
    }

    /// The point of the glyph of `cid` that is put at the text position, in ems.
    pub(super) fn origin(&self, cid: u16) -> [f64; 2] {
        match &self.vertical {
            None => [0.0; 2],
            Some((metrics, [y, _])) => match metrics.get(cid) {
                Some([_, x, y]) => [x, y],
                None => [self.width(cid) / 2.0, *y],
            },
        }
    }
}

/// How the CIDs of a font become glyphs.
pub(super) enum CidGlyphs {
    /// The CID is the glyph.
    Same,
    /// By the charset of a CID-keyed CFF.
    Charset(HashMap<u16, u16>),
    /// By a `/CIDToGIDMap`, two bytes for each CID.
    Table(Bytes),
}

impl CidGlyphs {
    /// The glyph of `cid`, 0 when it has none.
    pub(super) fn glyph(&self, cid: u16) -> u16 {
        match self {
            CidGlyphs::Same => cid,
            CidGlyphs::Charset(glyphs) => glyphs.get(&cid).copied().unwrap_or(0),
            CidGlyphs::Table(map) => {
                let glyph = map.as_chunks::<2>().0.get(usize::from(cid));
                glyph.map_or(0, |g| u16::from_be_bytes(*g))
            }
        }
    }
}

impl Raster<'_> {
    /// Reads the dictionaries of the Type 0 font `dict`, not the program.
    pub(super) fn composite(&mut self, dict: &Dict) -> Flow<Composite> {
        let Some((Object::Array(fonts), _held)) = self.entry(dict, b"DescendantFonts")? else {
            return refuse("font");
        };
        let [font] = fonts.as_slice() else {
            return refuse("font");
        };
        let (Object::Dict(font), held) = self.resolve(font)? else {
            return refuse("font");
        };
        let truetype = match self.d.strict_name(&font, b"Subtype")?.as_deref() {
            Some(b"CIDFontType0") => false,
            Some(b"CIDFontType2") => true,
            _ => return refuse("font-type"),
        };
        let (cmap, vertical, cmap_held) = self.cid_encoding(dict)?;
        let default_width = self.d.strict_number(&font, b"DW")?.unwrap_or(1000.0);
        let mut down = None;
        if vertical {
            let mut default = [0.88, -1.0];
            if let Some((entry, _held)) = self.entry(&font, b"DW2")? {
                let Object::Array(entry) = entry else {
                    return refuse("font-widths");
                };
                let Ok(entry) = <&[Object; 2]>::try_from(entry.as_slice()) else {
                    return refuse("font-widths");
                };
                default = self.ems(entry)?;
            }
            down = Some((self.metrics(&font, b"W2")?, default));
        }
        Ok(Composite {
            widths: self.metrics(&font, b"W")?,
            default_width: default_width / 1000.0,
            vertical: down,
            dict: font,
            truetype,
            cmap,
            _held: [held, cmap_held],
        })
    }

    /// `/Encoding`: the CMap, `None` for an identity, and whether the text runs down.
    fn cid_encoding(&mut self, dict: &Dict) -> Flow<(Option<CidMap>, bool, Held)> {
        let Some((entry, entry_held)) = self.entry(dict, b"Encoding")? else {
            return refuse("font-cmap");
        };
        let mut file = match entry {
            Object::Name(name) => match name.as_slice() {
                b"Identity-H" => return Ok((None, false, entry_held)),
                b"Identity-V" => return Ok((None, true, entry_held)),
                _ => return refuse("font-cmap"),
            },
            Object::Stream(file) => file,
            _ => return refuse("font-cmap"),
        };
        if self.entry(&file.dict, b"UseCMap")?.is_some() {
            return refuse("font-cmap");
        }
        let data = self.font_data(&mut file)?;
        self.meter.charge(8 * data.len() as i64)?;
        let bytes = CidMap::PARSE_BYTES * data.len() as u64 + 4096;
        let mut held = self.mem.charge(bytes)?;
        let map = CidMap::parse(&data, self.meter.cancel);
        let map = map.map_err(|e| Stop::of(e, "font-cmap"))?;
        held.shrink_to(map.bytes());
        let mode = self.d.strict_int(&file.dict, b"WMode")?;
        if mode.is_some_and(|mode| mode != i64::from(map.vertical)) {
            return refuse("font-cmap");
        }
        let vertical = map.vertical;
        Ok((Some(map), vertical, held))
    }

    /// `/W` or `/W2` of a CIDFont: `cid [metric ...]` and `first last metric`, where a metric is
    /// `N` numbers.
    fn metrics<const N: usize>(&mut self, dict: &Dict, key: &[u8]) -> Flow<Metrics<N>> {
        let mut out = Metrics {
            table: Vec::new(),
            held: self.mem.hold(),
        };
        let Some((entry, _held)) = self.entry(dict, key)? else {
            return Ok(out);
        };
        let Object::Array(entry) = entry else {
            return refuse("font-widths");
        };
        let slot = size_of::<Option<[f64; N]>>() as u64;
        out.held.grow_by(slot << 16)?;
        self.meter.charge((1 << 16) + entry.len() as i64)?;
        out.table.try_reserve_exact(1 << 16)?;
        let mut rest = entry.as_slice();
        while let [first, second, after @ ..] = rest {
            let (Object::Integer(first), _) = self.resolve(first)? else {
                return refuse("font-widths");
            };
            let Ok(first) = u16::try_from(first) else {
                return refuse("font-widths");
            };
            let (second, _second_held) = self.resolve(second)?;
            rest = match second {
                Object::Array(list) => {
                    let (list, []) = list.as_chunks::<N>() else {
                        return refuse("font-widths");
                    };
                    self.meter.charge(list.len() as i64)?;
                    for (cid, metric) in (first..=u16::MAX).zip(list) {
                        let metric = self.ems(metric)?;
                        out.set(cid, cid, metric);
                    }
                    after
                }
                Object::Integer(last) => {
                    let last = u16::try_from(last.min(0xffff));
                    let last = last.ok().filter(|last| first <= *last);
                    let metric = after.split_first_chunk();
                    let (Some(last), Some((metric, after))) = (last, metric) else {
                        return refuse("font-widths");
                    };
                    self.meter.charge(i64::from(last - first) + 1)?;
                    let metric = self.ems(metric)?;
                    out.set(first, last, metric);
                    after
                }
                _ => return refuse("font-widths"),
            };
        }
        if !rest.is_empty() {
            return refuse("font-widths");
        }
        out.table.shrink_to_fit();
        out.held.shrink_to(slot * out.table.len() as u64);
        Ok(out)
    }

    /// `numbers`, which are in thousandths, in ems.
    fn ems<const N: usize>(&mut self, numbers: &[Object; N]) -> Flow<[f64; N]> {
        let mut out = [0.0; N];
        for (out, number) in out.iter_mut().zip(numbers) {
            *out = self.number(number)? / 1000.0;
        }
        Ok(out)
    }

    /// The program of a composite font.
    pub(super) fn load_cid(&mut self, font: &Composite) -> Flow<Program> {
        let (descriptor, _held) = self.descriptor(&font.dict)?;
        let Some((key, mut file, _file_held)) = self.font_file(&descriptor)? else {
            return refuse("font-substitute");
        };
        let subtype = self.d.strict_name(&file.dict, b"Subtype")?;
        match (key, subtype.as_deref()) {
            (b"FontFile3", Some(b"CIDFontType0C")) if !font.truetype => {
                let data = self.font_data(&mut file)?;
                self.cid_cff(&data, None)
            }
            (b"FontFile3", Some(b"OpenType")) if !font.truetype => {
                let data = self.font_data(&mut file)?;
                // The table directory.
                self.meter.charge(data.len() as i64)?;
                let _directory = self.mem.charge(8 * data.len() as u64)?;
                let Some((cff, upem)) = cff_table(&data) else {
                    return refuse("font-program");
                };
                self.cid_cff(cff, upem)
            }
            (b"FontFile2", _) | (b"FontFile3", Some(b"OpenType")) if font.truetype => {
                let data = self.font_data(&mut file)?;
                self.cid_truetype(font, &data)
            }
            _ => refuse("font-program"),
        }
    }

    /// The CFF program `data`; `head` is the units per em of the OpenType program around it.
    fn cid_cff(&mut self, data: &[u8], head: Option<u16>) -> Flow<Program> {
        let mut held = self.charge_cff(data)?;
        let Some((dicts, upem)) = cff_font_dicts(data) else {
            return refuse("font-program");
        };
        // Two scales that differ leave the size of the glyphs open.
        if i32::from(upem) > MAX_UPEM || head.is_some_and(|head| head != upem) {
            return refuse("font-program");
        }
        // Each font DICT can have the same subroutines.
        let len = data.len() as u64;
        let subrs = dicts as u64 * len.min(MAX_SUBRS);
        held.grow_by(20 * subrs)?;
        self.meter.charge(dicts as i64 * data.len() as i64)?;
        let Some(cff) = parse_cff(data) else {
            return refuse("font-program");
        };
        let glyphs = cff.charstrings.len();
        let mut work = Vec::new();
        work.try_reserve_exact(glyphs)?;
        for glyph in 0..glyphs {
            let spent = cff.glyph_work(glyph);
            self.meter.charge(spent)?;
            work.push(spent);
        }
        let Some(otf) = cff_wrap_sfnt(data, glyphs, upem, &cff.code2gid) else {
            return refuse("font-program");
        };
        let program = sfnt::Font::parse(&otf, &self.lim);
        let program = program.map_err(|e| Stop::of(e.into(), "font-program"))?;
        held.shrink_to(2 * len + 32 * len.min(1 << 16) + 4 * subrs + FONT_BYTES);
        // In a program that is not keyed by CID, the CID is the glyph (9.7.4.2).
        let cids = cff.cid2gid.map_or(CidGlyphs::Same, CidGlyphs::Charset);
        let outlines = Outlines::Cff(program, work);
        Ok(cid_program(outlines, upem.into(), cids, held))
    }

    /// The TrueType program `data`.
    fn cid_truetype(&mut self, font: &Composite, data: &[u8]) -> Flow<Program> {
        let (program, held) = self.sfnt(data)?;
        let cids = match self.entry(&font.dict, b"CIDToGIDMap")? {
            None => CidGlyphs::Same,
            Some((Object::Name(name), _)) if name == b"Identity" => CidGlyphs::Same,
            Some((Object::Stream(mut map), _)) => CidGlyphs::Table(self.font_data(&mut map)?),
            Some(_) => return refuse("cid-to-gid-map"),
        };
        let upem = program.units_per_em().into();
        Ok(cid_program(Outlines::TrueType(program), upem, cids, held))
    }
}

fn cid_program(outlines: Outlines, upem: f64, cids: CidGlyphs, held: Held) -> Program {
    Program {
        outlines,
        upem,
        ids: [0; 256],
        blank: [false; 256],
        cids: Some(cids),
        advance: None,
        _held: held,
    }
}
