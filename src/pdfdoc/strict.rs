//! Strict reads, for a caller that must refuse a page rather than draw part of it.
//!
//! The other `Doc` getters turn a failed dereference or a wrong type into null, 0, false, empty or
//! `None`. The ones here separate an absent key (`Ok(None)`; a direct `null` is absent, ISO
//! 32000-1 7.3.9) from a present one that does not resolve or has the wrong type, which is
//! [`Error::Malformed`]. Limit, allocation and cancel errors keep their own variants. Nothing
//! here changes what the other getters answer.

use super::doc::{INFLATE_WINDOW_BYTES, pdf_err};
use super::{Doc, Rect};
use crate::content;
use crate::error::{Error, Result};
use crate::limits::{Limits, check_cancel};
use pdf::filter::{ASCII_HEX, ASCII85, CCITT_FAX, DCT, FLATE, JBIG2, JPX, LZW, RUN_LENGTH};
use pdf::object::{Array, Dict, Object, PdfFilter, StreamDict};
use pdf::{Bytes, Held};
use std::fmt::Display;
use std::io::Read;
use std::sync::atomic::AtomicBool;

/// The filters whose output is bytes, and the ones whose output is an image.
const BYTE_FILTERS: [&[u8]; 5] = [FLATE, LZW, ASCII85, ASCII_HEX, RUN_LENGTH];
const IMAGE_CODECS: [&[u8]; 4] = [DCT, CCITT_FAX, JBIG2, JPX];

/// The least cap on the output of a filter before the last one, in [`Doc::strict_image_data`].
const MIN_LAYER_BYTES: i64 = 1 << 20;

/// How far up the fields above a widget are followed.
const MAX_FIELD_DEPTH: usize = 32;

/// The decode parameters that are read: of a filter whose output is bytes, and of an image codec.
const BYTE_PARMS: [&[u8]; 5] = [
    b"Predictor",
    b"Colors",
    b"BitsPerComponent",
    b"Columns",
    b"EarlyChange",
];
const CODEC_PARMS: [&[u8]; 7] = [
    b"K",
    b"Columns",
    b"Rows",
    b"BlackIs1",
    b"EncodedByteAlign",
    b"ColorTransform",
    b"JBIG2Globals",
];

/// The part of the decode parameters `o` of the filter `name` that is read, or `o` itself when it
/// is null or a reference. Values that could be large are refused and not copied.
fn pick_parms(o: &Object, name: &[u8]) -> Result<Object> {
    let d = match o {
        Object::Dict(d) => d,
        Object::Null | Object::Ref(_) => return Ok(o.clone()),
        _ => return Err(wrong_type(b"DecodeParms")),
    };
    let keys: &[&[u8]] = if IMAGE_CODECS.contains(&name) {
        &CODEC_PARMS
    } else {
        &BYTE_PARMS
    };
    let mut out = Dict::default();
    for &key in keys {
        let Some(v) = d.find(key) else { continue };
        let small = matches!(
            v,
            Object::Integer(_) | Object::Bool(_) | Object::Null | Object::Ref(_)
        );
        if !small {
            return Err(wrong_type(key));
        }
        out.set(key, v.clone());
    }
    Ok(Object::Dict(out))
}

/// One page, read strictly.
#[derive(Debug, Clone)]
pub struct StrictPage {
    /// US Letter when no page tree node declares one, as for [`Doc::page`].
    pub media_box: Rect,
    /// The `/CropBox` intersected with `media_box`; `media_box` when absent or disjoint.
    pub crop_box: Rect,
    /// `/Rotate` modulo 360; not necessarily a multiple of 90.
    pub rotate: i64,
    /// `/UserUnit`; 1 when absent.
    pub user_unit: f64,
    /// Every `/Contents` element decoded, with a newline between elements (ISO 32000-1 7.8.2).
    pub content: Vec<u8>,
    /// Resource scope handle for [`Doc::strict_resource`].
    pub scope: i64,
    /// The page's transparency group is a knockout group.
    pub knockout: bool,
}

/// The attributes of a transparency group (ISO 32000-1 table 147).
#[derive(Debug, Clone, Copy)]
pub(crate) struct StrictGroup {
    /// `/I`.
    pub(crate) isolated: bool,
    /// `/K`.
    pub(crate) knockout: bool,
}

/// One annotation, read strictly.
#[derive(Debug, Clone)]
pub struct StrictAnnot {
    /// The annotation dictionary.
    pub dict: Dict,
    /// `/F`; 0 when absent.
    pub flags: i64,
    /// `/Rect`, normalised.
    pub rect: Option<Rect>,
    /// The `/AP /N` stream, selected by `/AS` when `/N` holds states. `None` when there is no
    /// `/AP /N`, when the states have no entry for `/AS`, and for a `Hidden` or `NoView`
    /// annotation, whose appearance is not read.
    pub appearance: Option<StreamDict>,
    /// The id of that stream for the cache of decoded forms; 0 without one.
    pub(crate) appearance_id: i64,
}

fn refuse(what: impl Display) -> Error {
    Error::Malformed(format!("byblos/pdfdoc: strict: {what}"))
}

fn wrong_type(key: &[u8]) -> Error {
    refuse(format_args!(
        "/{}: wrong type",
        String::from_utf8_lossy(key)
    ))
}

/// A failed dereference: a limit stays one, anything else refuses.
fn deref_failed(lim: &Limits, e: pdf::Error) -> Error {
    // The cumulative decode budget of the document, which `pdf_err` names like the cap on one
    // stream. What is left of it depends on the calls before.
    if e.is_limit_exceeded() && e.is_decode_limit_exceeded() {
        let max = lim.total_decode_bytes();
        return Error::Limit {
            name: "total-decode-bytes",
            got: max.saturating_add(1),
            max,
        };
    }
    match pdf_err(lim, "strict", "byblos/pdfdoc: strict: dereference", e) {
        Error::Pdf(p) => refuse(p),
        other => other,
    }
}

impl Doc {
    /// The object `o` is or refers to. A reference to an undefined, free or null object is an
    /// error; a direct `null` is returned as it is.
    ///
    /// # Errors
    /// [`Error::Malformed`] when it does not resolve; a limit, allocation or cancel error.
    pub fn strict_resolve(&mut self, o: &Object) -> Result<Object> {
        self.strict_borrow(o).cloned()
    }

    /// [`Doc::strict_resolve`] without the copy.
    fn strict_borrow<'a>(&'a mut self, o: &'a Object) -> Result<&'a Object> {
        match self.ctx.xref.dereference(o) {
            Ok(Object::Null) if !o.is_null() => Err(refuse("unresolved reference")),
            Ok(v) => Ok(v),
            Err(e) => Err(deref_failed(&self.lim, e)),
        }
    }

    /// `dict[key]`, resolved.
    ///
    /// # Errors
    /// As [`Doc::strict_resolve`].
    pub fn strict_entry(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<Object>> {
        match dict.find(key) {
            None | Some(Object::Null) => Ok(None),
            Some(o) => self.strict_resolve(o).map(Some),
        }
    }

    fn strict_typed<T>(
        &mut self,
        dict: &Dict,
        key: &[u8],
        get: impl FnOnce(Object) -> Option<T>,
    ) -> Result<Option<T>> {
        match self.strict_entry(dict, key)? {
            None => Ok(None),
            Some(o) => get(o).map(Some).ok_or_else(|| wrong_type(key)),
        }
    }

    /// An integer or real entry.
    ///
    /// # Errors
    /// As [`Doc::strict_resolve`], and [`Error::Malformed`] for another type.
    pub fn strict_number(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<f64>> {
        self.strict_typed(dict, key, |o| match o {
            Object::Integer(i) => Some(i as f64),
            Object::Float(f) if f.is_finite() => Some(f),
            _ => None,
        })
    }

    /// An integer entry.
    ///
    /// # Errors
    /// As [`Doc::strict_number`].
    pub fn strict_int(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<i64>> {
        self.strict_typed(dict, key, |o| match o {
            Object::Integer(i) => Some(i),
            _ => None,
        })
    }

    /// A boolean entry.
    ///
    /// # Errors
    /// As [`Doc::strict_number`].
    pub fn strict_bool(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<bool>> {
        self.strict_typed(dict, key, |o| match o {
            Object::Bool(b) => Some(b),
            _ => None,
        })
    }

    /// A name entry.
    ///
    /// # Errors
    /// As [`Doc::strict_number`].
    pub fn strict_name(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.strict_typed(dict, key, |o| match o {
            Object::Name(n) => Some(n),
            _ => None,
        })
    }

    /// A dictionary entry (a stream does not count).
    ///
    /// # Errors
    /// As [`Doc::strict_number`].
    pub fn strict_dict(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<Dict>> {
        self.strict_typed(dict, key, |o| match o {
            Object::Dict(d) => Some(d),
            _ => None,
        })
    }

    /// An array entry. Its elements are not resolved.
    ///
    /// # Errors
    /// As [`Doc::strict_number`].
    pub fn strict_array(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<Array>> {
        self.strict_typed(dict, key, |o| match o {
            Object::Array(a) => Some(a),
            _ => None,
        })
    }

    /// An array of numbers, every element resolved.
    ///
    /// # Errors
    /// As [`Doc::strict_number`], for the array and for each element; [`Error::Alloc`].
    pub fn strict_numbers(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<Vec<f64>>> {
        let Some(a) = self.strict_array(dict, key)? else {
            return Ok(None);
        };
        let mut out = Vec::new();
        out.try_reserve_exact(a.len())?;
        for o in &a {
            match self.strict_resolve(o)? {
                Object::Integer(i) => out.push(i as f64),
                Object::Float(f) if f.is_finite() => out.push(f),
                _ => return Err(wrong_type(key)),
            }
        }
        Ok(Some(out))
    }

    fn strict_rect(&mut self, dict: &Dict, key: &[u8]) -> Result<Option<Rect>> {
        match self.strict_numbers(dict, key)?.as_deref() {
            None => Ok(None),
            Some(&[a, b, c, d]) => Ok(Some(Rect {
                llx: a.min(c),
                lly: b.min(d),
                urx: a.max(c),
                ury: b.max(d),
            })),
            Some(_) => Err(wrong_type(key)),
        }
    }

    /// The raw resource `name` of `category` (`ExtGState`, `ColorSpace`, `XObject`, ...) in
    /// `scope` or a scope it inherits from; `None` when no scope declares it. Read it with
    /// [`Doc::strict_resolve`].
    ///
    /// # Errors
    /// [`Error::Malformed`] for a category that does not resolve to a dictionary; a limit,
    /// allocation or cancel error.
    pub fn strict_resource(
        &mut self,
        scope: i64,
        category: &[u8],
        name: &[u8],
    ) -> Result<Option<Object>> {
        self.strict_resource_charged(scope, category, name, |_| Ok(()))
    }

    /// [`Doc::strict_resource`], with `charge` called for each dictionary before it is searched:
    /// a name that is not in one costs a decode of every key.
    pub(crate) fn strict_resource_charged(
        &mut self,
        scope: i64,
        category: &[u8],
        name: &[u8],
        mut charge: impl FnMut(&Dict) -> Result<()>,
    ) -> Result<Option<Object>> {
        let mut i = scope;
        while let Some(s) = usize::try_from(i).ok().and_then(|i| self.scopes.get(i)) {
            if let Some(res) = &s.res {
                charge(res)?;
                if let Some(c) = res.find(category)
                    && !c.is_null()
                {
                    match self.ctx.xref.dereference(c) {
                        Ok(Object::Dict(d)) => {
                            charge(d)?;
                            if let Some(o) = d.find(name)
                                && !o.is_null()
                            {
                                return Ok(Some(o.clone()));
                            }
                        }
                        Ok(_) => return Err(wrong_type(category)),
                        Err(e) => return Err(deref_failed(&self.lim, e)),
                    }
                }
            }
            i = s.parent;
        }
        Ok(None)
    }

    /// `MediaBox`, `CropBox`, `Rotate` and `Resources` of page `n`, each from the nearest node
    /// that has it on the `/Kids` path that leads to the page, gathered into one dictionary.
    /// `/Parent` is not read. Call `strict_page_dict` first.
    fn strict_inherited(&mut self, n: usize) -> Result<Dict> {
        const KEYS: [&[u8]; 4] = [b"MediaBox", b"CropBox", b"Rotate", b"Resources"];
        let Some(path) = self.page_path(n) else {
            return Err(refuse("irregular page tree"));
        };
        let mut out = Dict::default();
        for r in path {
            // Borrowed: a /Pages node can hold a /Kids array as long as the document.
            match self.ctx.xref.dereference_dict_ref(r) {
                Ok(Some(d)) => {
                    for key in KEYS {
                        if out.find(key).is_none()
                            && let Some(o) = d.find(key)
                            && !o.is_null()
                        {
                            out.set(key, o.clone());
                        }
                    }
                }
                Ok(None) => return Err(refuse("unresolved page tree node")),
                Err(e) => return Err(deref_failed(&self.lim, e)),
            }
        }
        Ok(out)
    }

    /// Page `n` (1-based) read strictly. It starts a new page: scopes and stream totals of the
    /// page before are dropped.
    ///
    /// # Errors
    /// [`Error::Malformed`] for a page out of range or in an irregular page tree (untyped nodes,
    /// a wrong `/Count`, a cycle, too deep), an attribute that does not resolve or has
    /// the wrong type, and a `/Contents` element that is not a decodable stream; a limit,
    /// allocation or cancel error.
    pub fn strict_page(&mut self, n: usize, cancel: &AtomicBool) -> Result<StrictPage> {
        let pd = self.strict_page_dict(n)?;
        self.scopes.clear();
        self.page_bytes = 0;
        self.page_forms.clear();
        self.page_held.clear();

        let inh = self.strict_inherited(n)?;
        let media_box = self.strict_rect(&inh, b"MediaBox")?.unwrap_or(Rect {
            llx: 0.0,
            lly: 0.0,
            urx: 612.0,
            ury: 792.0,
        });
        let mut crop_box = media_box;
        if let Some(c) = self.strict_rect(&inh, b"CropBox")? {
            let r = Rect {
                llx: c.llx.max(media_box.llx),
                lly: c.lly.max(media_box.lly),
                urx: c.urx.min(media_box.urx),
                ury: c.ury.min(media_box.ury),
            };
            if r.llx < r.urx && r.lly < r.ury {
                crop_box = r;
            }
        }
        let rotate = match self.strict_number(&inh, b"Rotate")? {
            None => 0,
            Some(v) if v.fract() == 0.0 => (v as i64).rem_euclid(360),
            Some(_) => return Err(wrong_type(b"Rotate")),
        };
        let user_unit = self.strict_number(&pd, b"UserUnit")?.unwrap_or(1.0);
        if user_unit <= 0.0 {
            return Err(wrong_type(b"UserUnit"));
        }
        let res = self.strict_dict(&inh, b"Resources")?;
        let scope = self.add_scope(res, -1);
        let group = self.strict_group(&pd, |_| Ok(()))?;
        let knockout = group.is_some_and(|g| g.knockout);

        let elements = match self.strict_entry(&pd, b"Contents")? {
            None => Array::new(),
            Some(Object::Array(a)) => a,
            Some(o) => vec![o],
        };
        let mem = self.ctx.xref.mem().clone();
        let mut held = mem.charge(0)?;
        let mut content = Vec::new();
        for (i, e) in elements.iter().enumerate() {
            check_cancel(cancel)?;
            let Object::Stream(mut sd) = self.strict_resolve(e)? else {
                return Err(wrong_type(b"Contents"));
            };
            self.strict_decode(&mut sd, cancel)?;
            let c = sd.content.as_deref().unwrap_or(&[]);
            let sep: &[u8] = if i == 0 { b"" } else { b"\n" };
            held.grow_by((sep.len() + c.len()) as u64)?;
            content.try_reserve(sep.len() + c.len())?;
            content.extend_from_slice(sep);
            content.extend_from_slice(c);
        }

        Ok(StrictPage {
            media_box,
            crop_box,
            rotate,
            user_unit,
            content,
            scope,
            knockout,
        })
    }

    fn strict_page_dict(&mut self, n: usize) -> Result<Dict> {
        let pc = self.ctx.xref.page_count;
        let ni = i64::try_from(n).unwrap_or(i64::MAX);
        if ni < 1 || ni > pc {
            return Err(Error::Malformed(format!("page {n} out of range 1..{pc}")));
        }
        match self.page_dict(ni) {
            Ok((pd, _)) => Ok(pd),
            Err(e) => Err(deref_failed(&self.lim, e)),
        }
    }

    /// The decoded bytes of a form or appearance stream, charged to the ledger until the next
    /// page and counted toward the page's stream cap on every call.
    ///
    /// # Errors
    /// [`Error::Malformed`] for a stream that does not decode completely; a limit, allocation or
    /// cancel error.
    pub fn strict_stream_content(
        &mut self,
        sd: &StreamDict,
        cancel: &AtomicBool,
    ) -> Result<content::Stream> {
        let mut sd = sd.clone();
        self.strict_decode(&mut sd, cancel)?;
        self.stream_of(sd.content.as_deref().unwrap_or(&[]))
    }

    /// Decodes a content-bearing stream, refusing what the lenient decode lets through: an image
    /// codec (handed back undecoded), data in an external file, decode parameters that pdf-rs
    /// drops, and a cut-off layer (decoded as far as it goes).
    fn strict_decode(&mut self, sd: &mut StreamDict, cancel: &AtomicBool) -> Result<()> {
        if sd
            .filter_pipeline
            .iter()
            .any(|f| !BYTE_FILTERS.contains(&f.name.as_slice()))
        {
            return Err(refuse("unsupported content stream filter"));
        }
        self.strict_load(sd, cancel)?;
        self.strict_layers(sd, None, &mut |_| Ok(()), cancel)
    }

    /// The data of an image, of at most `cap` bytes, and its codec if it has one: then the data is
    /// what the codec reads, and the parameters of the filter are its whole resolved dictionary.
    /// `charge` is called with the bytes that each filter reads before it does. Nothing is counted
    /// toward the page's stream cap.
    ///
    /// # Errors
    /// [`Error::Limit`] `image-bytes` over `cap`; otherwise as [`Doc::strict_stream_content`].
    pub(crate) fn strict_image_data(
        &mut self,
        sd: &mut StreamDict,
        cap: i64,
        charge: &mut dyn FnMut(usize) -> Result<()>,
        cancel: &AtomicBool,
    ) -> Result<(Bytes, Option<PdfFilter>)> {
        self.strict_load(sd, cancel)?;
        let codec = sd
            .filter_pipeline
            .pop_if(|f| IMAGE_CODECS.contains(&f.name.as_slice()));
        if sd
            .filter_pipeline
            .iter()
            .any(|f| !BYTE_FILTERS.contains(&f.name.as_slice()))
        {
            return Err(refuse("unsupported image filter"));
        }
        // Encoded data has no size to hold it to.
        let cap = if codec.is_some() {
            cap.saturating_mul(2).max(MIN_LAYER_BYTES)
        } else {
            cap
        };
        if sd.filter_pipeline.is_empty() {
            sd.content = sd.raw.clone();
        } else {
            self.strict_layers(sd, Some(cap), charge, cancel)?;
        }
        let data = sd.content.take();
        let data = data.unwrap_or_else(|| Bytes::new(Vec::new(), 0, None));
        charge(data.len())?;
        Ok((data, codec))
    }

    /// Loads the encoded bytes of `sd` and resolves its decode parameters.
    fn strict_load(&mut self, sd: &mut StreamDict, cancel: &AtomicBool) -> Result<()> {
        if sd.dict.find(b"F").is_some() {
            return Err(refuse("stream data in an external file"));
        }
        // A lazy open leaves the bytes of a stream marked /Subtype /Image in the input.
        if self.lazy
            && sd.raw.is_none()
            && sd.stream_length.is_some_and(|n| n > 0)
            && let Err(e) = pdf::api::load_stream_raw(&self.ctx, sd, cancel)
        {
            return Err(deref_failed(&self.lim, e));
        }
        self.strict_decode_parms(sd)?;
        if sd.raw.is_some() {
            sd.content = None;
        }
        Ok(())
    }

    /// Runs the filters of `sd`. `cap` and `charge` are those of [`Doc::strict_image_data`];
    /// without a cap those of a content stream apply.
    fn strict_layers(
        &mut self,
        sd: &mut StreamDict,
        cap: Option<i64>,
        charge: &mut dyn FnMut(usize) -> Result<()>,
        cancel: &AtomicBool,
    ) -> Result<()> {
        // One filter at a time, so that each layer's input is at hand to check.
        let pipeline = std::mem::take(&mut sd.filter_pipeline);
        if pipeline.is_empty() {
            return self.strict_layer(sd, true, None, cancel);
        }
        let layers = pipeline.len();
        let mut data = sd.raw.clone();
        for (i, f) in pipeline.into_iter().enumerate() {
            check_cancel(cancel)?;
            charge(data.as_ref().map_or(0, |d| d.len()))?;
            let name = f.name.clone();
            let early_change = f
                .decode_parms
                .as_ref()
                .and_then(|d| d.find(b"EarlyChange"))
                .is_none_or(|v| matches!(v, Object::Integer(1)));
            sd.filter_pipeline = vec![f];
            sd.raw = data.clone();
            sd.content = None;
            let last = i + 1 == layers;
            let cap = cap.map(|c| {
                if last {
                    c
                } else {
                    c.saturating_mul(2).max(MIN_LAYER_BYTES)
                }
            });
            self.strict_layer(sd, last, cap, cancel)?;
            let input = data.as_deref().unwrap_or(&[]);
            self.strict_complete(&name, early_change, input, cancel)?;
            data = sd.content.clone();
        }
        Ok(())
    }

    /// Replaces each layer's decode parameters with resolved ones. pdf-rs drops a value that is
    /// a reference, and a `/DecodeParms` that is not a direct array beside an array `/Filter`.
    /// Only the keys that are read are copied: an image is decoded each time it is drawn. Those of
    /// an image codec are not resolved.
    fn strict_decode_parms(&mut self, sd: &mut StreamDict) -> Result<()> {
        let layers = sd.filter_pipeline.len();
        if layers == 0 {
            return Ok(());
        }
        let Some(o) = sd.dict.find(b"DecodeParms").filter(|o| !o.is_null()) else {
            return Ok(());
        };
        let mut entries = Vec::new();
        match self.strict_borrow(o)? {
            Object::Array(a) if a.len() == layers => {
                for (e, f) in a.iter().zip(&sd.filter_pipeline) {
                    entries.push(pick_parms(e, &f.name)?);
                }
            }
            e @ Object::Dict(_) if layers == 1 => {
                for f in &sd.filter_pipeline {
                    entries.push(pick_parms(e, &f.name)?);
                }
            }
            _ => return Err(wrong_type(b"DecodeParms")),
        }
        for (f, e) in sd.filter_pipeline.iter_mut().zip(&entries) {
            // An element that is a reference is still to be followed.
            let d = match self.strict_borrow(e)? {
                Object::Null => None,
                o @ Object::Dict(_) => match pick_parms(o, &f.name)? {
                    Object::Dict(d) => Some(d),
                    _ => None,
                },
                _ => return Err(wrong_type(b"DecodeParms")),
            };
            f.decode_parms = match d {
                Some(d) if !IMAGE_CODECS.contains(&f.name.as_slice()) => {
                    let mut out = Dict::default();
                    for key in BYTE_PARMS {
                        if let Some(v) = self.strict_int(&d, key)? {
                            out.set(key, Object::Integer(v));
                        }
                    }
                    Some(out)
                }
                d => d,
            };
        }
        Ok(())
    }

    /// Runs the one filter of `sd`, under `cap` or, without one, under the caps of a content
    /// stream. `page` counts the bytes toward the page's total.
    fn strict_layer(
        &mut self,
        sd: &mut StreamDict,
        page: bool,
        cap: Option<i64>,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let done = match cap {
            None => self.decode(sd, page, cancel),
            Some(max) => {
                let mem = self.ctx.xref.mem().clone();
                match sd.decode_with_limit(max, &mem, cancel) {
                    Err(e) if e.is_decode_limit_exceeded() => Err(Error::Limit {
                        name: "image-bytes",
                        got: max.saturating_add(1),
                        max,
                    }),
                    other => other.map_err(Error::from),
                }
            }
        };
        match done {
            Err(Error::Pdf(p)) => Err(refuse(p)),
            other => other,
        }
    }

    /// Refuses a layer whose input stops short of its end, which pdf-rs decodes without error.
    /// ASCII85 is not checked: pdf-rs requires its end marker.
    fn strict_complete(
        &self,
        name: &[u8],
        early_change: bool,
        input: &[u8],
        cancel: &AtomicBool,
    ) -> Result<()> {
        let complete = match name {
            ASCII_HEX => input.contains(&b'>'),
            RUN_LENGTH => run_length_ends(input),
            LZW => lzw_ends(input, early_change),
            FLATE => {
                // Past the 2-byte zlib header. The checksum was the decode's to check.
                let _window = self.ctx.xref.mem().charge(INFLATE_WINDOW_BYTES)?;
                let limits = deflate::Limits {
                    max_output: usize::MAX,
                    max_alloc: INFLATE_WINDOW_BYTES as usize,
                };
                let mut rest: &[u8] = input.get(2..).unwrap_or(&[]);
                let mut rd = deflate::Reader::new(&mut rest, &limits, cancel);
                let mut chunk = [0u8; 32 << 10];
                loop {
                    match rd.read(&mut chunk) {
                        Ok(0) => break true,
                        Ok(_) => {}
                        Err(_) => {
                            check_cancel(cancel)?;
                            break false;
                        }
                    }
                }
            }
            _ => true,
        };
        if !complete {
            return Err(refuse("stream data is cut off or damaged"));
        }
        Ok(())
    }

    /// The annotations of page `n` (1-based), with their normal appearances. Call
    /// [`Doc::strict_page`] for the page first: the copies are charged until the next page.
    ///
    /// # Errors
    /// [`Error::Malformed`] for a page out of range, and for an `/Annots`, an entry of it or an
    /// appearance that does not resolve or has the wrong type; a limit, allocation or cancel
    /// error.
    pub fn strict_annots(&mut self, n: usize, cancel: &AtomicBool) -> Result<Vec<StrictAnnot>> {
        let pd = self.strict_page_dict(n)?;
        let Some(arr) = self.strict_array(&pd, b"Annots")? else {
            return Ok(Vec::new());
        };
        // An entry of a few bytes in the file costs a whole `StrictAnnot` here.
        let size = size_of::<StrictAnnot>() as u64;
        let mut held = self
            .ctx
            .xref
            .mem()
            .charge((arr.len() as u64).saturating_mul(size))?;
        let mut out = Vec::new();
        out.try_reserve_exact(arr.len())?;
        for o in &arr {
            check_cancel(cancel)?;
            let o = self.strict_resolve(o)?;
            // Many entries can name one large object, and every copy is kept.
            held.grow_by(o.copy_bytes())?;
            let Object::Dict(dict) = o else {
                return Err(wrong_type(b"Annots"));
            };
            let flags = self.strict_int(&dict, b"F")?.unwrap_or(0);
            let rect = self.strict_rect(&dict, b"Rect")?;
            // Hidden (bit 2) and NoView (bit 6), ISO 32000-1 table 165.
            let selected = if flags & (2 | 32) != 0 {
                None
            } else {
                self.strict_appearance(&dict, &mut held)?
            };
            let (appearance_id, appearance) = match selected {
                Some((id, sd)) => (id, Some(sd)),
                None => (0, None),
            };
            out.push(StrictAnnot {
                dict,
                flags,
                rect,
                appearance,
                appearance_id,
            });
        }
        self.page_held.push(held);
        Ok(out)
    }

    /// Only the selected stream is copied: many annotations can name one large `/N`.
    fn strict_appearance(
        &mut self,
        annot: &Dict,
        held: &mut Held,
    ) -> Result<Option<(i64, StreamDict)>> {
        let Some(ap) = annot.find(b"AP").filter(|o| !o.is_null()) else {
            return Ok(None);
        };
        let state = self.strict_name(annot, b"AS")?;
        let state = state.as_deref();
        let mut n = {
            let Object::Dict(ap) = self.strict_borrow(ap)? else {
                return Err(wrong_type(b"AP"));
            };
            match ap.find(b"N") {
                None | Some(Object::Null) => return Ok(None),
                Some(Object::Ref(r)) => Object::Ref(*r),
                Some(Object::Dict(states)) => match appearance_state(states, state)? {
                    Some(o) => o,
                    None => return Ok(None),
                },
                Some(_) => return Err(wrong_type(b"N")),
            }
        };
        let selected = match self.strict_borrow(&n)? {
            Object::Dict(states) => match appearance_state(states, state)? {
                Some(o) => Some(o),
                None => return Ok(None),
            },
            _ => None,
        };
        if let Some(o) = selected {
            n = o;
        }
        match self.strict_borrow(&n)? {
            o @ Object::Stream(sd) => {
                held.grow_by(o.copy_bytes())?;
                let sd = sd.as_ref().clone();
                Ok(Some((self.identify(&n), sd)))
            }
            _ => Err(wrong_type(b"N")),
        }
    }

    /// Whether the document asks for the appearances of its form fields to be made anew
    /// (`/NeedAppearances`, ISO 32000-1 table 218).
    ///
    /// # Errors
    /// [`Error::Malformed`] when the catalog, its `/AcroForm` or the entry does not resolve or has
    /// the wrong type; a limit, allocation or cancel error.
    pub(crate) fn strict_need_appearances(&mut self) -> Result<bool> {
        match self.strict_catalog(b"AcroForm")? {
            None => Ok(false),
            Some((form, _held)) => self.strict_flag(&form, b"NeedAppearances", &mut |_| Ok(())),
        }
    }

    /// The entry `key` of the catalog as it is there, and the charge for the copy; `None` when
    /// absent.
    ///
    /// # Errors
    /// As [`Doc::strict_need_appearances`].
    pub(crate) fn strict_catalog(&mut self, key: &[u8]) -> Result<Option<(Object, Held)>> {
        let mem = self.ctx.xref.mem().clone();
        let catalog = match self.ctx.xref.catalog() {
            Ok(c) => c,
            Err(e) => return Err(deref_failed(&self.lim, e)),
        };
        let Some(o) = catalog.find(key).filter(|o| !o.is_null()) else {
            return Ok(None);
        };
        let held = mem.charge(o.copy_bytes())?;
        Ok(Some((o.clone(), held)))
    }

    /// The transparency group of the page or form `dict`; `None` when it has none.
    ///
    /// # Errors
    /// As [`Doc::strict_need_appearances`].
    pub(crate) fn strict_group(
        &mut self,
        dict: &Dict,
        mut charge: impl FnMut(&Dict) -> Result<()>,
    ) -> Result<Option<StrictGroup>> {
        let group = match dict.find(b"Group") {
            None | Some(Object::Null) => return Ok(None),
            Some(group) => group,
        };
        Ok(Some(StrictGroup {
            isolated: self.strict_flag(group, b"I", &mut charge)?,
            knockout: self.strict_flag(group, b"K", &mut charge)?,
        }))
    }

    /// The boolean `key` of the dictionary that `o` is or refers to, false when absent. The
    /// dictionary is not copied: a page can use one many times.
    fn strict_flag(
        &mut self,
        o: &Object,
        key: &[u8],
        charge: &mut impl FnMut(&Dict) -> Result<()>,
    ) -> Result<bool> {
        let Object::Dict(d) = self.strict_borrow(o)? else {
            return Err(refuse("not a dictionary"));
        };
        charge(d)?;
        let flag = match d.find(key) {
            None | Some(Object::Null) => return Ok(false),
            Some(Object::Bool(b)) => return Ok(*b),
            Some(Object::Ref(r)) => Object::Ref(*r),
            Some(_) => return Err(wrong_type(key)),
        };
        match self.strict_borrow(&flag)? {
            Object::Bool(b) => Ok(*b),
            _ => Err(wrong_type(key)),
        }
    }

    /// Whether the form field of `widget` has one of `keys`, in the widget or in a field above it
    /// (ISO 32000-1 12.7.3.1). No field is copied. `charge` is as for
    /// [`Doc::strict_resource_charged`].
    ///
    /// # Errors
    /// [`Error::Malformed`] for a `/Parent` that is not a reference to a dictionary, and for more
    /// than `MAX_FIELD_DEPTH` of them; a limit, allocation or cancel error.
    pub(crate) fn strict_field_has(
        &mut self,
        widget: &Dict,
        keys: &[&[u8]],
        mut charge: impl FnMut(&Dict) -> Result<()>,
    ) -> Result<bool> {
        let mut look = |field: &Dict| -> Result<(bool, Option<Object>)> {
            charge(field)?;
            let has = |key: &&[u8]| field.find(key).is_some_and(|o| !o.is_null());
            let parent = match field.find(b"Parent") {
                None | Some(Object::Null) => None,
                Some(Object::Ref(r)) => Some(Object::Ref(*r)),
                Some(_) => return Err(wrong_type(b"Parent")),
            };
            Ok((keys.iter().any(has), parent))
        };
        let (mut found, mut parent) = look(widget)?;
        for _ in 0..MAX_FIELD_DEPTH {
            let Some(o) = parent.filter(|_| !found) else {
                return Ok(found);
            };
            let Object::Dict(field) = self.strict_borrow(&o)? else {
                return Err(wrong_type(b"Parent"));
            };
            (found, parent) = look(field)?;
        }
        Err(refuse("form fields nest too deep"))
    }
}

/// The reference a states dictionary holds for `state` (a stream is always indirect).
fn appearance_state(states: &Dict, state: Option<&[u8]>) -> Result<Option<Object>> {
    let Some(state) = state else {
        return Err(refuse("appearance states without /AS"));
    };
    match states.find(state) {
        None | Some(Object::Null) => Ok(None),
        Some(Object::Ref(r)) => Ok(Some(Object::Ref(*r))),
        Some(_) => Err(wrong_type(b"N")),
    }
}

/// Whether RunLength data reaches its 0x80 end marker.
fn run_length_ends(input: &[u8]) -> bool {
    let mut i = 0;
    while let Some(&b) = input.get(i) {
        match b {
            0x80 => return true,
            0..0x80 => i += usize::from(b) + 2,
            _ => i += 2,
        }
    }
    false
}

/// Whether LZW data holds its EOD code. Only the code widths are tracked: the decode has
/// already checked the codes. A writer that omits EOD is refused too, since that cannot be
/// told from data cut at a code boundary.
fn lzw_ends(input: &[u8], early_change: bool) -> bool {
    let (mut bits, mut have) = (0u32, 0u32);
    let (mut width, mut next) = (9u32, 257u32);
    for &byte in input {
        bits = (bits << 8) | u32::from(byte);
        have += 8;
        while have >= width {
            have -= width;
            match (bits >> have) & ((1 << width) - 1) {
                256 => (width, next) = (9, 257),
                257 => return true,
                _ => {
                    next = (next + 1).min(4096);
                    if next + u32::from(early_change) >= 1 << width && width < 12 {
                        width += 1;
                    }
                }
            }
        }
    }
    false
}
