//! [`decrypt`]: writes a document that opens with the empty password without `/Encrypt`. It
//! has no Go counterpart.

use crate::error::{Error, Result};
use crate::limits::{Limits, check_cancel};
use crate::optimize::write_env;
use crate::pdfdoc::{self, is_wrong_password};
use pdf::GoTime;
use pdf::model::{EntryObject, XRefTable};
use pdf::object::Object;
use std::borrow::Cow;
use std::sync::atomic::AtomicBool;

/// Returns `pdf` without its encryption, for a file that is encrypted and opens with the empty
/// user password. A file that is not encrypted comes back as it is, borrowed. Run it before
/// [`optimize`](crate::optimize::optimize) or
/// [`stamp_text_layer`](crate::stamp::stamp_text_layer), which otherwise encrypt their output
/// again. `now` is the clock of the writer's fallback path (`None`: the system clock).
///
/// The permission bits (`/P`) are not checked and the output has no restrictions: the caller
/// needs the right to remove them.
///
/// A signed file is not refused, but every signature in it becomes invalid, because the signed
/// byte ranges move. Signature fields, `/Contents` and the catalog's `/Perms` stay in place and
/// no longer verify; the `/Contents` of a signature dictionary without `/Type` may not even keep
/// its bytes. [`DocumentInfo::has_signature`](crate::inspect::DocumentInfo) reports the
/// `/SigFlags` bit only.
///
/// A direct `/Encrypt` dictionary in the trailer is not seen by pdf-rs, so such a file counts
/// as not encrypted.
///
/// # Errors
/// [`Error::Password`] when the file needs a password; [`Error::Pdf`] with
/// `pdf::Error::UnsupportedEncryption` for crypt filters that cannot be removed safely (an
/// `/EFF` other than `/StmF`, a `Crypt` filter that is not first, or one beside an indirect
/// `/DecodeParms` or in an indirect `/Filter` array of several filters); the errors of
/// [`pdfdoc::open`] and [`pdfdoc::Doc::write`];
/// [`Error::Cancelled`].
pub fn decrypt<'a>(
    pdf: &'a [u8],
    now: Option<GoTime>,
    limits: &Limits,
    cancel: &AtomicBool,
) -> Result<Cow<'a, [u8]>> {
    check_cancel(cancel)?;
    let mut d = pdfdoc::open(pdf, limits, cancel).map_err(|e| {
        if is_wrong_password(&e) {
            Error::Password
        } else {
            e
        }
    })?;
    if d.ctx.xref.encrypt.is_none() {
        return Ok(Cow::Borrowed(pdf));
    }
    drop_encryption(&mut d.ctx.xref, cancel)?;
    d.write(&write_env(now), cancel).map(Cow::Owned)
}

fn unsupported(what: &str) -> Error {
    Error::Pdf(pdf::Error::UnsupportedEncryption(what.to_string()))
}

/// Makes the table, whose strings and streams pdf-rs decrypted on read, one that is written in
/// the clear.
fn drop_encryption(xt: &mut XRefTable, cancel: &AtomicBool) -> Result<()> {
    // pdf-rs parses /EFF but never decrypts by it: attachments under a filter of their own
    // could be written as ciphertext with no key.
    if xt.e.as_ref().is_some_and(|e| e.v >= 4) {
        let d = xt.encrypt_dict()?;
        let (eff, stmf) = (d.find(b"EFF").cloned(), d.find(b"StmF").cloned());
        if let Some(eff) = eff {
            let stmf = match stmf {
                Some(o) => xt.dereference(&o)?.clone(),
                None => Object::Null,
            };
            match (xt.dereference(&eff)?, &stmf) {
                (Object::Null, _) => {}
                (Object::Name(a), Object::Null) if a == b"Identity" => {}
                (Object::Name(a), Object::Name(b)) if a == b => {}
                _ => return Err(unsupported("/EFF differs from /StmF")),
            }
        }
    }

    // A Crypt filter names a filter of the encryption dictionary, which is going away.
    for entry in xt.table.values_mut() {
        check_cancel(cancel)?;
        let Some(EntryObject::Obj(Object::Stream(sd))) = &mut entry.object else {
            continue;
        };
        if !sd.filter_pipeline.iter().any(|f| f.name == b"Crypt") {
            continue;
        }
        let rest = sd.non_crypt_filters();
        if rest.iter().any(|f| f.name == b"Crypt") {
            return Err(unsupported("a Crypt filter that is not first"));
        }
        // pdf-rs ignores an indirect /DecodeParms of a filter array: it took the crypt filter
        // for Identity and left the stream encrypted.
        if !matches!(sd.dict.find(b"Filter"), Some(Object::Name(_)))
            && !matches!(sd.dict.find(b"DecodeParms"), None | Some(Object::Array(_)))
        {
            return Err(unsupported("a Crypt filter with indirect /DecodeParms"));
        }
        // In place: an indirect /DecodeParms entry stays a reference, so nothing is copied.
        if rest.is_empty() {
            sd.dict.delete(b"Filter");
            sd.dict.delete(b"DecodeParms");
        } else {
            let Some(Object::Array(names)) = sd.dict.find_mut(b"Filter") else {
                return Err(unsupported("a Crypt filter in an indirect /Filter"));
            };
            names.drain(..names.len().min(1));
            if let Some(Object::Array(parms)) = sd.dict.find_mut(b"DecodeParms") {
                parms.drain(..parms.len().min(1));
            }
        }
        sd.filter_pipeline.drain(..1);
    }

    // Both: with a key left behind, pdf-rs's writer still encrypts streams below V 4.
    xt.encrypt = None;
    xt.enc_key.clear();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Rect;
    use crate::inspect::inspect;
    use crate::optimize::{OptimizeOptions, optimize};
    use crate::pdfdoc::linearize::trailer_id;
    use crate::pdfdoc::tests::pdf_of_bytes;
    use crate::pdfdoc::{Doc, pin_date};
    use crate::stamp::{PositionedWord, TextLayer, stamp_text_layer};
    use pdf::object::text::{hex_literal_to_string, string_literal_to_string};
    use pdf::object::{PdfFilter, StreamDict};

    const PINNED: GoTime = GoTime {
        unix: 946_684_800,
        utc_offset_min: 0,
    };

    fn never() -> AtomicBool {
        AtomicBool::new(false)
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/tests/data/encrypt-census/{name}.pdf",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn open(data: &[u8]) -> Doc {
        pdfdoc::open(data, &Limits::default(), &never()).unwrap()
    }

    fn run(data: &[u8]) -> Result<Cow<'_, [u8]>> {
        decrypt(data, Some(PINNED), &Limits::default(), &never())
    }

    fn encrypted(data: &[u8]) -> bool {
        inspect(data, &Limits::default(), &never())
            .unwrap()
            .encrypted
    }

    fn contents(d: &mut Doc) -> Vec<Vec<u8>> {
        (1..=d.page_count())
            .map(|n| d.page(n).unwrap().content)
            .collect()
    }

    /// The encoded bytes of every stream, the image included, sorted.
    fn streams(d: &Doc) -> Vec<Vec<u8>> {
        let mut out: Vec<Vec<u8>> = d
            .ctx
            .xref
            .table
            .values()
            .filter_map(|e| match &e.object {
                Some(EntryObject::Obj(Object::Stream(sd))) => {
                    sd.raw.as_ref().map(|b| b[..].to_vec())
                }
                _ => None,
            })
            .collect();
        out.sort();
        out
    }

    fn dates(d: &mut Doc) -> Vec<String> {
        let info = d.ctx.xref.info.unwrap();
        let dict = d.ctx.xref.dereference_dict_ref(info).unwrap().unwrap();
        [b"CreationDate".as_slice(), b"ModDate"]
            .iter()
            .map(|k| match dict.find(k) {
                Some(Object::String(s)) => pin_date(&string_literal_to_string(s).unwrap()),
                Some(Object::Hex(h)) => pin_date(&hex_literal_to_string(h).unwrap()),
                o => panic!("date: {o:?}"),
            })
            .collect()
    }

    #[test]
    fn an_owner_password_only_file_is_written_in_the_clear() {
        let src = fixture("owner-password-only");
        let out = run(&src).unwrap();
        assert!(!out.windows(8).any(|w| w == b"/Encrypt"));
        assert!(!encrypted(&out));
        let (mut a, mut b) = (open(&src), open(&out));
        assert_eq!(contents(&mut a), contents(&mut b));
        assert_eq!(streams(&a), streams(&b));
        assert_eq!(dates(&mut a), dates(&mut b));
        let id = trailer_id(&a.ctx.xref)[0].clone();
        assert!(id.is_some());
        assert_eq!(trailer_id(&b.ctx.xref)[0], id);
        assert_eq!(run(&src).unwrap(), out);
    }

    #[test]
    fn optimize_and_stamp_still_encrypt_unless_decrypted_first() {
        let src = fixture("owner-password-only");
        let plain = run(&src).unwrap();
        let lim = Limits::default();
        let opts = OptimizeOptions {
            now: Some(PINNED),
            ..OptimizeOptions::default()
        };
        let tl = TextLayer {
            pages: vec![vec![PositionedWord {
                text: "alpha".to_string(),
                bounds: Rect::new(72, 700, 120, 712),
            }]],
        };
        for (input, want) in [(&src[..], true), (&plain[..], false)] {
            let o = optimize(input, &opts, &lim, &never()).unwrap();
            assert_eq!(encrypted(&o), want, "optimize");
            let s = stamp_text_layer(input, &tl, Some(PINNED), &lim, &never()).unwrap();
            assert_eq!(encrypted(&s), want, "stamp");
        }
    }

    #[test]
    fn a_file_that_needs_a_password_is_refused() {
        let src = fixture("user-and-owner-password");
        assert!(matches!(run(&src), Err(Error::Password)));
    }

    #[test]
    fn a_plain_file_comes_back_borrowed() {
        let src = pdf_of_bytes(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec(),
        ]);
        let out = run(&src).unwrap();
        assert!(matches!(out, Cow::Borrowed(b) if std::ptr::eq(b, &src[..])));
    }

    fn first_stream(d: &mut Doc) -> &mut StreamDict {
        d.ctx
            .xref
            .table
            .values_mut()
            .find_map(|e| match &mut e.object {
                Some(EntryObject::Obj(Object::Stream(sd))) => Some(&mut **sd),
                _ => None,
            })
            .unwrap()
    }

    /// The fixture with its first stream given the pipeline `names`, after `drop_encryption`.
    fn dropped(names: &[&[u8]], parms: Option<Object>) -> (Doc, Result<()>) {
        let mut d = open(&fixture("owner-password-only"));
        let sd = first_stream(&mut d);
        sd.filter_pipeline = names
            .iter()
            .map(|n| PdfFilter {
                name: n.to_vec(),
                decode_parms: None,
            })
            .collect();
        let filter = match names {
            [one] => Object::name(one),
            _ => Object::Array(names.iter().map(Object::name).collect()),
        };
        sd.dict.set(b"Filter", filter);
        sd.dict.delete(b"DecodeParms");
        if let Some(p) = parms {
            sd.dict.set(b"DecodeParms", p);
        }
        let r = drop_encryption(&mut d.ctx.xref, &never());
        (d, r)
    }

    fn refused(r: Result<()>) -> bool {
        matches!(r, Err(Error::Pdf(pdf::Error::UnsupportedEncryption(_))))
    }

    #[test]
    fn crypt_filters_are_stripped_or_refused() {
        let (mut d, r) = dropped(&[b"Crypt", b"FlateDecode"], None);
        r.unwrap();
        let sd = first_stream(&mut d);
        assert_eq!(sd.filter_pipeline.len(), 1);
        assert!(matches!(
            sd.dict.find(b"Filter"),
            Some(Object::Array(a)) if matches!(&a[..], [Object::Name(n)] if n == b"FlateDecode")
        ));

        let (mut d, r) = dropped(&[b"Crypt"], None);
        r.unwrap();
        let sd = first_stream(&mut d);
        assert!(sd.filter_pipeline.is_empty());
        assert!(sd.dict.find(b"Filter").is_none());
        assert!(sd.dict.find(b"DecodeParms").is_none());

        let indirect = Object::Ref(d.ctx.xref.root.unwrap());
        assert!(refused(
            dropped(&[b"Crypt", b"FlateDecode"], Some(indirect)).1
        ));

        // An indirect /DecodeParms entry stays a reference: nothing is copied or inlined.
        let root = d.ctx.xref.root.unwrap();
        let parms = Object::Array(vec![Object::Null, Object::Ref(root)]);
        let (mut d, r) = dropped(&[b"Crypt", b"FlateDecode"], Some(parms));
        r.unwrap();
        assert!(matches!(
            first_stream(&mut d).dict.find(b"DecodeParms"),
            Some(Object::Array(a)) if matches!(&a[..], [Object::Ref(r)] if *r == root)
        ));

        // A new document: this one has no encryption dictionary any more.
        let mut d = open(&fixture("owner-password-only"));
        let sd = first_stream(&mut d);
        sd.dict.delete(b"DecodeParms");
        sd.filter_pipeline = [b"Crypt".as_slice(), b"FlateDecode"]
            .iter()
            .map(|n| PdfFilter {
                name: n.to_vec(),
                decode_parms: None,
            })
            .collect();
        sd.dict.set(b"Filter", Object::Ref(root));
        assert!(refused(drop_encryption(&mut d.ctx.xref, &never())));
        assert!(refused(dropped(&[b"FlateDecode", b"Crypt"], None).1));
    }

    #[test]
    fn an_embedded_file_filter_of_its_own_is_refused() {
        let mut d = open(&fixture("owner-password-only"));
        let xt = &mut d.ctx.xref;
        let n = xt.encrypt.unwrap().num;
        match &mut xt.table.get_mut(&n).unwrap().object {
            Some(EntryObject::Obj(Object::Dict(e))) => e.set(b"EFF", Object::name(b"Identity")),
            o => panic!("encrypt dictionary: {o:?}"),
        }
        assert!(refused(drop_encryption(xt, &never())));
    }

    #[test]
    fn the_fallback_writer_writes_in_the_clear_too() {
        let mut d = open(&fixture("owner-password-only"));
        let want = contents(&mut d);
        drop_encryption(&mut d.ctx.xref, &never()).unwrap();
        let out = pdf::api::write_context(&mut d.ctx, &write_env(Some(PINNED)), &never()).unwrap();
        assert!(!encrypted(&out));
        assert_eq!(contents(&mut open(&out)), want);
    }

    #[test]
    fn a_set_cancel_flag_stops_the_call() {
        let cancel = AtomicBool::new(true);
        let src = fixture("owner-password-only");
        let r = decrypt(&src, None, &Limits::default(), &cancel);
        assert!(matches!(r, Err(Error::Cancelled)));
    }
}
