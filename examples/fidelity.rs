//! Draws synthetic pages with `Document::flatten_page` and with `pdftoppm`, run as a black box,
//! and compares them per 32x32 tile. See docs/raster-fidelity.md.
//!
//! Usage: `fidelity <work-dir>`. Every fixture prints its numbers; the exit status is 1 when any
//! of them is over its bound.

use byblos::Limits;
use byblos::opendoc::open_document;
use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// The side of every page in points: a whole number of pixels at 150, 300 and 400 dpi.
const SIDE: u32 = 144;

const TILE: usize = 32;

/// A pixel with a channel below this is ink.
const PAPER: u8 = 250;

/// The bound on the mean absolute channel difference of a tile.
/// For CMYK, ours is the naive conversion and the reference's is not: it has to fit in here too.
const COLOUR: f64 = 48.0;

/// The object every fixture can draw as `/F0`.
const FORM: &str = "0 0 20 20 re f 1 0 0 rg 10 10 50 50 re f";

/// Name and content stream, all compared at 150 dpi.
const FIXTURES: &[(&str, &str)] = &[
    (
        "fills",
        "10 10 60 40 re f 80 20 m 130 30 l 110 90 l f 20 80 m 40 130 80 130 100 80 c h f",
    ),
    ("nonzero", "72 130 m 38 25 l 128 90 l 16 90 l 106 25 l h f"),
    (
        "even-odd",
        "72 130 m 38 25 l 128 90 l 16 90 l 106 25 l h f*",
    ),
    ("clip", "20 20 m 120 30 l 70 130 l h W n 0 0 144 144 re f"),
    (
        "clip-rects",
        "q 20 20 100 0.2 re W n 0 0 144 144 re f Q 30 40 80 60 re W n 0 0 144 144 re f",
    ),
    (
        "thin-rules",
        "10 20 120 0.1 re f 10 40 120 0.25 re f 30 50 0.1 80 re f 0.1 w 40 50 m 130 130 l S",
    ),
    // The rule lies between two pixel centres: device rows 100.725 to 100.850 at 150 dpi, and
    // 268.600 to 268.933 at 400 dpi.
    ("between-centres", "10 95.592 120 0.06 re f"),
    ("zero-height", "10 72 120 0 re f"),
    ("forms", "/F0 Do q 1 0 0 1 60 60 cm /F0 Do Q"),
    (
        "gray",
        "0.25 g 10 10 40 120 re f 0.5 g 55 10 40 120 re f 0.75 g 100 10 40 120 re f",
    ),
    (
        "rgb",
        "1 0 0 rg 10 10 40 120 re f 0 1 0 rg 55 10 40 120 re f 0 0 1 rg 100 10 40 120 re f",
    ),
    (
        "cmyk",
        "1 0 0 0 k 2 10 32 120 re f 0 1 0 0 k 38 10 32 120 re f \
         0 0 1 0 k 74 10 32 120 re f 0 0 0 1 k 110 10 32 120 re f",
    ),
    (
        "caps",
        "10 w 20 110 m 124 110 l S 1 J 20 72 m 124 72 l S 2 J 20 34 m 124 34 l S",
    ),
    (
        "joins",
        "10 w 10 20 m 30 120 l 50 20 l S 1 j 55 20 m 75 120 l 95 20 l S \
         2 j 100 20 m 118 120 l 136 20 l S",
    ),
    (
        "miter",
        "10 w 2 M 20 20 m 40 100 l 60 20 l S 10 M 80 20 m 100 100 l 120 20 l S",
    ),
    (
        "dashes",
        "4 w [12 6] 0 d 10 120 m 134 120 l S [3 5 9] 4 d 10 90 m 134 90 l S \
         1 J [0 8] 0 d 10 60 m 134 60 l S",
    ),
    (
        "curves",
        "6 w 10 20 m 40 140 100 -10 134 120 c S 1 w 20 20 m 60 0 120 30 130 70 c S",
    ),
    (
        "anisotropic-pen",
        "3 0 0 1 0 0 cm 8 w 12 20 m 12 110 30 130 36 40 c S",
    ),
    (
        "zero-width",
        "0 w 10 10 m 134 40 l S 10 70 m 134 70 l S 20 80 40 40 re S",
    ),
];

/// The fixtures compared again at the production resolutions, with the tighter radius.
const PRODUCTION: &[(&str, u32)] = &[
    ("fills", 300),
    ("thin-rules", 300),
    ("caps", 300),
    ("thin-rules", 400),
    ("between-centres", 400),
];

struct Page {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

impl Page {
    fn ink(&self, x: usize, y: usize) -> bool {
        let i = (y * self.width + x) * 3;
        self.rgb[i..i + 3].iter().any(|c| *c < PAPER)
    }

    fn inked(&self) -> usize {
        self.rgb
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|p| p.iter().any(|c| *c < PAPER))
            .count()
    }

    /// Whether there is ink within `r` pixels of `x`, `y`, in either axis.
    fn ink_near(&self, x: usize, y: usize, r: usize) -> bool {
        let across = x.saturating_sub(r)..(x + r + 1).min(self.width);
        (y.saturating_sub(r)..(y + r + 1).min(self.height))
            .any(|v| across.clone().any(|u| self.ink(u, v)))
    }
}

/// The worst tile of each measure.
#[derive(Default)]
struct Worst {
    /// Pixels of reference ink with none of ours near.
    missing: usize,
    /// Pixels of our ink with none of the reference's near.
    extra: usize,
    /// Mean absolute channel difference.
    colour: f64,
}

fn compare(ours: &Page, theirs: &Page, radius: usize) -> Worst {
    let mut worst = Worst::default();
    for top in (0..ours.height).step_by(TILE) {
        for left in (0..ours.width).step_by(TILE) {
            let (mut missing, mut extra, mut sum, mut n) = (0, 0, 0u64, 0u64);
            for y in top..(top + TILE).min(ours.height) {
                for x in left..(left + TILE).min(ours.width) {
                    missing += usize::from(theirs.ink(x, y) && !ours.ink_near(x, y, radius));
                    extra += usize::from(ours.ink(x, y) && !theirs.ink_near(x, y, radius));
                    let i = (y * ours.width + x) * 3;
                    for (a, b) in ours.rgb[i..i + 3].iter().zip(&theirs.rgb[i..i + 3]) {
                        sum += u64::from(a.abs_diff(*b));
                        n += 1;
                    }
                }
            }
            worst.missing = worst.missing.max(missing);
            worst.extra = worst.extra.max(extra);
            worst.colour = worst.colour.max(sum as f64 / n as f64);
        }
    }
    worst
}

/// The comparator on pages with a known answer, so that a green run means something.
fn self_check() {
    let page = |dot: usize| {
        let mut rgb = vec![255; 64 * 3];
        rgb[dot * 3..dot * 3 + 3].fill(0);
        Page {
            width: 64,
            height: 1,
            rgb,
        }
    };
    let near = compare(&page(10), &page(12), 2);
    assert_eq!((near.missing, near.extra), (0, 0));
    let far = compare(&page(10), &page(13), 2);
    assert_eq!((far.missing, far.extra), (1, 1));
    assert!(far.colour > 0.0);
}

fn stream(dict: &str, content: &str) -> String {
    let n = content.len();
    format!("<< {dict} /Length {n} >>\nstream\n{content}\nendstream")
}

/// A one page document with `content` and the form `/F0`.
fn pdf(content: &str) -> Vec<u8> {
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 40 40] /Matrix [1 0 0 1 10 10]";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {SIDE} {SIDE}] \
             /Resources << /XObject << /F0 5 0 R >> >> /Contents 4 0 R >>"
        ),
        stream("", content),
        stream(form, FORM),
    ];
    let mut out = "%PDF-1.7\n".to_string();
    let mut xref = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, object) in objects.iter().enumerate() {
        xref += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
    }
    let start = out.len();
    let size = objects.len() + 1;
    out += &xref;
    out += &format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n");
    out.into_bytes()
}

fn ours(data: Vec<u8>, dpi: u32) -> Result<Page, Box<dyn Error>> {
    let never = AtomicBool::new(false);
    let mut doc = open_document(Arc::new(data), &Limits::default(), &never)?;
    let image = doc.flatten_page(1, f64::from(dpi), &never)?.image;
    let (width, height) = (image.rect.dx() as usize, image.rect.dy() as usize);
    let rgb = image
        .pix
        .chunks_exact(image.stride)
        .flat_map(|row| row[..width * 4].as_chunks::<4>().0)
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    Ok(Page { width, height, rgb })
}

/// The page as `pdftoppm` draws it, without anti-aliasing, as our scan conversion has none.
fn reference(file: &Path, dpi: u32) -> Result<Page, Box<dyn Error>> {
    let root = file.with_extension(dpi.to_string());
    let status = Command::new("pdftoppm")
        .args(["-r", &dpi.to_string(), "-aa", "no", "-aaVector", "no"])
        .args(["-cropbox", "-singlefile"])
        .args([file, root.as_path()])
        .status()?;
    if !status.success() {
        return Err(format!("pdftoppm: {status}").into());
    }
    let mut name = root.into_os_string();
    name.push(".ppm");
    ppm(&fs::read(name)?).ok_or_else(|| "pdftoppm: not a P6 image".into())
}

/// A binary PPM of depth 255.
fn ppm(data: &[u8]) -> Option<Page> {
    let mut parts = data.splitn(4, |b| *b == b'\n');
    if parts.next()? != b"P6" {
        return None;
    }
    let size = std::str::from_utf8(parts.next()?).ok()?;
    let (width, height) = size.split_once(' ')?;
    let (width, height) = (width.parse().ok()?, height.parse().ok()?);
    if parts.next()? != b"255" {
        return None;
    }
    let rgb = parts.next()?.to_vec();
    (rgb.len() == width * height * 3).then_some(Page { width, height, rgb })
}

/// Compares one fixture, prints its numbers and tells whether they are within the bounds.
fn check(dir: &Path, name: &str, content: &str, dpi: u32) -> Result<bool, Box<dyn Error>> {
    let data = pdf(content);
    let file = dir.join(format!("{name}.pdf"));
    fs::write(&file, &data)?;
    let (ours, theirs) = (ours(data, dpi)?, reference(&file, dpi)?);
    let (w, h, rw, rh) = (ours.width, ours.height, theirs.width, theirs.height);
    if (w, h) != (rw, rh) {
        println!("FAIL {name} {dpi} dpi: size {w}x{h}, reference {rw}x{rh}");
        return Ok(false);
    }
    // 2 px at 150 dpi, 1 px at the production resolutions.
    let radius = if dpi == 150 { 2 } else { 1 };
    let worst = compare(&ours, &theirs, radius);
    let (inked, reference_inked) = (ours.inked(), theirs.inked());
    // Every fixture paints: two blank pages must not pass.
    let ok = inked > 0 && worst.missing == 0 && worst.extra == 0 && worst.colour <= COLOUR;
    println!(
        "{} {name} {dpi} dpi: missing {} extra {} (radius {radius}) colour {:.1} (bound {COLOUR}) \
         ink {inked}, reference {reference_inked}",
        if ok { "ok  " } else { "FAIL" },
        worst.missing,
        worst.extra,
        worst.colour,
    );
    Ok(ok)
}

fn main() -> Result<ExitCode, Box<dyn Error>> {
    self_check();
    let dir = std::env::args_os()
        .nth(1)
        .ok_or("usage: fidelity <work-dir>")?;
    let dir = Path::new(&dir);
    fs::create_dir_all(dir)?;

    let at_150 = FIXTURES.iter().map(|&(name, content)| (name, content, 150));
    let at_production = PRODUCTION.iter().filter_map(|&(wanted, dpi)| {
        let found = FIXTURES.iter().find(|(name, _)| *name == wanted);
        found.map(|&(name, content)| (name, content, dpi))
    });
    let mut failed = 0;
    for (name, content, dpi) in at_150.chain(at_production) {
        let ok = check(dir, name, content, dpi).unwrap_or_else(|e| {
            println!("FAIL {name} {dpi} dpi: {e}");
            false
        });
        failed += usize::from(!ok);
    }
    println!("{failed} failed");
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
