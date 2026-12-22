//! Draws synthetic pages with `Document::flatten_page` and with `pdftoppm`, run as a black box,
//! and compares them per 32x32 tile. See docs/raster-fidelity.md.
//!
//! Usage: `fidelity <work-dir>`. Every fixture prints its numbers; the exit status is 1 when any
//! of them is over its bound.

use byblos::opendoc::open_document;
use byblos::stamp::{PositionedWord, TextLayer, stamp_text_layer};
use byblos::{Limits, Rect};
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
    // The images are the objects of `images`, 8x8 samples in four flat quarters unless said.
    ("image-gray", "q 120 0 0 120 12 12 cm /G8 Do Q"),
    ("image-rgb", "q 120 0 0 120 12 12 cm /RGB Do Q"),
    ("image-1bit", "q 120 0 0 120 12 12 cm /B1 Do Q"),
    ("image-stencil", "1 0 0 rg q 120 0 0 120 12 12 cm /IM Do Q"),
    ("image-indexed", "q 120 0 0 120 12 12 cm /IX Do Q"),
    ("image-4bit", "q 120 0 0 120 12 12 cm /G4 Do Q"),
    ("image-decode", "q 120 0 0 120 12 12 cm /INV Do Q"),
    ("image-soft-mask", "q 120 0 0 120 12 12 cm /SOFT Do Q"),
    ("image-colour-key", "q 120 0 0 120 12 12 cm /KEY Do Q"),
    (
        "image-inline",
        "q 120 0 0 120 12 12 cm BI /W 4 /H 4 /CS /G /BPC 8 /F /AHx \
         ID 00005050 00005050 a0a0ffff a0a0ffff> EI Q",
    ),
    ("image-quarter-turn", "q 0 120 -120 0 132 12 cm /RGB Do Q"),
    ("image-flip-x", "q -120 0 0 120 132 12 cm /RGB Do Q"),
    ("image-flip-y", "q 120 0 0 -120 12 132 cm /RGB Do Q"),
    (
        "image-turned",
        "q 77.94 45 -45 77.94 55.53 10.53 cm /RGB Do Q",
    ),
    // 240 samples on 75 pixels.
    ("image-downscaled", "q 36 0 0 36 54 54 cm /BIG Do Q"),
    ("image-flate", "q 120 0 0 120 12 12 cm /FL Do Q"),
    ("image-separation", "q 120 0 0 120 12 12 cm /SPOT Do Q"),
    ("image-lab", "q 120 0 0 120 12 12 cm /LAB Do Q"),
    (
        "image-devicen",
        "q 120 0 0 120 12 12 cm BI /W 2 /H 2 /CS /MIX /BPC 8 /F /AHx \
         ID ff00 00ff 8080 ff80> EI Q",
    ),
    // The colour spaces are those of `color_spaces`, each function type among them.
    (
        "space-exponential",
        "/TINT cs 0.2 sc 10 10 40 120 re f 0.6 sc 55 10 40 120 re f \
         1 sc 100 10 40 120 re f",
    ),
    (
        "space-sampled",
        "/RAMP cs 0.25 sc 10 10 40 120 re f 0.5 sc 55 10 40 120 re f \
         1 sc 100 10 40 120 re f",
    ),
    (
        "space-stitching",
        "/PARTS cs 0.25 sc 10 10 40 120 re f 0.5 sc 55 10 40 120 re f \
         0.75 sc 100 10 40 120 re f",
    ),
    (
        "space-calculator",
        "/MIX cs 1 0 sc 10 10 40 120 re f 0.5 0.5 sc 55 10 40 120 re f \
         0.2 1 sc 100 10 40 120 re f",
    ),
    (
        "space-indexed",
        "/INDEX cs 0 sc 10 10 40 120 re f 1 sc 55 10 40 120 re f \
         2 sc 100 10 40 120 re f",
    ),
    (
        "space-lab",
        "/LAB cs 60 40 30 sc 10 10 40 120 re f 70 -40 40 sc 55 10 40 120 re f \
         40 10 -50 sc 100 10 40 120 re f",
    ),
    (
        "space-calgray",
        "/CALGRAY cs 0.25 sc 10 10 40 120 re f 0.5 sc 55 10 40 120 re f \
         0.75 sc 100 10 40 120 re f",
    ),
    (
        "space-calrgb",
        "/CALRGB cs 0.8 0.2 0.2 sc 10 10 40 120 re f 0.2 0.8 0.2 sc 55 10 40 120 re f \
         0.4 0.4 0.9 sc 100 10 40 120 re f",
    ),
    // The fonts are those of `fonts`. The glyphs are large, so that the edges, where the two scan
    // conversions differ, are a small part of a tile.
    (
        "text-sans",
        "BT /SANS 48 Tf 12 84 Td (Ag&) Tj 0 -60 Td (Rq8) Tj ET",
    ),
    (
        "text-serif",
        "BT /SERIF 48 Tf 12 84 Td (Ag&) Tj 0 -60 Td (Rq8) Tj ET",
    ),
    // Aring, eacute and germandbls by three ways to name them.
    (
        "text-encodings",
        "BT /SANS 36 Tf 12 100 Td (\\305\\351\\337) Tj /MAC 36 Tf 0 -42 Td (\\201\\216\\247) Tj \
         /DIFF 36 Tf 0 -42 Td (abc) Tj ET",
    ),
    (
        "text-spacing",
        "BT 40 TL /SANS 36 Tf 12 108 Td 6 Tc (AB) Tj 0 Tc 12 Tw T* (A B) Tj 0 Tw \
         T* [(A) -500 (B)] TJ ET",
    ),
    (
        "text-state",
        "BT /SANS 36 Tf 12 96 Td 50 Tz (ABC) Tj 100 Tz 12 Ts (D) Tj 0 Ts 3 Tr (E) Tj 0 Tr \
         0 -48 Td 1 0 0 rg (F) Tj ET",
    ),
    (
        "text-turned",
        "BT /SERIF 48 Tf 0.866 0.5 -0.5 0.866 36 24 Tm (AbC) Tj ET",
    ),
    ("truetype-unicode", "BT /UNI 48 Tf 12 48 Td (ABC) Tj ET"),
    ("truetype-mac", "BT /ROMAN 48 Tf 12 48 Td (ABC) Tj ET"),
    ("truetype-symbol", "BT /SYM 48 Tf 12 48 Td (ABC) Tj ET"),
    // The left side bearings are not those of the outlines, which move to meet them.
    ("text-side-bearing", "BT /BEAR 48 Tf 12 48 Td (ABC) Tj ET"),
    // The other modes of text.
    (
        "text-stroke",
        "BT /SANS 84 Tf 4 w 1 j 1 Tr 12 42 Td (AB) Tj ET",
    ),
    (
        "text-fill-stroke",
        "BT /SANS 84 Tf 4 w 1 j 2 Tr 0.9 0.3 0.2 rg 0 0.4 0.8 RG 12 42 Td (AB) Tj ET",
    ),
    (
        "text-clip",
        "BT /SANS 84 Tf 7 Tr 12 42 Td (AB) Tj ET 0.9 0.3 0.2 rg 0 0 144 72 re f \
         0 0.4 0.8 rg 0 72 144 72 re f",
    ),
    // The Type 3 font is that of `drawn_font`.
    (
        "type3-shape",
        "0 0.4 0.8 rg BT /DRAWN 60 Tf 12 78 Td (AC) Tj 0 -60 Td (CA) Tj ET",
    ),
    (
        "type3-colour",
        "0 0.4 0.8 rg BT /DRAWN 60 Tf 12 78 Td (AB) Tj 0 -60 Td (BA) Tj ET",
    ),
    (
        "type3-turned",
        "BT /DRAWN 60 Tf 0.866 0.5 -0.5 0.866 48 24 Tm (AB) Tj ET",
    ),
    // The composite fonts are those of `composite_fonts`.
    (
        "cid-truetype",
        "BT /CIDT 48 Tf 12 48 Td <000100020003> Tj ET",
    ),
    ("cid-cmap", "BT /CIDC 48 Tf 12 48 Td <418100810a> Tj ET"),
    (
        "cid-vertical",
        "BT /CIDV 36 Tf 72 140 Td <000a0014001e> Tj ET",
    ),
    (
        "cid-opentype",
        "BT /CIDO 48 Tf 12 48 Td <000100020003> Tj ET",
    ),
    // Everything that is not opaque is at a half.
    (
        "alpha-fills",
        "/HALF gs 1 0 0 rg 10 10 80 80 re f 0 0 1 rg 50 50 80 80 re f",
    ),
    (
        "alpha-strokes",
        "/HALF gs 14 w 1 J 1 j 20 20 m 120 30 l 30 110 l 124 120 l S",
    ),
    (
        "alpha-image",
        "0 0 1 rg 0 0 72 144 re f /HALF gs q 120 0 0 120 12 12 cm /RGB Do Q",
    ),
    (
        "alpha-text",
        "/HALF gs BT /SANS 48 Tf 12 84 Td (Ag&) Tj 0 -60 Td (Rq8) Tj ET",
    ),
    // A bar in each blend mode over the three of /BARS, and never over bare paper.
    (
        "blend-darker",
        "/BARS Do 0.3 0.5 0.6 rg /Multiply gs 12 102 120 24 re f /Darken gs 12 72 120 24 re f \
         /ColorBurn gs 12 42 120 24 re f /Overlay gs 12 12 120 24 re f",
    ),
    (
        "blend-lighter",
        "/BARS Do 0.3 0.5 0.6 rg /Screen gs 12 102 120 24 re f /Lighten gs 12 72 120 24 re f \
         /ColorDodge gs 12 42 120 24 re f /HardLight gs 12 12 120 24 re f",
    ),
    (
        "blend-contrast",
        "/BARS Do 0.3 0.5 0.6 rg /SoftLight gs 12 102 120 24 re f \
         /Difference gs 12 72 120 24 re f /Exclusion gs 12 42 120 24 re f",
    ),
    (
        "blend-color",
        "/BARS Do 0.3 0.5 0.6 rg /Color gs 12 72 120 24 re f",
    ),
    (
        "blend-luminosity",
        "/BARS Do 0.3 0.5 0.6 rg /Luminosity gs 12 72 120 24 re f",
    ),
    ("group-half", "/BARS Do /HALF gs /PAIR Do"),
    ("group-multiply", "/BARS Do /Multiply gs /PAIR Do"),
    ("group-isolated", "/BARS Do /HALF gs /LONE Do"),
    ("group-not-isolated", "/BARS Do /HALF gs /SEES Do"),
    // The group of the masks is /STEPS.
    (
        "mask-luminosity",
        "/LUMINOUS gs 0 0.4 0.8 rg 0 0 144 144 re f",
    ),
    ("mask-transfer", "/TURNED gs 0 0.4 0.8 rg 0 0 144 144 re f"),
    ("mask-alpha", "/ALPHA gs q 120 0 0 120 12 12 cm /RGB Do Q"),
    // The patterns and the shadings are those of `patterns`. The sides of a cell are whole pixels,
    // and the edges of what is painted cross the middle of a square.
    (
        "tiling-coloured",
        "/Pattern cs /TILES scn 18 18 108 108 re f",
    ),
    (
        "tiling-uncoloured",
        "/DYED cs 0 0.4 0.8 /SHAPE scn 12 12 120 120 re f",
    ),
    (
        "tiling-stroke",
        "/Pattern CS /TILES SCN 28 w 32 32 80 80 re S",
    ),
    (
        "tiling-text",
        "/Pattern cs /TILES scn BT /SANS 84 Tf 12 42 Td (AB) Tj ET",
    ),
    (
        "shading-pattern",
        "/Pattern cs /ALONG scn 72 72 m 132 72 l 72 132 l 12 72 l 72 12 l h f",
    ),
    ("shading-function", "/PLANE sh"),
    ("shading-axial", "/AXIAL sh"),
    ("shading-radial", "/DISC sh"),
    ("shading-cone", "/CONE sh"),
    ("shading-triangles", "/TRIANGLE sh"),
    ("shading-lattice", "/LATTICE sh"),
    ("shading-coons", "/COONS sh"),
    ("shading-tensor", "/TENSOR sh"),
    // The layers are those of `layers`. The dark bars are in one that is off.
    (
        "layer-groups",
        "0.5 g /OC /SEEN BDC 10 10 50 120 re f EMC 0 g /OC /UNSEEN BDC 80 10 50 120 re f EMC",
    ),
    (
        "layer-members",
        "0.5 g /OC /EITHER BDC 10 10 50 120 re f EMC 0 g /OC /BOTH BDC 80 10 50 120 re f EMC",
    ),
    ("annot-fitted", "0.5 g 10 10 30 30 re f"),
    ("annot-turned", "0.5 g 10 10 60 30 re f"),
    ("annot-states", "0.5 g 64 64 16 16 re f"),
];

/// The annotations of the fixtures that have any. Object 5 is the form `/F0`, and 7 is `/TURN`.
const ANNOTATIONS: &[(&str, &str)] = &[
    (
        "annot-fitted",
        "<< /Type /Annot /Subtype /Stamp /F 4 /Rect [20 60 130 120] /AP << /N 5 0 R >> >>",
    ),
    (
        "annot-turned",
        "<< /Type /Annot /Subtype /Stamp /F 4 /Rect [90 20 30 130] /AP << /N 7 0 R >> >>",
    ),
    // One in each of two states, one that is hidden and a link that has no border.
    (
        "annot-states",
        "<< /Type /Annot /Subtype /Stamp /F 4 /Rect [10 80 60 130] /AS /On \
         /AP << /N << /On 5 0 R /Off 7 0 R >> >> >> \
         << /Type /Annot /Subtype /Widget /FT /Btn /T (b) /F 4 /Rect [80 80 130 130] /AS /Off \
         /AP << /N << /On 5 0 R >> >> >> \
         << /Type /Annot /Subtype /Stamp /F 6 /Rect [10 10 60 60] /AP << /N 5 0 R >> >> \
         << /Type /Annot /Subtype /Link /Rect [80 10 130 60] /Border [0 0 0] >>",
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

/// The samples of a square image in four quarters, each row padded to a byte. `value` gets the
/// quarter (0 1 over 2 3) and the component.
fn pack(side: usize, bits: usize, n: usize, value: impl Fn(usize, usize) -> u8) -> Vec<u8> {
    let row = (side * n * bits).div_ceil(8);
    let mut out = vec![0; row * side];
    for y in 0..side {
        for i in 0..side * n {
            let quarter = i / n * 2 / side + y * 2 / side * 2;
            out[y * row + i * bits / 8] |= value(quarter, i % n) << (8 - bits - i * bits % 8);
        }
    }
    out
}

/// A zlib stream of one stored block.
fn zlib(data: &[u8]) -> Vec<u8> {
    let n = u16::try_from(data.len()).expect("one stored block");
    let (mut a, mut b) = (1, 0);
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    let mut out = vec![0x78, 0x01, 0x01];
    out.extend(n.to_le_bytes());
    out.extend((!n).to_le_bytes());
    out.extend(data);
    out.extend(((b << 16) | a).to_be_bytes());
    out
}

fn hex(data: &[u8]) -> String {
    let mut hex = String::new();
    for byte in data {
        hex += &format!("{byte:02x}");
    }
    hex.push('>');
    hex
}

fn words(values: &[i16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// A glyph of one contour whose points are on the curve when `on` says so for their place.
fn contour(points: &[(i16, i16)], on: impl Fn(usize) -> bool) -> Vec<u8> {
    let least = |v: Vec<i16>| v.into_iter().min().unwrap_or(0);
    let most = |v: Vec<i16>| v.into_iter().max().unwrap_or(0);
    let x: Vec<i16> = points.iter().map(|p| p.0).collect();
    let y: Vec<i16> = points.iter().map(|p| p.1).collect();
    let mut out = words(&[1, least(x.clone()), least(y.clone())]);
    out.extend(words(&[most(x.clone()), most(y.clone())]));
    out.extend(words(&[points.len() as i16 - 1, 0]));
    out.extend((0..points.len()).map(|i| u8::from(on(i))));
    for axis in [x, y] {
        let mut last = 0;
        for v in axis {
            out.extend(words(&[v - last]));
            last = v;
        }
    }
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

/// The tables `head` and `hhea` of a program of 1000 units per em and four glyphs.
fn headers() -> [Vec<u8>; 2] {
    let mut head = words(&[1, 0, 1, 0, 0, 0, 0x5f0f, 0x3cf5, 1, 1000]);
    head.extend([0; 16]);
    head.extend(words(&[0, 0, 700, 700, 0, 8, 2, 0, 0]));
    let mut hhea = words(&[1, 0, 800, -200, 0, 800, 0, 0, 700, 1]);
    hhea.extend([0; 14]);
    hhea.extend(words(&[4]));
    [head, hhea]
}

/// A program that starts with `version` and has the tables `tables`, sorted by tag.
fn sfnt(version: [u8; 4], tables: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let n = tables.len();
    let log = n.ilog2();
    let range = 16 << log;
    let mut out = version.to_vec();
    out.extend(words(&[n as i16, range, log as i16, 16 * n as i16 - range]));
    let mut data = Vec::new();
    for (tag, table) in tables {
        out.extend(tag.as_bytes());
        out.extend([0; 4]);
        out.extend(((12 + n * 16 + data.len()) as u32).to_be_bytes());
        out.extend((table.len() as u32).to_be_bytes());
        data.extend(table);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    out.extend(data);
    out
}

/// A TrueType program with an L, a disc and the two together for the codes A, B and C, in the
/// `cmap` subtable of `platform` and `encoding`. `bearings` are the left side bearings.
fn truetype(platform: i16, encoding: i16, bearings: [i16; 3]) -> Vec<u8> {
    let l = [
        (100, 0),
        (100, 700),
        (300, 700),
        (300, 200),
        (600, 200),
        (600, 0),
    ];
    let disc = [
        (350, 0),
        (0, 0),
        (0, 350),
        (0, 700),
        (350, 700),
        (700, 700),
        (700, 350),
        (700, 0),
    ];
    // Offsets in words, and the disc at half its size.
    let mut both = words(&[-1, 100, 0, 650, 700]);
    both.extend(words(&[0x23, 1, 0, 0, 0x0b, 2, 300, 300, 0x2000]));
    both.extend([0; 4]);
    let glyphs = [contour(&l, |_| true), contour(&disc, |i| i % 2 == 0), both];

    let mut loca = words(&[0, 0]);
    let mut glyf = Vec::new();
    let mut hmtx = words(&[800, 0]);
    for (glyph, bearing) in glyphs.iter().zip(bearings) {
        glyf.extend(glyph);
        loca.extend(words(&[(glyf.len() / 2) as i16]));
        hmtx.extend(words(&[800, bearing]));
    }
    let [head, hhea] = headers();
    let mut maxp = words(&[1, 0, 4, 8, 1, 14, 2, 2]);
    maxp.extend([0; 12]);
    maxp.extend(words(&[2, 1]));
    let mut post = words(&[3, 0]);
    post.extend([0; 28]);

    let mut cmap = words(&[0, 1, platform, encoding, 0, 12]);
    if platform == 1 {
        cmap.extend(words(&[0, 262, 0]));
        let mut ids = [0; 256];
        ids[65..68].copy_from_slice(&[1, 2, 3]);
        cmap.extend(ids);
    } else {
        // One segment, at 0xf000 in a symbol font, and the one that ends the table.
        let first: u16 = if encoding == 0 { 0xf041 } else { 0x41 };
        let first = first as i16;
        cmap.extend(words(&[4, 32, 0, 4, 4, 1, 0, first + 2, -1, 0]));
        cmap.extend(words(&[first, -1, 1_i16.wrapping_sub(first), 1, 0, 0]));
    }

    let tables = [
        ("cmap", cmap),
        ("glyf", glyf),
        ("head", head),
        ("hhea", hhea),
        ("hmtx", hmtx),
        ("loca", loca),
        ("maxp", maxp),
        ("post", post),
    ];
    sfnt([0, 1, 0, 0], &tables)
}

/// An INDEX of a CFF program.
fn index(items: &[Vec<u8>]) -> Vec<u8> {
    let mut end = 1;
    let mut out = words(&[items.len() as i16]);
    // The size of an offset.
    out.push(2);
    out.extend(words(&[end]));
    for item in items {
        end += item.len() as i16;
        out.extend(words(&[end]));
    }
    out.extend(items.concat());
    out
}

/// A number of a DICT, always five bytes long.
fn long(v: usize) -> Vec<u8> {
    let mut out = vec![29];
    out.extend((v as u32).to_be_bytes());
    out
}

/// A Type 2 charstring: the operands and the operator of each step.
fn charstring(steps: &[(&[i16], u8)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (operands, operator) in steps {
        for v in *operands {
            out.push(28);
            out.extend(v.to_be_bytes());
        }
        out.push(*operator);
    }
    out
}

/// A CID-keyed CFF program with an L, a disc and a triangle for the three CIDs `cids`. The first
/// two are each the first subroutine of a font DICT.
fn cid_cff(cids: [u8; 3]) -> Vec<u8> {
    // The operators are rlineto 5, vlineto 7, rrcurveto 8, callsubr 10, return 11, endchar 14 and
    // rmoveto 21.
    let l: &[i16] = &[700, 200, -500, 300, -200];
    let l = charstring(&[(&[100, 0], 21), (l, 7), (&[], 11)]);
    let quarters = [
        [0, 193, 157, 157, 193, 0],
        [193, 0, 157, -157, 0, -193],
        [0, -193, -157, -157, -193, 0],
        [-193, 0, -157, 157, 0, 193],
    ];
    let disc = charstring(&[(&[0, 350], 21), (&quarters.concat(), 8), (&[], 11)]);
    let called = charstring(&[(&[-107], 10), (&[], 14)]);
    let triangle: &[i16] = &[500, 0, -250, 700];
    let triangle = charstring(&[(&[100, 0], 21), (triangle, 5), (&[], 14)]);
    let glyphs = index(&[vec![14], called.clone(), called, triangle]);
    let strings = index(&[b"Adobe".to_vec(), b"Identity".to_vec()]);

    let top = |places: [usize; 4]| {
        let [charset, select, array, glyphs] = places.map(long);
        let ros = [long(391), long(392), long(0), vec![12, 30]];
        let bbox = [long(0), long(0), long(700), long(700), vec![5]];
        let cid = [array, vec![12, 36], select, vec![12, 37]];
        let rest = [charset, vec![15], glyphs, vec![17]];
        let all = [ros.concat(), bbox.concat(), cid.concat(), rest.concat()];
        index(&[all.concat()])
    };
    // The size and the place of a Private DICT, which has only the place of its subroutines.
    let dict = |private: usize| [long(6), long(private), vec![18]].concat();
    let private = |subr| [long(6), vec![19], index(&[subr])].concat();
    let (l, disc) = (private(l), private(disc));

    let mut out = vec![1, 0, 4, 2];
    out.extend(index(&[b"CID".to_vec()]));
    let charset = out.len() + top([0; 4]).len() + strings.len() + 2;
    let select = charset + 7;
    let charstrings = select + 5;
    let array = charstrings + glyphs.len();
    let first = array + index(&[dict(0), dict(0)]).len();
    out.extend(top([charset, select, array, charstrings]));
    out.extend(strings);
    // No global subroutines.
    out.extend([0, 0]);
    let [a, b, c] = cids;
    out.extend([0, 0, a, 0, b, 0, c]);
    out.extend([0, 0, 0, 1, 0]);
    out.extend(glyphs);
    out.extend(index(&[dict(first), dict(first + l.len())]));
    out.extend(l);
    out.extend(disc);
    out
}

/// The program of [`cid_cff`] in an OpenType program. Its CIDs are its glyph indices: the
/// reference renderer takes a CID for a glyph index here, whatever the charset says.
fn opentype() -> Vec<u8> {
    let [head, hhea] = headers();
    // A font engine may refuse a program without these two: the segment that ends a Unicode
    // `cmap`, and a `post` without names.
    let cmap = words(&[0, 1, 3, 1, 0, 12, 4, 24, 0, 2, 2, 0, 0, -1, 0, -1, 1, 0]);
    let mut post = words(&[3, 0]);
    post.extend([0; 28]);
    let tables = [
        ("CFF ", cid_cff([1, 2, 3])),
        ("cmap", cmap),
        ("head", head),
        ("hhea", hhea),
        ("hmtx", words(&[800, 0].repeat(4))),
        ("maxp", words(&[0, 0x5000, 4])),
        ("post", post),
    ];
    sfnt(*b"OTTO", &tables)
}

/// The fonts every fixture can use, by name: the entries of the font dictionary, the flags and key
/// of its descriptor, and its program.
fn fonts() -> Vec<(&'static str, String, &'static str, Vec<u8>)> {
    const SANS: &[u8] = include_bytes!("../src/render/fonts/FoxitSans.cff");
    const SERIF: &[u8] = include_bytes!("../src/render/fonts/FoxitSerif.cff");
    const CFF: &str = "/Flags 32 /FontFile3";
    let type1 = |encoding: &str| format!("/Subtype /Type1 /Encoding {encoding}");
    let named = "/Subtype /TrueType /Encoding /WinAnsiEncoding".to_string();
    let coded = "/Subtype /TrueType".to_string();
    let differences = "<< /Differences [97 /Aring /eacute /germandbls] >>";
    let own = [100, 0, 100];
    vec![
        ("SANS", type1("/WinAnsiEncoding"), CFF, SANS.to_vec()),
        ("SERIF", type1("/WinAnsiEncoding"), CFF, SERIF.to_vec()),
        ("MAC", type1("/MacRomanEncoding"), CFF, SANS.to_vec()),
        ("DIFF", type1(differences), CFF, SANS.to_vec()),
        (
            "UNI",
            named.clone(),
            "/Flags 32 /FontFile2",
            truetype(3, 1, own),
        ),
        ("ROMAN", named, "/Flags 32 /FontFile2", truetype(1, 0, own)),
        (
            "SYM",
            coded.clone(),
            "/Flags 4 /FontFile2",
            truetype(3, 0, own),
        ),
        (
            "BEAR",
            coded,
            "/Flags 4 /FontFile2",
            truetype(3, 0, [0, 50, 0]),
        ),
    ]
}

/// The descriptor of the font `name`: `entries` ends with the key of the program, object `program`.
fn font_descriptor(name: &str, entries: &str, program: usize) -> String {
    format!(
        "<< /Type /FontDescriptor /FontName /{name} /FontBBox [-200 -300 1200 1000] \
         /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 \
         {entries} {program} 0 R >>"
    )
}

/// The composite fonts every fixture can use: their entries of the font resources, and their
/// objects from number `first`.
fn composite_fonts(first: usize) -> (String, Vec<String>) {
    const CFF: &str = "/Subtype /CIDFontType0C";
    const OPEN: &str = "/Subtype /OpenType";
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
                /CMapName /X def /CMapType 1 def /WMode 0 def\n\
                2 begincodespacerange <00> <7f> <8100> <81ff> endcodespacerange\n\
                1 begincidchar <41> 10 endcidchar\n\
                1 begincidrange <8100> <811f> 20 endcidrange\n\
                endcmap end end";
    let glyphs = hex(&words(&[0, 3, 2, 1]));
    let mut objects = vec![
        stream("/Type /CMap /CMapName /X", cmap),
        stream("/Filter /ASCIIHexDecode", &glyphs),
    ];
    let coded = format!("{first} 0 R");
    let coded = coded.as_str();
    let mapped = format!("/Subtype /CIDFontType2 /CIDToGIDMap {} 0 R", first + 1);
    let keyed = "/Subtype /CIDFontType0 /W [20 [800]]".to_string();
    let down = format!("{keyed} /DW2 [800 -750] /W2 [20 [-650 350 700]]");
    let flat = "/Identity-H";
    let outlines = truetype(3, 1, [100, 0, 100]);
    let fonts = [
        ("CIDT", flat, mapped, "/FontFile2", "", outlines),
        (
            "CIDC",
            coded,
            keyed.clone(),
            "/FontFile3",
            CFF,
            cid_cff([10, 20, 30]),
        ),
        (
            "CIDV",
            "/Identity-V",
            down,
            "/FontFile3",
            CFF,
            cid_cff([10, 20, 30]),
        ),
        ("CIDO", flat, keyed, "/FontFile3", OPEN, opentype()),
    ];
    let mut names = String::new();
    for (name, encoding, cid, key, kind, program) in fonts {
        let n = first + objects.len();
        names += &format!(" /{name} {n} 0 R");
        objects.push(format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding {encoding} \
             /DescendantFonts [{} 0 R] >>",
            n + 1
        ));
        objects.push(format!(
            "<< /Type /Font /BaseFont /{name} {cid} /DW 700 /FontDescriptor {} 0 R \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>",
            n + 2
        ));
        objects.push(font_descriptor(name, &format!("/Flags 4 {key}"), n + 3));
        let dict = format!("/Filter /ASCIIHexDecode {kind}");
        objects.push(stream(&dict, &hex(&program)));
    }
    (names, objects)
}

/// From white to a blue.
const TINT: &str = "[/Separation /Spot /DeviceRGB \
                    << /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [0 0.4 0.8] /N 1 >>]";

const LAB: &str = "[/Lab << /WhitePoint [0.9642 1 0.8249] /Range [-128 127 -128 127] >>]";

/// The entries of the `/ColorSpace` resources, and the functions they refer to. The first is
/// object `first`.
fn color_spaces(first: usize) -> (String, [String; 2]) {
    let mix = first + 1;
    // The gammas and primaries of the calibrated spaces are close to those of sRGB, because not
    // every renderer looks at them.
    let spaces = format!(
        "/DYED [/Pattern /DeviceRGB] /TINT {TINT} /LAB {LAB} \
         /RAMP [/Separation /Spot /DeviceRGB {first} 0 R] \
         /MIX [/DeviceN [/A /B] /DeviceRGB {mix} 0 R] \
         /PARTS [/Separation /Spot /DeviceGray << /FunctionType 3 /Domain [0 1] /Functions \
         [<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0.5] /N 1 >> \
         << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [0.8] /N 2 >>] \
         /Bounds [0.5] /Encode [0 1 1 0] >>] \
         /INDEX [/Indexed /DeviceRGB 2 <ff0000 00a000 0000ff>] \
         /CALGRAY [/CalGray << /WhitePoint [0.9505 1 1.089] /Gamma 2.2 >>] \
         /CALRGB [/CalRGB << /WhitePoint [0.9505 1 1.089] /Gamma [2.2 2.2 2.2] \
         /Matrix [0.4124 0.2126 0.0193 0.3576 0.7152 0.1192 0.1805 0.0722 0.9505] >>]"
    );
    let ramp = stream(
        "/FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1] /Size [3] /BitsPerSample 8 \
         /Filter /ASCIIHexDecode",
        "ffffff ff8000 800000>",
    );
    // From a and b to 1 - a, (1 - a) (1 - b) and 1 - b.
    let mix = stream(
        "/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1]",
        "{ 1 exch sub exch 1 exch sub dup 2 index mul 3 -1 roll }",
    );
    (spaces, [ramp, mix])
}

/// The shadings and the patterns every fixture can use: the entries of their resources, and their
/// objects from number `first`. Object `mix` is a function of two inputs.
fn patterns(first: usize, mix: usize) -> (String, String, Vec<String>) {
    const WAY: &str = "/ColorSpace /DeviceRGB /Function << /FunctionType 2 /Domain [0 1] \
                       /C0 [0.9 0.3 0.2] /C1 [0 0.4 0.8] /N 1 >>";
    const MESH: &str = "/BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 \
                        /Decode [0 255 0 255 0 1] /Filter /ASCIIHexDecode";
    // Two squares, with the paper between them.
    const TILE: &str = "0.9 0.3 0.2 rg 0 0 12 12 re f 0.2 0.6 0.9 rg 12 12 12 12 re f";
    // A flag, and the sides of a patch, which bend a little.
    const SIDES: &str = "00 0c0c 1e32 0c5a 0c84 3278 5a8c 8484 785a 8a32 840c 5a18 3206";
    let plain = |entries: &str| format!("<< {WAY} {entries} >>");
    let mesh = |entries: &str, data: &str| {
        let dict = format!("{WAY} {MESH} {entries}");
        stream(&dict, data)
    };
    let cell = |entries: &str, content: &str| {
        let dict = format!(
            "/PatternType 1 /TilingType 1 /BBox [0 0 24 24] /XStep 24 /YStep 24 \
             /Resources << >> {entries}"
        );
        stream(&dict, content)
    };
    let plane = format!(
        "<< /ShadingType 1 /ColorSpace /DeviceRGB /Function {mix} 0 R \
         /Domain [0.2 1 0.2 1] /Matrix [150 0 0 150 -18 -18] >>"
    );
    let axial = plain("/ShadingType 2 /Coords [30 30 114 72] /Extend [true true]");
    let disc = plain("/ShadingType 3 /Coords [60 60 12 72 72 54] /Extend [true false]");
    let cone = plain("/ShadingType 3 /Coords [30 30 10 102 102 36]");
    let triangle = mesh("/ShadingType 4", "00 0c0c 00 00 840c 80 00 4884 ff>");
    let lattice = mesh(
        "/ShadingType 5 /VerticesPerRow 3",
        "0c0c 00 4818 80 840c ff 0c84 ff 4878 80 8484 00>",
    );
    let coons = mesh("/ShadingType 6", &format!("{SIDES} 00 80 ff 80>"));
    let tensor = mesh(
        "/ShadingType 7",
        &format!("{SIDES} 3232 325a 5a5a 5a32 00 80 ff 80>"),
    );
    let shadings = [
        ("AXIAL", axial),
        ("PLANE", plane),
        ("DISC", disc),
        ("CONE", cone),
        ("TRIANGLE", triangle),
        ("LATTICE", lattice),
        ("COONS", coons),
        ("TENSOR", tensor),
    ];
    let patterns = [
        ("TILES", cell("/PaintType 1", TILE)),
        ("SHAPE", cell("/PaintType 2", "4 4 16 16 re f")),
        // Of /AXIAL.
        (
            "ALONG",
            format!("<< /PatternType 2 /Shading {first} 0 R >>"),
        ),
    ];

    let mut objects = Vec::new();
    let mut shading_names = String::new();
    for (name, object) in shadings {
        shading_names += &format!(" /{name} {} 0 R", first + objects.len());
        objects.push(object);
    }
    let mut pattern_names = String::new();
    for (name, object) in patterns {
        pattern_names += &format!(" /{name} {} 0 R", first + objects.len());
        objects.push(object);
    }
    (shading_names, pattern_names, objects)
}

/// The Type 3 font every fixture can use, `/DRAWN`: its entry of the font resources, and its
/// objects from number `first`. `A` and `C`, a stencil, have the colour of the text and `B` has its
/// own.
fn drawn_font(first: usize) -> (String, Vec<String>) {
    let [a, b, c] = [first + 1, first + 2, first + 3];
    let font = format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 60 70] /FontMatrix [0.01 0 0 0.01 0 0] \
         /Encoding << /Type /Encoding /Differences [65 /a /b /c] >> /FirstChar 65 /LastChar 67 \
         /Widths [70 70 70] /CharProcs << /a {a} 0 R /b {b} 0 R /c {c} 0 R >> /Resources << >> >>"
    );
    let ring = "70 0 0 0 60 70 d1 0 0 60 70 re 15 15 30 40 re f*";
    let bars = "70 0 d0 0.9 0.3 0.2 rg 0 0 60 35 re f 0.2 0.6 0.9 rg 0 35 60 35 re f";
    let checks = "70 0 0 0 60 60 d1 60 0 0 60 0 0 cm \
                  BI /W 2 /H 2 /IM true /BPC 1 /F /AHx ID 4080> EI";
    let mut objects = vec![font];
    objects.extend([ring, bars, checks].map(|glyph| stream("", glyph)));
    (format!(" /DRAWN {first} 0 R"), objects)
}

/// The layers every fixture can use: the entry of the catalog, those of the `/Properties`
/// resources, and their objects from number `first`.
fn layers(first: usize) -> (String, String, [String; 4]) {
    let [seen, unseen, either, both] = [first, first + 1, first + 2, first + 3];
    let groups = format!("{seen} 0 R {unseen} 0 R");
    let group = |name: &str| format!("<< /Type /OCG /Name ({name}) >>");
    let members = |policy: &str| format!("<< /Type /OCMD /OCGs [{groups}] /P /{policy} >>");
    let catalog = format!("/OCProperties << /OCGs [{groups}] /D << /OFF [{unseen} 0 R] >> >>");
    let names =
        format!("/SEEN {seen} 0 R /UNSEEN {unseen} 0 R /EITHER {either} 0 R /BOTH {both} 0 R");
    let objects = [
        group("seen"),
        group("unseen"),
        members("AnyOn"),
        members("AllOn"),
    ];
    (catalog, names, objects)
}

/// The graphics states every fixture can use: a half, each blend mode by its name and the soft
/// masks, whose group is object `group`.
fn graphics_states(group: usize) -> String {
    const MODES: &str = "Multiply Screen Overlay Darken Lighten ColorDodge ColorBurn HardLight \
                         SoftLight Difference Exclusion Hue Saturation Color Luminosity";
    let mut states = "/HALF << /ca 0.5 /CA 0.5 >>".to_string();
    for mode in MODES.split_whitespace() {
        states += &format!(" /{mode} << /BM /{mode} >>");
    }
    let invert = "/TR << /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>";
    for (name, kind, entries) in [
        ("LUMINOUS", "Luminosity", "/BC [0.25 0.25 0.25]"),
        ("TURNED", "Luminosity", invert),
        ("ALPHA", "Alpha", ""),
    ] {
        let mask = format!("<< /S /{kind} /G {group} 0 R {entries} >>");
        states += &format!(" /{name} << /SMask {mask} >>");
    }
    states
}

/// A form of the whole page: a transparency group when `group` has its entries.
fn page_form(group: &str, content: &str) -> String {
    let group = match group {
        "" => String::new(),
        entries => format!("/Group << /S /Transparency /CS /DeviceRGB {entries} >>"),
    };
    let dict = format!(
        "/Type /XObject /Subtype /Form /BBox [0 0 {SIDE} {SIDE}] {group} \
         /Resources << /ExtGState << /HALF << /ca 0.5 /CA 0.5 >> \
         /Multiply << /BM /Multiply >> >> >>"
    );
    stream(&dict, content)
}

/// An image XObject of `side` by `side`, its data in ASCIIHex before any of `filters`.
fn image(side: usize, filters: &str, dict: &str, data: &[u8]) -> String {
    let dict = format!(
        "/Type /XObject /Subtype /Image /Width {side} /Height {side} \
         /Filter [/ASCIIHexDecode {filters}] {dict}"
    );
    stream(&dict, &hex(data))
}

/// The images and forms every fixture can draw, by name. The first is object 6, the next 7, and so
/// on.
fn images() -> Vec<(&'static str, String)> {
    const GRAY: &str = "/ColorSpace /DeviceGray /BitsPerComponent 8";
    const RGB: &str = "/ColorSpace /DeviceRGB /BitsPerComponent 8";
    const MULTIPLY: &str = "/Multiply gs 0.3 0.5 0.6 rg 24 24 96 96 re f";
    let gray = pack(8, 8, 1, |q, _| [0, 80, 160, 255][q]);
    // Red, green, blue and white.
    let rgb = pack(8, 8, 3, |q, c| if q == 3 || q == c { 255 } else { 0 });
    let bilevel = pack(8, 1, 1, |q, _| [0, 1, 1, 0][q]);
    let alpha = pack(8, 8, 1, |q, _| [255, 160, 80, 0][q]);
    let blue = pack(8, 8, 3, |_, c| if c == 2 { 255 } else { 0 });
    let index = pack(8, 8, 1, |q, _| [0, 1, 2, 3][q]);
    let four = pack(8, 4, 1, |q, _| [0, 5, 10, 15][q]);
    // Three colours of L*, a* and b*, and white.
    let colors = [
        [153, 168, 158],
        [178, 88, 168],
        [102, 138, 78],
        [255, 128, 128],
    ];
    let lab = pack(8, 8, 3, |q, c| colors[q][c]);
    let big = pack(240, 8, 1, |q, _| [0, 80, 160, 255][q]);
    vec![
        // The soft mask of /SOFT, which names it by its number.
        ("SM", image(8, "", GRAY, &alpha)),
        // A form too, whose left end is at the bottom: the appearance of an annotation.
        (
            "TURN",
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 40 20] /Matrix [0 1 -1 0 0 0]",
                FORM,
            ),
        ),
        ("G8", image(8, "", GRAY, &gray)),
        ("RGB", image(8, "", RGB, &rgb)),
        (
            "B1",
            image(
                8,
                "",
                "/ColorSpace /DeviceGray /BitsPerComponent 1",
                &bilevel,
            ),
        ),
        ("IM", image(8, "", "/ImageMask true", &bilevel)),
        (
            "IX",
            image(
                8,
                "",
                "/ColorSpace [/Indexed /DeviceRGB 3 <ff0000 00ff00 0000ff ffffff>] \
                 /BitsPerComponent 8",
                &index,
            ),
        ),
        (
            "G4",
            image(8, "", "/ColorSpace /DeviceGray /BitsPerComponent 4", &four),
        ),
        ("INV", image(8, "", &format!("{GRAY} /Decode [1 0]"), &gray)),
        ("SOFT", image(8, "", &format!("{RGB} /SMask 6 0 R"), &blue)),
        // Green is not painted.
        (
            "KEY",
            image(8, "", &format!("{RGB} /Mask [0 0 255 255 0 0]"), &rgb),
        ),
        ("BIG", image(240, "", GRAY, &big)),
        ("FL", image(8, "/FlateDecode", RGB, &zlib(&rgb))),
        (
            "SPOT",
            image(
                8,
                "",
                &format!("/ColorSpace {TINT} /BitsPerComponent 8"),
                &gray,
            ),
        ),
        (
            "LAB",
            image(
                8,
                "",
                &format!("/ColorSpace {LAB} /BitsPerComponent 8"),
                &lab,
            ),
        ),
        (
            "BARS",
            page_form(
                "",
                "0.9 0.3 0.2 rg 12 12 40 120 re f 0.2 0.6 0.9 rg 52 12 40 120 re f \
                 0.5 g 92 12 40 120 re f",
            ),
        ),
        (
            "PAIR",
            page_form(
                "/I false",
                "0 g 24 24 60 60 re f 0.9 0 0 rg 60 60 60 60 re f",
            ),
        ),
        ("LONE", page_form("/I true", MULTIPLY)),
        ("SEES", page_form("/I false", MULTIPLY)),
        (
            "STEPS",
            page_form(
                "/I true",
                "1 g 10 10 40 120 re f 0.7 g 55 10 40 120 re f /HALF gs 1 g 100 10 40 120 re f",
            ),
        ),
    ]
}

/// A one page document with `content`, the annotations `annots`, the form `/F0`, the images of
/// `images`, the fonts of `fonts`, `composite_fonts` and `drawn_font`, the spaces of
/// `color_spaces`, the shadings and patterns of `patterns` and the layers of `layers`.
fn pdf(content: &str, annots: &str) -> Vec<u8> {
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 40 40] /Matrix [1 0 0 1 10 10]";
    let images = images();
    let mut resources = "/F0 5 0 R".to_string();
    for (i, (name, _)) in images.iter().enumerate() {
        resources += &format!(" /{name} {} 0 R", i + 6);
    }
    // Each font is three objects: itself, its descriptor and its program.
    let mut font_objects = Vec::new();
    let mut font_names = String::new();
    for (name, entries, descriptor, program) in fonts() {
        let first = 6 + images.len() + font_objects.len();
        font_names += &format!(" /{name} {first} 0 R");
        // Both take these widths, whatever the program says.
        let widths = "700 ".repeat(224);
        font_objects.push(format!(
            "<< /Type /Font /BaseFont /{name} {entries} /FirstChar 32 /LastChar 255 \
             /Widths [{widths}] /FontDescriptor {} 0 R >>",
            first + 1
        ));
        font_objects.push(font_descriptor(name, descriptor, first + 2));
        let data = hex(&program);
        let kind = if descriptor.ends_with("FontFile3") {
            "/Subtype /Type1C".to_string()
        } else {
            format!("/Length1 {}", program.len())
        };
        let dict = format!("/Filter /ASCIIHexDecode {kind}");
        font_objects.push(stream(&dict, &data));
    }
    let (names, composite) = composite_fonts(6 + images.len() + font_objects.len());
    font_names += &names;
    font_objects.extend(composite);
    let (names, drawn) = drawn_font(6 + images.len() + font_objects.len());
    font_names += &names;
    font_objects.extend(drawn);
    let first = 6 + images.len() + font_objects.len();
    let (spaces, functions) = color_spaces(first);
    let (shadings, tilings, pattern_objects) = patterns(first + functions.len(), first + 1);
    let (catalog, properties, groups) = layers(first + functions.len() + pattern_objects.len());
    let steps = images.iter().position(|(name, _)| *name == "STEPS");
    let states = graphics_states(6 + steps.expect("the group of the masks"));
    let mut objects = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {SIDE} {SIDE}] /Annots [{annots}] \
             /Resources << /XObject << {resources} >> /Font << {font_names} >> \
             /ExtGState << {states} >> /ColorSpace << {spaces} >> \
             /Shading << {shadings} >> /Pattern << {tilings} >> \
             /Properties << {properties} >> >> /Contents 4 0 R >>"
        ),
        stream("", content),
        stream(form, FORM),
    ];
    objects.extend(images.into_iter().map(|(_, object)| object));
    objects.extend(font_objects);
    objects.extend(functions);
    objects.extend(pattern_objects);
    objects.extend(groups);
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
    let annots = ANNOTATIONS.iter().find(|a| a.0 == name);
    let annots = annots.map_or("", |a| a.1);
    let data = pdf(content, annots);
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

/// Stamps words outside ASCII on a blank page and reads them back with `pdftotext`.
fn text_layer(dir: &Path) -> Result<bool, Box<dyn Error>> {
    // Top to bottom, the order they are read in. The last is Hebrew.
    let texts = [
        "caf\u{e9}",
        "\u{3a9}\u{2260}",
        "\u{65e5}\u{672c}\u{8a9e}",
        "\u{1f600}a\u{1d4b3}",
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
    ];
    let words = texts
        .iter()
        .zip(0i64..)
        .map(|(text, i)| PositionedWord {
            text: text.to_string(),
            bounds: Rect::new(12, 120 - 24 * i, 108, 132 - 24 * i),
        })
        .collect();
    let layer = TextLayer { pages: vec![words] };
    let cancel = AtomicBool::new(false);
    let data = stamp_text_layer(&pdf("", ""), &layer, None, &Limits::default(), &cancel)?;
    let file = dir.join("text-layer.pdf");
    fs::write(&file, data)?;
    let out = Command::new("pdftotext")
        .args(["-enc", "UTF-8"])
        .arg(&file)
        .arg("-")
        .output()?;
    if !out.status.success() {
        return Err(format!("pdftotext: {}", out.status).into());
    }
    // pdftotext brackets right-to-left runs in directional controls.
    let text: String = String::from_utf8(out.stdout)?
        .chars()
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'))
        .collect();
    let got: Vec<&str> = text.split_whitespace().collect();
    let ok = got == texts;
    println!(
        "{} text-layer: {got:?}, want {texts:?}",
        if ok { "ok  " } else { "FAIL" }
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
    let ok = text_layer(dir).unwrap_or_else(|e| {
        println!("FAIL text-layer: {e}");
        false
    });
    failed += usize::from(!ok);
    println!("{failed} failed");
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
