//! Port of byblos `opendoc_test.go` and `opendoc_measure_test.go`.
//!
//! Go measures the process memory pool (`limits.PeakReserved`, `ResetPeak`) and the Go heap.
//! Neither exists here: every call has a ledger of its own (`max_alloc`), so the measurements are
//! assertions on that ledger (`Mem::used`, `Mem::peak`) and on the least `max_alloc` at which a
//! call succeeds. Not ported: `TestOpenDocumentDoesNotStarveOthers`, `...CloseReleases` (the
//! goroutine check), `...PageReservationCoversLiveBytes` and the measure workflow's tests, which
//! are about the pool and the Go heap (docs/go-differences.md).
//!
//! The corpus PDFs are not in the repository (`tests/data/README.md`), so the test over them is
//! `#[ignore]`d, as the extract tests over them are; the same comparisons run on documents built
//! here.

use super::*;
use crate::build::{BuildPage, build_pdf, transcode_png};
use crate::embed::embed_jpeg;
use crate::encoded::{ColorSpace, EncodedImage};
use crate::extract::tests::{corpus, dc_only_jpeg};
use crate::extract::{extract_page, extract_page_raster};
use crate::inspect::inspect;
use crate::pdfdoc::{self, doc::PARSES};
use crate::stats::TEST_LOCK;
use pdf::filter::goflate::ZlibWriter;
use std::sync::PoisonError;

/// The corpus documents `Corpus.All` of the Go tests names.
const CORPUS: &[&str] = &[
    "blank-page",
    "booklet",
    "born-digital",
    "dup-raster",
    "indirect-kids",
    "inline-image-scan",
    "jbig2",
    "jpx",
    "malformed",
    "mixed",
    "mixed-page-two-unreadable",
    "mrc-inset-base",
    "no-media-box",
    "overlay-text",
    "overlay-vector",
    "page-two-stops-mid-stream",
    "rotate-inheritance",
    "scan",
    "scan-clip-narrower-than-raster-box",
    "scan-clipped-away",
    "scan-clipped-corner",
    "scan-cropped-by-form-bbox",
    "scan-deskewed",
    "scan-in-form",
    "scan-jpeg",
    "scan-natural-dpi",
    "scan-rotated",
    "scan-smask-jpeg",
    "scan-stamped",
    "stacked",
    "stacked-alpha",
    "stacked-smask",
    "tiled",
];

/// The `max_alloc` values the comparisons run at: the default, then three sizes (Go's budgets).
const ALLOCS: [u64; 4] = [0, 64 << 20, 300 << 20, 1024 << 20];

/// The most `max_alloc` the fit tests search up to.
const TOP: u64 = 1 << 30;

/// Headroom over the one-shot need; both paths build the page index, so this is margin only.
const SLACK: u64 = 1024;

fn never() -> AtomicBool {
    AtomicBool::new(false)
}

/// Runs `f` while holding the lock that serializes the tests that touch the process-global
/// extract counters (stats.rs), so none of them sees another's counts.
fn locked<T>(f: impl FnOnce() -> T) -> T {
    let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    f()
}

/// One thread, so the ledger's peak does not depend on scheduling.
fn lim(max_alloc: u64) -> Limits {
    Limits {
        max_alloc,
        max_threads: 1,
        ..Limits::default()
    }
}

fn open(data: &[u8], l: &Limits) -> Result<Document> {
    open_document(Arc::new(data.to_vec()), l, &never())
}

/// `errStr`: an outcome as text, so a mismatch says what each side did.
fn why<T>(r: &Result<T>) -> String {
    r.as_ref()
        .err()
        .map_or_else(|| "ok".to_string(), ToString::to_string)
}

fn parses() -> u64 {
    PARSES.with(std::cell::Cell::get)
}

// ---- documents built here ------------------------------------------------------------------

fn zlib(raw: &[u8]) -> Vec<u8> {
    let mem = pdf::Mem::with_max(64 << 20);
    let cancel = never();
    let mut out: Vec<u8> = Vec::new();
    let mut zw = ZlibWriter::new(&mem).unwrap();
    zw.write(
        raw,
        &mut |b: &[u8]| {
            out.extend_from_slice(b);
            Ok(())
        },
        &cancel,
    )
    .unwrap();
    zw.close(&mut |b: &[u8]| {
        out.extend_from_slice(b);
        Ok(())
    })
    .unwrap();
    out
}

/// `n` bytes the Flate coder cannot shrink: xorshift64 from `seed`, which is not 0.
fn noise(n: usize, mut seed: u64) -> Vec<u8> {
    (0..n)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 24) as u8
        })
        .collect()
}

/// Deterministic, non-uniform 8-bit grey samples.
fn gray_pattern(w: usize, h: usize, seed: usize) -> Vec<u8> {
    (0..w * h)
        .map(|i| ((i * 7 + seed * 31) % 251) as u8)
        .collect()
}

fn cs(name: &str) -> ColorSpace {
    ColorSpace {
        name: name.to_string(),
        ..ColorSpace::default()
    }
}

/// `flateGrayImage`: a lossless DeviceGray/FlateDecode raster of `px`.
fn gray(w: usize, h: usize, px: &[u8]) -> EncodedImage {
    EncodedImage {
        width: w as i64,
        height: h as i64,
        bpc: 8,
        color_space: cs("DeviceGray"),
        filter: "FlateDecode".to_string(),
        data: zlib(px),
        ..EncodedImage::default()
    }
}

/// A US Letter page painting `image` across it.
fn page_of(image: EncodedImage) -> BuildPage {
    BuildPage {
        image,
        width_pt: 612.0,
        height_pt: 792.0,
        dpi: 100.0,
        ..BuildPage::default()
    }
}

fn pdf_of(pages: &[BuildPage]) -> Vec<u8> {
    build_pdf(pages, &Limits::default(), &never()).unwrap()
}

/// `flateImagePDF`: one Flate page, with a Flate soft mask when `smask` is set.
fn flate_image_pdf(w: usize, h: usize, seed: usize, smask: bool) -> Vec<u8> {
    let mut image = gray(w, h, &gray_pattern(w, h, seed));
    if smask {
        image.smask = Some(Box::new(gray(w, h, &gray_pattern(w, h, seed + 1))));
    }
    pdf_of(&[page_of(image)])
}

/// `dcOnlyJPEG` as a page, with a Flate soft mask when `smask` is set.
fn dct_pdf(jpg: &[u8], smask: Option<EncodedImage>) -> Vec<u8> {
    let (mut image, _) = embed_jpeg(jpg, &Limits::default()).unwrap();
    image.smask = smask.map(Box::new);
    pdf_of(&[page_of(image)])
}

/// Objects 1..=len of a PDF, written with a classic xref; object 1 is the catalog.
fn raw_pdf(bodies: &[Vec<u8>]) -> Vec<u8> {
    let mut b = b"%PDF-1.4\n".to_vec();
    let mut offs = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        offs.push(b.len());
        b.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        b.extend_from_slice(body);
        b.extend_from_slice(b"\nendobj\n");
    }
    let x = b.len();
    let n = bodies.len() + 1;
    b.extend_from_slice(format!("xref\n0 {n}\n0000000000 65535 f \n").as_bytes());
    for o in offs {
        b.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    b.extend_from_slice(
        format!("trailer\n<< /Size {n} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n").as_bytes(),
    );
    b
}

fn stream_obj(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut b = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    b.extend_from_slice(data);
    b.extend_from_slice(b"\nendstream");
    b
}

/// A one-page document that paints image object 5, `image`, across the page, plus the `extra`
/// objects from object 6.
fn image_pdf(dict: &str, image: &[u8], extra: &[Vec<u8>]) -> Vec<u8> {
    let mut objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
          /Resources << /XObject << /Im0 5 0 R >> >> >>"
            .to_vec(),
        stream_obj("", b"q 612 0 0 792 0 0 cm /Im0 Do Q"),
        stream_obj(dict, image),
    ];
    objs.extend_from_slice(extra);
    raw_pdf(&objs)
}

/// `jbig2GlobalsPDF`: a JBIG2 page whose symbols are in a shared `/JBIG2Globals` stream.
fn jbig2_globals_pdf() -> Vec<u8> {
    let fixture = |name: &str| {
        let path = format!("{}/tests/data/jbig2/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(path).unwrap()
    };
    let dict = "/Type /XObject /Subtype /Image /Width 640 /Height 480 /ColorSpace /DeviceGray \
                /BitsPerComponent 1 /Filter /JBIG2Decode /DecodeParms << /JBIG2Globals 6 0 R >>";
    image_pdf(
        dict,
        &fixture("symbol-page.jb2"),
        &[stream_obj("", &fixture("symbol-globals.jb2"))],
    )
}

/// `zlibExcessPDF`: a 100x100 RGB Flate image whose stream holds more encoded bytes than the
/// image's declared room (trailing bytes after the zlib stream): the shape of the 5000x1000
/// case, on a small page.
fn zlib_excess_pdf() -> Vec<u8> {
    let (w, h) = (100, 100);
    let mut img = zlib(&noise(w * h * 3, 3));
    img.extend_from_slice(&[0; 40000]);
    let dict = format!(
        "/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB \
         /BitsPerComponent 8 /Filter /FlateDecode"
    );
    image_pdf(&dict, &img, &[])
}

/// `dctSMask`: a JPEG page with a Flate soft mask.
fn dct_flate_smask_pdf() -> Vec<u8> {
    let side = 256;
    let mask = gray(side, side, &noise(side * side, 2));
    dct_pdf(&dc_only_jpeg(side, side, 1, 1), Some(mask))
}

fn cmyk_dct_pdf() -> Vec<u8> {
    let path = format!("{}/tests/data/img2pdf/cmyk.jpg", env!("CARGO_MANIFEST_DIR"));
    let (image, _) = embed_jpeg(&std::fs::read(path).unwrap(), &Limits::default()).unwrap();
    pdf_of(&[BuildPage {
        image,
        width_pt: 16.0,
        height_pt: 12.0,
        ..BuildPage::default()
    }])
}

/// `pages` pages, each a 16x16 grey image.
fn small_pages_pdf(pages: usize) -> Vec<u8> {
    let bp: Vec<BuildPage> = (0..pages)
        .map(|i| page_of(gray(16, 16, &gray_pattern(16, 16, i))))
        .collect();
    pdf_of(&bp)
}

/// The masked, codec, globals and excess pages of `TestOpenDocumentFitsBudgetMasksCodecsAndGlobals`
/// and `TestOpenOnceAndOneShotSameVerdictAtTightBudget`, and the plain ones.
fn synthetic() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("flate", flate_image_pdf(1000, 1000, 1, false)),
        ("scan-jpeg", dct_pdf(&dc_only_jpeg(300, 400, 1, 1), None)),
        ("flate-smask", flate_image_pdf(600, 600, 3, true)),
        ("dct-flate-smask", dct_flate_smask_pdf()),
        ("jbig2-globals", jbig2_globals_pdf()),
        ("cmyk-dct", cmyk_dct_pdf()),
        ("zlib-excess", zlib_excess_pdf()),
        ("small-pages", small_pages_pdf(4)),
    ]
}

// ---- the comparisons -----------------------------------------------------------------------

/// The open-once inspect and render equal the one-shot ones for every page of `data`, error
/// text included. Callers hold [`locked`].
fn assert_matches_one_shot(name: &str, data: &[u8], l: &Limits) {
    let want = inspect(data, l, &never());
    let mut doc = match open(data, l) {
        Ok(d) => d,
        Err(e) => {
            assert!(
                want.is_err() && e.to_string() == why(&want),
                "{name}: open err = {e}; one-shot err = {}",
                why(&want)
            );
            return;
        }
    };
    let got = doc.info(&never());
    assert!(
        got == want,
        "{name}: info = {}; one-shot = {}",
        why(&got),
        why(&want)
    );
    for n in 1..=doc.page_count() {
        let w = extract_page_raster(data, n, l, &never());
        let g = doc.page_raster(n, &never());
        assert!(g == w, "{name} page {n}: {}; one-shot {}", why(&g), why(&w));
    }
}

/// The open-once render and inspect equal the one-shot ones for every corpus document and page,
/// error text included, at each `max_alloc`.
#[test]
#[ignore = "needs tests/data/corpus/*.pdf from the Go oracle -gen"]
fn open_document_matches_one_shot() {
    locked(|| {
        for alloc in ALLOCS {
            let l = Limits {
                max_alloc: alloc,
                ..Limits::default()
            };
            for name in CORPUS {
                let label = format!("{}/{name}", alloc >> 20);
                assert_matches_one_shot(&label, &corpus(name), &l);
            }
        }
    });
}

/// The same comparison on documents built here.
#[test]
fn open_document_matches_one_shot_synthetic() {
    locked(|| {
        let docs = synthetic();
        for alloc in ALLOCS {
            let l = Limits {
                max_alloc: alloc,
                ..Limits::default()
            };
            for (name, data) in &docs {
                assert_matches_one_shot(&format!("{}/{name}", alloc >> 20), data, &l);
            }
        }
    });
}

/// N pages cost one parse; the one-shot path costs one per page.
#[test]
fn open_document_parses_once() {
    locked(|| {
        let data = small_pages_pdf(4);
        let l = Limits::default();
        let before = parses();
        let mut doc = open(&data, &l).unwrap();
        doc.info(&never()).unwrap();
        let n = doc.page_count();
        assert_eq!(n, 4);
        for p in 1..=n {
            doc.page_raster(p, &never()).unwrap();
        }
        drop(doc);
        assert_eq!(
            parses() - before,
            1,
            "open-once: parses for {n} pages; want 1"
        );
        let before = parses();
        for p in 1..=n {
            let _ = extract_page_raster(&data, p, &l, &never());
        }
        assert_eq!(
            parses() - before,
            n as u64,
            "one-shot: parses for {n} pages"
        );
    });
}

/// Limits are checked at open and again as the pages are read; the cancel flag is honoured
/// between pages.
#[test]
fn open_document_limits_and_cancel() {
    locked(|| {
        let data = small_pages_pdf(8);
        let l = Limits {
            max_objects: 1,
            ..Limits::default()
        };
        assert!(
            matches!(open(&data, &l).err(), Some(Error::Limit { .. })),
            "open under max_objects 1"
        );
        // Eight one-image pages against a document cap of two: it trips on the third page,
        // mid-document.
        let l = Limits {
            max_images: 1,
            max_inline_images: 1,
            ..Limits::default()
        };
        let mut doc = open(&data, &l).unwrap();
        match doc.info(&never()) {
            Err(Error::Limit { name: "images", .. }) => {}
            other => panic!("info under an image cap of 2: {}", why(&other)),
        }
        doc.page_raster(1, &never()).unwrap();
        let stop = AtomicBool::new(true);
        assert_eq!(doc.page_raster(2, &stop).err(), Some(Error::Cancelled));
        assert_eq!(doc.info(&stop).err(), Some(Error::Cancelled));
        assert_eq!(
            open_document(Arc::new(data.clone()), &Limits::default(), &stop).err(),
            Some(Error::Cancelled)
        );
    });
}

/// Dropping a document releases everything it holds on its ledger.
#[test]
fn open_document_drop_releases() {
    locked(|| {
        let data = small_pages_pdf(3);
        let mut doc = open(&data, &Limits::default()).unwrap();
        let mem = doc.d.ctx.xref.mem().clone();
        doc.info(&never()).unwrap();
        doc.page_raster(1, &never()).unwrap();
        assert!(mem.used() > 0, "an open document holds its parse");
        drop(doc);
        assert_eq!(mem.used(), 0, "bytes still held after the drop");
    });
}

/// A direct `/Decode` array is charged while its page is read and released with the page: the
/// ledger does not grow with the number of calls.
#[test]
fn open_document_decode_array_is_released() {
    locked(|| {
        let dict = "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceGray \
                    /BitsPerComponent 8 /Decode [1 0]";
        let data = image_pdf(dict, &[7; 64], &[]);
        let mut doc = open(&data, &Limits::default()).unwrap();
        let mem = doc.d.ctx.xref.mem().clone();
        doc.page_raster(1, &never()).unwrap();
        let once = mem.used();
        for _ in 0..3 {
            doc.page_raster(1, &never()).unwrap();
        }
        doc.info(&never()).unwrap();
        doc.info(&never()).unwrap();
        assert_eq!(mem.used(), once, "ledger grew across calls");
    });
}

// ---- memory --------------------------------------------------------------------------------

/// The least `max_alloc` at which `data`'s `page` extracts one-shot, by bisection (the call
/// succeeds at every size from there up), or `None` when it fails even at [`TOP`]. This stands
/// for Go's `PeakReserved` of the one-shot call: `decode_raster` decodes on a ledger of its own
/// carved from what is left, which the first ledger's peak does not see.
fn need(data: &[u8], page: usize) -> Option<u64> {
    let ok = |alloc: u64| extract_page_raster(data, page, &lim(alloc), &never()).is_ok();
    if !ok(TOP) {
        return None;
    }
    // `ok(hi)`, and not `ok(lo - 1)`.
    let (mut lo, mut hi) = (1, TOP);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if ok(mid) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Some(hi)
}

/// `page` gives the same verdict and the same output open-once and one-shot at the one-shot's
/// own need (`openOnceFitsBudget`): open-once holds the parse and one page, as the one-shot call
/// does. A page that fails one-shot even at [`TOP`] is compared at [`TOP`]. Callers hold
/// [`locked`].
fn assert_fits_one_shot_need(name: &str, data: &[u8], page: usize) {
    let alloc = need(data, page).map_or(TOP, |n| n + SLACK);
    let want = extract_page_raster(data, page, &lim(alloc), &never());
    let got = open(data, &lim(alloc)).and_then(|mut d| d.page_raster(page, &never()));
    assert!(
        got == want,
        "{name} page {page}: max_alloc {alloc}: open-once {}; one-shot {}",
        why(&got),
        why(&want)
    );
}

/// Masked, codec, globals and excess pages fit the same `max_alloc` open-once as one-shot.
#[test]
fn open_once_fits_one_shot_need() {
    locked(|| {
        for (name, data) in synthetic() {
            assert_fits_one_shot_need(name, &data, 1);
        }
    });
}

#[test]
#[ignore = "needs tests/data/corpus/*.pdf from the Go oracle -gen"]
fn open_once_fits_one_shot_need_corpus() {
    locked(|| {
        for name in CORPUS {
            let data = corpus(name);
            let Ok(info) = inspect(&data, &Limits::default(), &never()) else {
                continue; // not inspectable
            };
            for pi in info.pages {
                assert_fits_one_shot_need(name, &data, pi.index);
            }
        }
    });
}

/// An open document holds the file's parse, not its image bytes, and a page's images are gone
/// when the page is: what its ledger holds after the open, and after every page has run, stays
/// well under the file's size.
#[test]
fn open_document_holds_no_image_bytes() {
    locked(|| {
        let (pages, w, h) = (24, 512, 256);
        let bp: Vec<BuildPage> = (0..pages)
            .map(|i| page_of(gray(w, h, &noise(w * h, i as u64 + 1))))
            .collect();
        let data = pdf_of(&bp);
        let mut doc = open(&data, &Limits::default()).unwrap();
        let mem = doc.d.ctx.xref.mem().clone();
        let cap = data.len() as u64 / 4;
        assert!(
            mem.used() < cap,
            "after open, {} bytes held for a {}-byte file",
            mem.used(),
            data.len()
        );
        for p in 1..=pages {
            doc.page_raster(p, &never()).unwrap();
        }
        assert!(
            mem.used() < cap,
            "after {pages} pages, {} bytes held for a {}-byte file",
            mem.used(),
            data.len()
        );
    });
}

/// A Flate image with a Flate `/SMask` (what `transcode_png` writes for alpha) renders from an
/// open document as the one-shot path renders it: the mask is an image stream whose bytes the
/// lazy parse left in the file.
#[test]
fn open_document_flate_soft_mask() {
    locked(|| {
        let (w, h) = (64, 32);
        let png = rgba_png(w, h);
        let (image, _) = transcode_png(&png[..], &Limits::default(), &never()).unwrap();
        let data = pdf_of(&[page_of(image)]);
        assert!(
            extract_page_raster(&data, 1, &Limits::default(), &never()).is_ok(),
            "one-shot rendered nothing"
        );
        assert_matches_one_shot("flate-soft-mask", &data, &Limits::default());
    });
}

/// A codec image's encoded bytes are charged whole, whatever the declared floor: a JPEG padded
/// with COM segments to under 1 MiB used to load with none of its bytes reserved.
#[test]
fn codec_image_charges_its_encoded_bytes() {
    locked(|| {
        let base = dc_only_jpeg(16, 16, 1, 1);
        let mut com = vec![0xFF, 0xFE, 0xFF, 0xFF];
        com.resize(4 + 0xFFFD, 0);
        // The COM segments go right after SOI.
        let mut jpg = base[..2].to_vec();
        jpg.extend(com.repeat(14));
        jpg.extend_from_slice(&base[2..]);
        let (image, _) = embed_jpeg(&jpg, &Limits::default()).unwrap();
        let data = pdf_of(&[BuildPage {
            image,
            width_pt: 16.0,
            height_pt: 16.0,
            ..BuildPage::default()
        }]);
        let l = lim(TOP);

        let mut d = pdfdoc::open(&data, &l, &never()).unwrap();
        extract_page(&mut d, 1, &never()).0.unwrap();
        let one_shot = d.ctx.xref.mem().peak();
        assert!(
            one_shot >= jpg.len() as u64,
            "one-shot: peak {one_shot} < {} encoded bytes held",
            jpg.len()
        );

        let mut doc = open(&data, &l).unwrap();
        doc.page_raster(1, &never()).unwrap();
        let open_once = doc.d.ctx.xref.mem().peak();
        assert!(
            open_once >= jpg.len() as u64,
            "open-once: peak {open_once} < {} encoded bytes held",
            jpg.len()
        );
    });
}

// ---- a PNG with alpha ----------------------------------------------------------------------

/// A `w` x `h` 8-bit RGBA PNG with samples `i * 7` (`TestOpenDocumentFlateSoftMask`).
fn rgba_png(w: usize, h: usize) -> Vec<u8> {
    fn crc32(b: &[u8]) -> u32 {
        let mut c = !0u32;
        for &x in b {
            c ^= u32::from(x);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = name.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    let mut raw = Vec::new();
    for y in 0..h {
        raw.push(0); // filter: none
        raw.extend((0..w * 4).map(|x| ((y * w * 4 + x) * 7) as u8));
    }
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &zlib(&raw));
    chunk(&mut png, b"IEND", &[]);
    png
}
