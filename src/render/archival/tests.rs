//! Every document is built here, one feature or one refusal each. At 72 dpi one pixel is one
//! point and device row 0 is the top of the 200 x 100 page.

use super::*;
use crate::opendoc::open_document;
use crate::pdfdoc::tests::{stream_obj, strict_pdf};

mod alpha;
mod annots;
mod colors;
mod groups;
mod images;
mod layers;
mod patterns;
mod shadings;
mod type3;

const BLACK: [u8; 3] = [0, 0, 0];
const WHITE: [u8; 3] = [255, 255, 255];

/// A document of one page: `page` extends the page dictionary, `content` is object 4 and `extra`
/// are the objects from 5.
pub(super) fn pdf(page: &str, content: &str, extra: &[Vec<u8>]) -> Vec<u8> {
    let mut objs = vec![stream_obj("", content.as_bytes())];
    objs.extend_from_slice(extra);
    strict_pdf(&format!("/Contents 4 0 R {page}"), &objs)
}

pub(super) fn flatten_with(data: Vec<u8>, dpi: f64, lim: &Limits) -> Result<Flat> {
    let never = AtomicBool::new(false);
    open_document(Arc::new(data), lim, &never)?.flatten_page(1, dpi, &never)
}

pub(super) fn try_flat(page: &str, content: &str, extra: &[Vec<u8>]) -> Result<Flat> {
    flatten_with(pdf(page, content, extra), 72.0, &Limits::default())
}

fn flat(content: &str) -> Flat {
    try_flat("", content, &[]).unwrap_or_else(|e| panic!("{content}: {e}"))
}

/// The error for a page that is refused for `what`.
pub(super) fn refused(what: &'static str) -> Result<Flat> {
    Err(Error::Unrenderable { page: 1, what })
}

fn rgb(f: &Flat, x: i64, y: i64) -> [u8; 3] {
    let p = f.image.pixel(x, y).unwrap();
    assert_eq!(p[3], 255, "opaque at {x},{y}");
    [p[0], p[1], p[2]]
}

/// Asserts that the pixels `ink` names, as columns and rows, are black and all others white.
pub(super) fn assert_ink(f: &Flat, name: &str, ink: impl Fn(i64, i64) -> bool) {
    for y in 0..f.image.rect.dy() {
        for x in 0..f.image.rect.dx() {
            let want = if ink(x, y) { BLACK } else { WHITE };
            assert_eq!(rgb(f, x, y), want, "{name}: pixel {x},{y}");
        }
    }
}

#[test]
fn a_fill_marks_every_pixel_it_overlaps() {
    let cases = [
        ("10 20 30 40 re f", 10..40, 40..80),
        ("10.2 20.2 1 0.1 re F", 10..12, 79..80),
        // Between pixel centres: the centre rule would lose it.
        ("10 20.6 100 0.2 re f", 10..110, 79..80),
        // No area, on and off the pixel boundaries.
        ("10 50 100 0 re f", 10..110, 50..51),
        ("10.5 10 0 20 re f*", 10..11, 70..90),
        ("10 10 0 20 re f", 10..11, 70..90),
        ("30.9 0 m 30.9 100 l f", 30..31, 0..100),
        ("10 10 m 10 10 l f", 10..11, 90..91),
        ("10 10 m h f", 10..11, 90..91),
        // A lone m paints nothing, and neither does a path that is only ended.
        ("10 10 m f", 0..0, 0..0),
        ("10 20 30 40 re n", 0..0, 0..0),
        // Off the page.
        ("-500 -500 100 100 re f", 0..0, 0..0),
        ("-1000000 -1000000 3000000 3000000 re f", 0..200, 0..100),
    ];
    for (content, columns, rows) in cases {
        assert_ink(&flat(content), content, |x, y| {
            columns.contains(&x) && rows.contains(&y)
        });
    }
}

#[test]
fn curves_and_slanted_edges_fill() {
    // A circle of radius 40 around 100,50.
    let circle = "140 50 m 140 72.1 122.1 90 100 90 c 77.9 90 60 72.1 60 50 c \
                  60 27.9 77.9 10 100 10 c 122.1 10 140 27.9 140 50 c f";
    let f = flat(circle);
    for y in 0..100 {
        for x in 0..200 {
            let r = f64::hypot(x as f64 + 0.5 - 100.0, y as f64 + 0.5 - 50.0);
            if r < 39.0 {
                assert_eq!(rgb(&f, x, y), BLACK, "{x},{y}");
            } else if r > 41.0 {
                assert_eq!(rgb(&f, x, y), WHITE, "{x},{y}");
            }
        }
    }
    // v takes the current point as its first control point, y the end as its second.
    let by_c = flat("10 10 m 10 10 50 90 90 10 c 90 10 m 120 90 150 10 150 10 c f");
    let by_vy = flat("10 10 m 50 90 90 10 v 90 10 m 120 90 150 10 y f");
    assert_eq!(by_c, by_vy);
}

#[test]
fn the_fill_rules_differ_inside_nested_squares() {
    let nested = "10 10 80 80 re 30 30 40 40 re";
    let outer = |x: i64, y: i64| (10..90).contains(&x) && (10..90).contains(&y);
    let inner = |x: i64, y: i64| (30..70).contains(&x) && (30..70).contains(&y);
    assert_ink(&flat(&format!("{nested} f")), "f", outer);
    assert_ink(&flat(&format!("{nested} f*")), "f*", |x, y| {
        outer(x, y) && !inner(x, y)
    });
    let page = "0 0 200 100 re f";
    let f = flat(&format!("{nested} W* n {page}"));
    assert_ink(&f, "W*", |x, y| outer(x, y) && !inner(x, y));
}

#[test]
fn a_clip_is_its_path_and_not_its_box() {
    let page = "0 0 200 100 re f";
    let triangle = "10 10 m 90 10 l 10 90 l h";
    let direct = flat(&format!("{triangle} f"));
    assert_eq!(flat(&format!("{triangle} W n {page}")), direct);
    assert_eq!(rgb(&direct, 80, 20), WHITE);

    // Two masks, and a mask with a rectangle.
    let f = flat(&format!("{triangle} W n {triangle} W n {page}"));
    assert_eq!(f, direct);
    let f = flat(&format!("{triangle} W n 0 0 200 50 re W n {page}"));
    assert_ink(&f, "half", |x, y| y >= 50 && rgb(&direct, x, y) == BLACK);

    // A clip thinner than a pixel keeps what is under it.
    let f = flat(&format!("50.2 0 0.1 100 re W n {page}"));
    assert_ink(&f, "thin", |x, _| x == 50);
    // Disjoint clips leave nothing.
    let f = flat(&format!("0 0 9 9 re W n 20 0 9 9 re W n {page}"));
    assert_ink(&f, "disjoint", |_, _| false);
    // The clip ends with its q, and does not cut the path that sets it.
    let f = flat("q 0 0 10 10 re W n Q 20 0 10 10 re W f 20 0 40 10 re f");
    assert_ink(&f, "restored", |x, y| (20..30).contains(&x) && y >= 90);
}

#[test]
fn device_colours() {
    let cases = [
        ("0.5 g", [128; 3], Class::Gray),
        ("1 0 0 rg", [255, 0, 0], Class::Color),
        ("0 1 1 0 k", [255, 0, 0], Class::Color),
        ("0 0 0 0.5 k", [128; 3], Class::Gray),
        ("/DeviceGray cs 1 sc", WHITE, Class::Bitonal),
        ("/DeviceRGB cs 0 0 1 scn", [0, 0, 255], Class::Color),
        ("/DeviceCMYK cs", BLACK, Class::Bitonal),
        ("/Named cs 0 1 0 sc", [0, 255, 0], Class::Color),
        ("/InArray cs 1 0 0 0 sc", [0, 255, 255], Class::Color),
        // The stroke colour is another one.
        ("1 0 0 RG 0 0 0 1 K 1 G", BLACK, Class::Bitonal),
        ("/DeviceRGB CS 1 0 0 SC 0 1 0 SCN", BLACK, Class::Bitonal),
        ("q 1 0 0 rg Q", BLACK, Class::Bitonal),
    ];
    let page = "/Resources << /ColorSpace << /Named /DeviceRGB /InArray [/DeviceCMYK] >> >>";
    for (set, want, class) in cases {
        let f = try_flat(page, &format!("{set} 0 0 100 100 re f"), &[]);
        let f = f.unwrap_or_else(|e| panic!("{set}: {e}"));
        assert_eq!((rgb(&f, 50, 50), f.class), (want, class), "{set}");
        assert_eq!(rgb(&f, 150, 50), WHITE, "{set}");
    }
}

const FORM: &str = "/Resources << /XObject << /F 5 0 R >> >>";

#[test]
fn a_form_has_its_matrix_box_and_state() {
    let form = stream_obj(
        "/Subtype /Form /BBox [0 0 10 10] /Matrix [2 0 0 2 20 20]",
        b"0 0 100 100 re f 1 0 0 rg q",
    );
    // The fill colour goes in, and does not come out.
    let content = "/F Do 100 0 10 10 re f q 1 0 0 1 100 0 cm /F Do Q";
    let f = try_flat(FORM, content, &[form]).unwrap();
    assert_ink(&f, "form", |x, y| {
        let boxed = |x0: i64| (x0..x0 + 20).contains(&x) && (60..80).contains(&y);
        boxed(20) || boxed(120) || ((100..110).contains(&x) && y >= 90)
    });

    // A turned box is not a rectangle on the page.
    let form = stream_obj(
        "/Subtype /Form /BBox [0 0 40 40] /Matrix [1 1 -1 1 100 10]",
        b"-99 -99 999 999 re f",
    );
    let f = try_flat(FORM, "/F Do", &[form]).unwrap();
    assert_eq!(rgb(&f, 100, 50), BLACK);
    assert_eq!(rgb(&f, 65, 85), WHITE);
}

#[test]
fn a_form_finds_the_resources_of_the_page() {
    let page = "/Resources << /XObject << /F 5 0 R /G 6 0 R >> >>";
    let outer = stream_obj(
        "/Subtype /Form /BBox [0 0 200 100] /Resources << /Font << >> >>",
        b"/G Do",
    );
    let inner = stream_obj("/Subtype /Form /BBox [0 0 9 200]", b"0 0 99 100 re f");
    let f = try_flat(page, "/F Do", &[outer, inner]).unwrap();
    assert_ink(&f, "nested", |x, _| x < 9);
}

#[test]
fn the_page_box_unit_and_turn() {
    let content = "10 10 10 10 re f";
    let page = "/CropBox [10 10 110 60] /UserUnit 2 /Rotate 100";
    let f = try_flat(page, content, &[]).unwrap();
    assert_eq!((f.image.rect.dx(), f.image.rect.dy()), (100, 200));
    assert_eq!((f.width_pt, f.height_pt), (100.0, 200.0));
    // The lower left corner of the page is the upper left one after a turn of 90.
    assert_ink(&f, "turned", |x, y| x < 20 && y < 20);

    let f = try_flat("/Rotate 180", content, &[]).unwrap();
    assert_ink(&f, "180", |x, y| {
        (180..190).contains(&x) && (10..20).contains(&y)
    });
    let f = try_flat("/Rotate 270", content, &[]).unwrap();
    assert_ink(&f, "270", |x, y| {
        (80..90).contains(&x) && (180..190).contains(&y)
    });
    let f = try_flat("/Rotate 45", content, &[]).unwrap();
    assert_eq!(f, flat(content));

    // The size is exact at a resolution that is not a multiple of 72.
    let data = pdf("/MediaBox [0 0 612 792]", "0 0 612 792 re f", &[]);
    let f = flatten_with(data, 100.0, &Limits::default()).unwrap();
    assert_eq!((f.image.rect.dx(), f.image.rect.dy()), (850, 1100));
    assert_ink(&f, "whole page", |_, _| true);
}

#[test]
fn a_page_without_marks_is_white() {
    let f = try_flat(
        "/Annots [<< /Subtype /Link /Rect [0 0 9 9] /F 2 >> << /Subtype /Link /F 32 >>]",
        "q Q Q /Artifact BMC EMC /P << /MCID 0 /L [true null] >> BDC EMC /P MP \
         BX what (is) this EX /Perceptual ri 1 i 2 w 1 J 1 j 4 M [3 1] 0 d n",
        &[],
    );
    let f = f.unwrap();
    assert_ink(&f, "blank", |_, _| false);
    assert_eq!(f.class, Class::Bitonal);
}

/// Every operator of ISO 32000-1 annex A with valid operands, and what it does: `""` is drawn.
const OPERATORS: [(&str, &str); 73] = [
    ("0 0 9 9 re b", ""),
    ("0 0 9 9 re B", ""),
    ("0 0 9 9 re b*", ""),
    ("0 0 9 9 re B*", ""),
    ("/P << >> BDC", ""),
    ("BI /W 1 /H 1 /BPC 8 /CS /G ID x EI", ""),
    ("/P BMC", ""),
    ("BT ET", ""),
    ("BX", ""),
    ("0 0 m 1 1 2 2 3 3 c n", ""),
    ("1 0 0 1 0 0 cm", ""),
    ("/DeviceGray CS", ""),
    ("/DeviceGray cs", ""),
    ("[] 0 d", ""),
    ("1 0 d0", "operator"),
    ("1 0 0 0 1 1 d1", "operator"),
    ("/F Do", ""),
    ("/P << >> DP", ""),
    ("EI", "operator"),
    ("EMC", ""),
    ("ET", "text-object"),
    ("BX EX", ""),
    ("0 0 9 9 re f", ""),
    ("0 0 9 9 re F", ""),
    ("0 0 9 9 re f*", ""),
    ("0 G", ""),
    ("0 g", ""),
    ("/GS gs", ""),
    ("0 0 m h n", ""),
    ("1 i", ""),
    ("ID", "operator"),
    ("0 j", ""),
    ("0 J", ""),
    ("0 0 0 1 K", ""),
    ("0 0 0 1 k", ""),
    ("0 0 m 9 9 l n", ""),
    ("0 0 m n", ""),
    ("10 M", ""),
    ("/P MP", ""),
    ("n", ""),
    ("q", ""),
    ("Q", ""),
    ("0 0 9 9 re n", ""),
    ("0 0 0 RG", ""),
    ("0 0 0 rg", ""),
    ("/Perceptual ri", ""),
    ("0 0 m 9 9 l s", ""),
    ("0 0 m 9 9 l S", ""),
    ("0 SC", ""),
    ("0 sc", ""),
    ("0 SCN", ""),
    ("0 scn", ""),
    ("/S sh", ""),
    ("BT T* ET", ""),
    ("0 Tc", ""),
    ("BT 0 0 Td ET", ""),
    ("BT 0 0 TD ET", ""),
    ("/F 9 Tf", ""),
    ("BT /F 9 Tf (x) Tj ET", ""),
    ("BT /F 9 Tf [(x)] TJ ET", ""),
    ("0 TL", ""),
    ("BT 1 0 0 1 0 0 Tm ET", ""),
    ("0 Tr", ""),
    ("0 Ts", ""),
    ("0 Tw", ""),
    ("100 Tz", ""),
    ("0 0 m 1 1 2 2 v n", ""),
    ("1 w", ""),
    ("0 0 9 9 re W n", ""),
    ("0 0 9 9 re W* n", ""),
    ("0 0 m 1 1 2 2 y n", ""),
    ("BT /F 9 Tf (x) ' ET", ""),
    ("BT /F 9 Tf 0 0 (x) \" ET", ""),
];

#[test]
fn every_operator_is_drawn_or_refused() {
    let page = "/Resources << /XObject << /F 5 0 R >> /ExtGState << /GS << >> >> \
                /Font << /F << /Subtype /Type1 /BaseFont /Helvetica >> >> \
                /Shading << /S << /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 9 0] \
                /Function << /FunctionType 2 /Domain [0 1] /N 1 >> >> >> >>";
    let form = [stream_obj("/Subtype /Form /BBox [0 0 9 9]", b"")];
    for (content, what) in OPERATORS {
        let got = try_flat(page, content, &form);
        if what.is_empty() {
            assert!(got.is_ok(), "{content}: {got:?}");
        } else {
            assert_eq!(got, refused(what), "{content}");
        }
        // Between BX and EX too: they hide unknown operators only.
        let got = try_flat(page, &format!("BX {content} EX"), &form);
        assert_eq!(got.is_ok(), what.is_empty(), "BX {content} EX");
    }
}

#[test]
fn damaged_content_is_refused() {
    let cases = [
        ("0 0 9 9 re what", "operator"),
        ("EX", "operator"),
        ("BX EX what", "operator"),
        ("{", "operator"),
        ("1e5 g", "operator"),
        ("0 0 9 re f", "operand"),
        ("1 0 0 9 9 re f", "operand"),
        ("0 0 9 (9) re f", "operand"),
        ("1 0 0 0 9 9 re f", "operand"),
        ("0 0 9 9 re 1 f", "operand"),
        ("0 0 rg", "operand"),
        ("0 0 0 sc", "operand"),
        ("/P scn", "operand"),
        ("1 0 0 1 0 cm", "operand"),
        ("[1 (x)] 0 d", "operand"),
        ("[1 2 0 d", "operand"),
        ("[1 -1] 0 d", "line-style"),
        ("[0 0] 0 d", "line-style"),
        ("-1 w", "line-style"),
        ("3 J", "line-style"),
        ("0.5 j", "line-style"),
        ("-1 M", "line-style"),
        ("Do", "operand"),
        ("(x) BMC", "operand"),
        // Numbers that did not parse in full.
        ("10 10 --50 40 re f", "operand"),
        ("10 10 50-5 40 re f", "operand"),
        ("1.5.3 g", "operand"),
        ("- g", "operand"),
        (".. g", "operand"),
        ("[1-2] 0 d", "operand"),
        ("[] -- d", "operand"),
        ("9 9 l", "path"),
        ("1 1 2 2 3 3 c", "path"),
        ("h", "path"),
        ("W n", "path"),
        ("9 9 m W n", "path"),
        // Cut off.
        ("0 0 9 9", "content-end"),
        ("0 0 9 9 re", "content-end"),
        ("(x", "content-syntax"),
        ("BI /W 1", "content-syntax"),
        // Too large to place on a pixel.
        ("9999999999999 0 9 9 re f", "coordinate"),
        ("9999999999999 w 0 0 m 9 9 l S", "coordinate"),
        // The page is flattened to a line, and the pen with it.
        ("1 0 0 0 0 9 cm 0 0 m 9 9 l S", "stroke"),
        // An arc of too many points.
        ("1 J 1000000000000000 w 0 0 m 9 9 l S", "path-points"),
    ];
    for (content, what) in cases {
        assert_eq!(try_flat("", content, &[]), refused(what), "{content}");
    }
    let huge = format!("1{} 0 0 1 0 0 cm ", "0".repeat(300));
    let got = try_flat("", &huge.repeat(2), &[]);
    assert_eq!(got, refused("coordinate"));
    // Out of range, so only a prefix of it parses.
    let long = format!("{} g", "9".repeat(400));
    assert_eq!(try_flat("", &long, &[]), refused("operand"));
}

#[test]
fn unsupported_and_missing_resources_are_refused() {
    let cases = [
        (
            "/ColorSpace << /X [/Pattern /Pattern] >>",
            "/X cs",
            "pattern",
        ),
        ("", "/Pattern cs /P scn", "resource"),
        ("", "/Pattern cs 0 0 9 9 re f", "pattern"),
        (
            "/ColorSpace << /X [/Indexed /DeviceRGB 1 <000000>] >>",
            "/X cs",
            "color-space",
        ),
        (
            "/ColorSpace << /X [/Separation /A /DeviceGray 9 0 R] >>",
            "/X CS",
            "resource",
        ),
        ("/ColorSpace << /X 7 >>", "/X cs", "color-space"),
        ("/ColorSpace << /X 9 0 R >>", "/X cs", "resource"),
        ("", "/X cs", "resource"),
        (
            "/ColorSpace << /DefaultRGB [/CalRGB << /WhitePoint [1 1 1] >>] >>",
            "",
            "default-color-space",
        ),
        ("", "/G gs", "resource"),
        ("/ExtGState << /G [] >>", "/G gs", "resource"),
        (
            "/ExtGState << /G << /ca -0.1 >> >>",
            "/G gs",
            "constant-alpha",
        ),
        (
            "/ExtGState << /G << /CA -0.1 >> >>",
            "/G gs",
            "constant-alpha",
        ),
        ("/ExtGState << /G << /ca (x) >> >>", "/G gs", "object"),
        (
            "/ExtGState << /G << /BM /Unknown >> >>",
            "/G gs",
            "blend-mode",
        ),
        (
            "/ExtGState << /G << /SMask << >> >> >>",
            "/G gs",
            "soft-mask",
        ),
        (
            "/ExtGState << /G << /TR 5 0 R >> >>",
            "/G gs",
            "transfer-function",
        ),
        ("/ExtGState << /G << /New 1 >> >>", "/G gs", "ext-gstate"),
        (
            "/ExtGState << /G << /OP true >> >>",
            "/G gs 0 0 0 1 k 0 0 9 9 re f",
            "overprint",
        ),
        (
            "/ExtGState << /G << /OP true /op false >> >>",
            "/G gs 0 0 0 1 K 0 0 9 9 re S",
            "overprint",
        ),
        ("/ExtGState << /G << /LC 3 >> >>", "/G gs", "line-style"),
        ("/ExtGState << /G << /LW /X >> >>", "/G gs", "object"),
        ("/ExtGState << /G << /D [3 0] >> >>", "/G gs", "object"),
        ("/ExtGState << /G << /D [[3]] >> >>", "/G gs", "object"),
        ("", "/X Do", "resource"),
        ("/XObject << /X 9 0 R >>", "/X Do", "resource"),
        ("/XObject << /X << >> >>", "/X Do", "xobject"),
        ("", "/OC /P BDC EMC", "resource"),
    ];
    let extra = [stream_obj("", b"")];
    for (resources, content, what) in cases {
        let page = format!("/Resources << {resources} >>");
        let got = try_flat(&page, content, &extra);
        assert_eq!(got, refused(what), "{resources} {content}");
    }
}

#[test]
fn graphics_states_that_change_nothing_are_accepted() {
    let page = "/Resources << /ExtGState << /G << /Type /ExtGState /ca 1 /CA 1.0 /BM /Normal \
                /SMask /None /TR2 /Default /LW 2 /SA true /OP true /op false /AIS false >> >> >>";
    let f = try_flat(page, "/G gs 0 0 0 1 k 0 0 9 200 re f", &[]).unwrap();
    assert_ink(&f, "gs", |x, _| x < 9);
}

#[test]
fn xobjects_that_cannot_be_drawn_are_refused() {
    let cases = [
        ("/Subtype /Image /Width 1 /Height 1", "", "image"),
        ("/Subtype /PS", "", "xobject"),
        ("", "", "xobject"),
        ("/Subtype /Form", "", "form"),
        ("/Subtype /Form /BBox [0 0 9]", "", "form"),
        ("/Subtype /Form /BBox [0 0 9 9] /Matrix [1]", "", "form"),
        ("/Subtype /Form /BBox [0 0 9 9] /Matrix 7", "", "object"),
        (
            "/Subtype /Form /BBox [0 0 9 9] /OC << >>",
            "",
            "optional-content",
        ),
        (
            "/Subtype /Form /BBox [0 0 9 9] /Filter /DCTDecode",
            "",
            "form",
        ),
        ("/Subtype /Form /BBox [0 0 9 9]", "/S sh", "resource"),
        ("/Subtype /Form /BBox [0 0 9 9]", "/F Do", "form-depth"),
    ];
    for (dict, content, what) in cases {
        let got = try_flat(FORM, "/F Do", &[stream_obj(dict, content.as_bytes())]);
        assert_eq!(got, refused(what), "{dict}");
    }
}

#[test]
fn damaged_pages_and_annotations_are_refused() {
    let cases = [
        ("/Contents [4 0 R 9 0 R]", "page"),
        ("/Contents 4 0 R /Rotate (x)", "page"),
        ("/Contents 4 0 R /CropBox 9 0 R", "page"),
        ("/Contents 4 0 R /MediaBox [0 0 0 0]", "page-box"),
        ("/Contents 4 0 R /Annots 9 0 R", "annotation"),
        ("/Contents 4 0 R /Annots [9 0 R]", "annotation"),
        ("/Contents 4 0 R /Annots [<< /F (x) >>]", "annotation"),
        ("/Contents 4 0 R /Annots [<< >>]", "annotation"),
        // Not viewed, but printed.
        (
            "/Contents 4 0 R /Annots [<< /F 36 >>]",
            "annotation-print-only",
        ),
    ];
    for (page, what) in cases {
        let data = strict_pdf(page, &[stream_obj("", b"")]);
        let got = flatten_with(data, 72.0, &Limits::default());
        assert_eq!(got, refused(what), "{page}");
    }
}

#[test]
fn caps_on_the_page_refuse_it() {
    let cases: [(fn(&mut Limits), &str); 8] = [
        (|l| l.max_raster_side = 199, "raster-side"),
        (|l| l.max_raster_pixels = 19_999, "raster-pixels"),
        (|l| l.max_raster_work = 9_999, "raster-work"),
        (|l| l.max_path_points = 3, "path-points"),
        (|l| l.max_gstate_depth = 1, "q-depth"),
        (|l| l.max_operands = 3, "operands"),
        (|l| l.max_form_depth = 1, "form-depth"),
        (|l| l.max_form_invocations = 1, "form-invocations"),
    ];
    let page = "/Resources << /XObject << /F 5 0 R /G 6 0 R >> >>";
    let content = "q q 0 0 100 100 re f Q Q /F Do";
    let forms = [
        stream_obj("/Subtype /Form /BBox [0 0 9 9]", b"/G Do"),
        stream_obj("/Subtype /Form /BBox [0 0 9 9]", b""),
    ];
    let data = pdf(page, content, &forms);
    assert!(flatten_with(data.clone(), 72.0, &Limits::default()).is_ok());
    for (set, what) in cases {
        let mut lim = Limits::default();
        set(&mut lim);
        let got = flatten_with(data.clone(), 72.0, &lim);
        assert_eq!(got, refused(what), "{what}");
    }
}

#[test]
fn failures_that_say_nothing_about_the_page() {
    // A canvas of 32 MB on a ledger of 16 MiB.
    let small = Limits {
        max_alloc: 16 << 20,
        ..Limits::default()
    };
    let got = flatten_with(pdf("", "", &[]), 1440.0, &small);
    assert!(matches!(got, Err(Error::Alloc { .. })), "{got:?}");

    let data = Arc::new(pdf("", "", &[]));
    let mut doc = open_document(data, &small, &AtomicBool::new(false)).unwrap();
    let got = doc.flatten_page(1, 72.0, &AtomicBool::new(true));
    assert_eq!(got, Err(Error::Cancelled));
    let never = AtomicBool::new(false);
    for (page, dpi) in [(0, 72.0), (2, 72.0), (1, 0.0), (1, f64::NAN)] {
        let got = doc.flatten_page(page, dpi, &never);
        assert!(matches!(got, Err(Error::Malformed(_))), "{page} {dpi}");
    }
    assert!(doc.flatten_page(1, 72.0, &never).is_ok());
}

#[test]
fn a_cap_on_the_document_fails_the_call() {
    let over = |name| {
        let e = Error::Limit {
            name,
            got: 2,
            max: 1,
        };
        matches!(Stop::of(e, "object"), Stop::Fail(_))
    };
    assert!(over("total-decode-bytes"));
    assert!(!over("stream-bytes"));
}

#[test]
fn searching_a_large_resource_dictionary_is_work() {
    let page = "/Resources << /XObject << /F 5 0 R >> /ExtGState << /G << /ca 1 >> >> >>";
    let form = stream_obj(
        "/Subtype /Form /BBox [0 0 9 9] /Resources << /ExtGState 6 0 R >>",
        "/G gs ".repeat(100).as_bytes(),
    );
    let junk: String = (0..1000).map(|i| format!("/J{i} 0 ")).collect();
    let data = pdf(page, "/F Do", &[form, format!("<< {junk}>>").into_bytes()]);
    assert!(flatten_with(data.clone(), 72.0, &Limits::default()).is_ok());
    let lim = Limits {
        max_raster_work: 200_000,
        ..Limits::default()
    };
    assert_eq!(flatten_with(data, 72.0, &lim), refused("raster-work"));
}

#[test]
fn a_curve_reaches_past_the_ends_of_its_chord() {
    // It runs out to x = 161.27 and back.
    let f = flat("10 50 m 210 50 210 50 20 50 c f");
    assert_ink(&f, "hairpin", |x, y| y == 50 && (10..162).contains(&x));
}

#[test]
fn a_large_curve_stays_within_the_tolerance() {
    // Its top is at 100,50.5, and it is all but level across the page.
    let f = flat(
        "-999900 -749949.5 m -333233.333333 250050.5 333433.333333 250050.5 1000100 -749949.5 c \
         1000100 -800000 l -999900 -800000 l f",
    );
    assert_ink(&f, "arc", |_, y| y >= 49);
}

#[test]
fn zero_area_on_the_far_edge_is_drawn() {
    let cases = [
        ("0 0 200 0 re f", 0..200, 99..100),
        ("0 100 200 0 re f", 0..200, 0..1),
        ("0 0 0 100 re f", 0..1, 0..100),
        ("200 0 0 100 re f", 199..200, 0..100),
        ("200 0 0 100 re W n 0 0 200 100 re f", 199..200, 0..100),
        ("0 0 200 0 re W n 0 0 200 100 re f", 0..200, 99..100),
    ];
    for (content, columns, rows) in cases {
        assert_ink(&flat(content), content, |x, y| {
            columns.contains(&x) && rows.contains(&y)
        });
    }
    // The box of the form is the pixels 50..150 by 40..60.
    let cases = [
        ("0 0 100 0 re f", 50..150, 59..60),
        ("0 20 100 0 re f", 50..150, 40..41),
        ("0 0 0 20 re f", 50..51, 40..60),
        ("100 0 0 20 re f", 149..150, 40..60),
    ];
    for (content, columns, rows) in cases {
        let form = stream_obj(
            "/Subtype /Form /BBox [0 0 100 20] /Matrix [1 0 0 1 50 40]",
            content.as_bytes(),
        );
        let f = try_flat(FORM, "/F Do", &[form]).unwrap();
        assert_ink(&f, content, |x, y| {
            columns.contains(&x) && rows.contains(&y)
        });
    }
}

#[test]
fn a_spur_of_a_shape_with_area_is_drawn() {
    let f = flat("10 10 m 150 10 l 50 10 l 50 50 l 10 50 l h f");
    assert_ink(&f, "spur", |x, y| {
        ((10..50).contains(&x) && (50..90).contains(&y)) || (y == 90 && (50..150).contains(&x))
    });
}

#[test]
fn a_crossed_shape_has_area() {
    // The signed areas of the two halves cancel. The right side must not reach column 90.
    let f = flat("10 10 m 90 90 l 90 10 l 10 90 l h f");
    assert_eq!(rgb(&f, 89, 50), BLACK);
    for y in 0..100 {
        assert_eq!(rgb(&f, 90, y), WHITE, "{y}");
    }
}

/// Asserts that `content` marks the `rows` of all `columns`, each a start and an end, and nothing
/// else.
fn assert_bars(content: &str, columns: &[(i64, i64)], rows: std::ops::Range<i64>) {
    assert_ink(&flat(content), content, |x, y| {
        rows.contains(&y) && columns.iter().any(|c| (c.0..c.1).contains(&x))
    });
}

#[test]
fn a_line_has_its_width_and_caps() {
    let cases = [
        ("4 w 20 50 m 60 50 l S", 20..60, 48..52),
        ("4 w 2 J 20 50 m 60 50 l S", 18..62, 48..52),
        ("4 w 50 20 m 50 60 l S", 48..52, 40..80),
        ("20 50.5 m 60 50.5 l S", 20..60, 49..50),
        ("0.1 w 20 50.5 m 60 50.5 l S", 20..60, 49..50),
        // Without width it is one pixel wide, whatever the cap.
        ("0 w 20 50 m 60 50 l S", 20..60, 50..51),
        ("0 w 2 J 20 50 m 60 50 l S", 20..60, 50..51),
        ("0 w 30.5 20 m 30.5 60 l S", 30..31, 40..80),
        ("0 w 0 0 m 200 0 l S", 0..200, 99..100),
        // Off the page.
        ("4 w -50 50 m -10 50 l S", 0..0, 0..0),
    ];
    for (content, columns, rows) in cases {
        assert_bars(content, &[(columns.start, columns.end)], rows);
    }
    let f = flat("10 w 1 J 50 50 m 90 50 l S");
    for (x, y) in [(45, 50), (45, 49), (46, 46), (94, 50)] {
        assert_eq!(rgb(&f, x, y), BLACK, "{x},{y}");
    }
    for (x, y) in [(44, 50), (45, 45), (94, 45), (95, 50)] {
        assert_eq!(rgb(&f, x, y), WHITE, "{x},{y}");
    }
}

#[test]
fn joins_and_the_miter_limit() {
    // The outside of the corner is at 80,80 to 85,85 on the page.
    let corner = |style: &str| flat(&format!("10 w {style} 20 20 m 80 20 l 80 80 l S"));
    let cases = [
        ("", 84),
        ("1.42 M", 84),
        ("1 j", 83),
        ("2 j", 82),
        ("1.41 M", 82),
        ("0 M", 82),
    ];
    for (style, last) in cases {
        let f = corner(style);
        for i in 80..90 {
            let want = if i <= last { BLACK } else { WHITE };
            assert_eq!(rgb(&f, i, i), want, "{style}: {i}");
        }
        // The other way round it turns to the right.
        let back = flat(&format!("10 w {style} 80 80 m 80 20 l 20 20 l S"));
        assert_eq!(back, f, "{style}");
    }
}

#[test]
fn a_closed_subpath_has_a_join_where_it_starts() {
    let ring = flat("10 w 30 30 50 50 re S");
    assert_ink(&ring, "ring", |x, y| {
        let outer = (25..85).contains(&x) && (15..75).contains(&y);
        outer && !((35..75).contains(&x) && (25..65).contains(&y))
    });
    let open = "10 w 30 30 m 80 30 l 80 80 l 30 80 l";
    assert_eq!(flat(&format!("{open} s")), ring);
    assert_eq!(flat(&format!("{open} h S")), ring);
    assert_eq!(flat(&format!("{open} 30 30 l h S")), ring);
    // Back at the start is not closed.
    let f = flat(&format!("{open} 30 30 l S"));
    assert_eq!(rgb(&f, 25, 74), WHITE);
    assert_eq!(rgb(&f, 31, 74), BLACK);
}

#[test]
fn strokes_that_overlap_have_no_holes() {
    // Back over itself.
    let f = flat("20 w 1 j 100 50 m 110 50 l 100 50 l 90 50 l S");
    assert_eq!(rgb(&f, 115, 50), BLACK);
    for (x, y) in (90..110).flat_map(|x| (40..60).map(move |y| (x, y))) {
        assert_eq!(rgb(&f, x, y), BLACK, "{x},{y}");
    }
    // Across itself.
    let f = flat("20 w 20 20 m 100 20 l 100 60 l 40 60 l 40 5 l S");
    for (x, y) in (30..50).flat_map(|x| (70..90).map(move |y| (x, y))) {
        assert_eq!(rgb(&f, x, y), BLACK, "{x},{y}");
    }
}

#[test]
fn the_pen_goes_through_the_ctm() {
    let wide = "4 0 0 1 0 0 cm";
    let down = format!("{wide} 4 w 10 20 m 10 80 l S");
    assert_bars(&down, &[(32, 48)], 20..80);
    let across = format!("{wide} 4 w 5 50 m 40 50 l S");
    assert_bars(&across, &[(20, 160)], 48..52);

    let shear = "1 0 1 1 0 0 cm";
    let line = flat(&format!("{shear} 10 w 2 J 20 20 m 100 20 l S"));
    assert_eq!(line, flat(&format!("{shear} 15 15 90 10 re f")));

    // An ellipse of 20 by 5.
    let f = flat(&format!("{wide} 1 J 10 w 25 50 m 25 50 l S"));
    for (x, y) in [(81, 50), (118, 50), (100, 45), (100, 54)] {
        assert_eq!(rgb(&f, x, y), BLACK, "{x},{y}");
    }
    for (x, y) in [(78, 50), (121, 50), (100, 43), (100, 56), (82, 46)] {
        assert_eq!(rgb(&f, x, y), WHITE, "{x},{y}");
    }
}

#[test]
fn dashes_follow_the_pattern_and_the_phase() {
    let cases = [
        ("[] 0 d", vec![(20, 60)]),
        ("[10 0] 0 d", vec![(20, 60)]),
        ("[10 5] 0 d", vec![(20, 30), (35, 45), (50, 60)]),
        ("[10 5] 12 d", vec![(23, 33), (38, 48), (53, 60)]),
        ("[10 5] -3 d", vec![(23, 33), (38, 48), (53, 60)]),
        // An odd count: what is a dash on one pass is a gap on the next.
        ("[10] 0 d", vec![(20, 30), (40, 50)]),
        ("[10] 15 d", vec![(25, 35), (45, 55)]),
        ("[10 10] 0 d 2 J", vec![(18, 32), (38, 52)]),
        // Dots.
        (
            "[0 10] 0 d 1 J",
            vec![(18, 22), (28, 32), (38, 42), (48, 52), (58, 62)],
        ),
        (
            "[0 10] 5 d 2 J",
            vec![(23, 27), (33, 37), (43, 47), (53, 57)],
        ),
    ];
    for (dash, columns) in cases {
        let content = format!("4 w {dash} 20 50 m 60 50 l S");
        assert_bars(&content, &columns, 48..52);
    }
    // A dash of no length and no caps is as thin as a line can be.
    let thin = "4 w [0 10] 0 d 20.5 50 m 40.5 50 l S";
    assert_bars(thin, &[(20, 21), (30, 31), (40, 41)], 48..52);
    // The lengths are in user space.
    let scaled = "2 0 0 2 0 0 cm 2 w [5 5] 0 d 10 25 m 30 25 l S";
    assert_bars(scaled, &[(20, 30), (40, 50)], 48..52);
    // The pattern starts again with each subpath.
    let f = flat("4 w [10 5] 0 d 20 50 m 33 50 l 20 20 m 33 20 l S");
    assert_ink(&f, "restart", |x, y| {
        (20..30).contains(&x) && ((48..52).contains(&y) || (78..82).contains(&y))
    });
}

#[test]
fn dashes_at_corners() {
    let across = |x: i64, y: i64, to: i64| (20..to).contains(&x) && (48..52).contains(&y);
    // A dash that ends on the corner does not go round it.
    let f = flat("4 w [20 5] 0 d 20 50 m 40 50 l 40 80 l S");
    assert_ink(&f, "end", |x, y| {
        across(x, y, 40) || ((38..42).contains(&x) && (25..45).contains(&y))
    });
    // Neither does one that starts there.
    let f = flat("4 w [10 20 20 5] 0 d 20 50 m 50 50 l 50 80 l S");
    assert_ink(&f, "start", |x, y| {
        let up = (30..50).contains(&y) || (20..25).contains(&y);
        across(x, y, 30) || ((48..52).contains(&x) && up)
    });
    // One that does has a join, also where the subpath closes. The gap is at the upper left.
    let f = flat("10 w [60 20] 0 d 30 30 50 50 re S");
    for (x, y) in [(84, 74), (84, 15), (25, 74)] {
        assert_eq!(rgb(&f, x, y), BLACK, "{x},{y}");
    }
    assert_eq!(rgb(&f, 25, 15), WHITE);
}

#[test]
fn a_subpath_without_length_is_a_dot_with_round_caps_only() {
    let dot = flat("10 w 1 J 50 50 m 50 50 l S");
    for (x, y) in [(45, 50), (54, 49), (50, 45), (49, 54), (46, 46)] {
        assert_eq!(rgb(&dot, x, y), BLACK, "{x},{y}");
    }
    for (x, y) in [(44, 50), (55, 50), (50, 44), (50, 55), (45, 45)] {
        assert_eq!(rgb(&dot, x, y), WHITE, "{x},{y}");
    }
    for path in ["50 50 m h S", "50 50 m s", "50 50 0 0 re S"] {
        assert_eq!(flat(&format!("10 w 1 J {path}")), dot, "{path}");
    }
    let f = flat("10 w 1 J [5 5] 7 d 50 50 m h S");
    assert_eq!(f, dot);
    assert_bars("0 w 1 J 50 50 m h S", &[(50, 51)], 50..51);
    let blank = [
        "10 w 50 50 m h S",
        "10 w 2 J 50 50 m 50 50 l S",
        "10 w 1 J 50 50 m S",
    ];
    for content in blank {
        assert_bars(content, &[], 0..0);
    }
}

#[test]
fn a_path_is_filled_and_then_stroked() {
    const RED: [u8; 3] = [255, 0, 0];
    let f = flat("1 0 0 rg 10 w 30 30 50 50 re B");
    assert_eq!((rgb(&f, 27, 45), rgb(&f, 34, 45)), (BLACK, BLACK));
    assert_eq!((rgb(&f, 35, 45), rgb(&f, 24, 45)), (RED, WHITE));
    let open = "1 0 0 rg 10 w 30 30 m 80 30 l 80 80 l 30 80 l";
    assert_eq!(flat(&format!("{open} b")), f);
    assert_eq!(flat(&format!("{open} b*")), f);

    let nested = "1 0 0 rg 4 w 10 10 80 80 re 30 30 40 40 re";
    for (op, centre) in [("B", RED), ("b", RED), ("B*", WHITE), ("b*", WHITE)] {
        let f = flat(&format!("{nested} {op}"));
        let got = (rgb(&f, 50, 50), rgb(&f, 20, 50), rgb(&f, 10, 50));
        assert_eq!(got, (centre, RED, BLACK), "{op}");
    }
    let f = flat("1 0 0 RG 4 w 20 50 m 60 50 l S");
    assert_eq!((rgb(&f, 40, 50), f.class), (RED, Class::Color));

    // A clip does not cut the stroke of its own path.
    let f = flat("4 w 20 50 m 60 50 l 60 80 l h W S 0 0 200 100 re f");
    assert_eq!((rgb(&f, 30, 51), rgb(&f, 55, 40)), (BLACK, BLACK));
    assert_eq!(rgb(&f, 150, 50), WHITE);
}

#[test]
fn a_graphics_state_sets_the_stroke_parameters() {
    let path = "20 20 m 80 20 l 80 80 l S";
    let page = "/Resources << /ExtGState << /G \
                << /LW 10 /LC 2 /LJ 1 /ML 3 /D [[20 5] 3] >> /H << /LW null /D null >> >> >>";
    let by_gs = try_flat(page, &format!("q /G gs /H gs {path} Q {path}"), &[]);
    let set = "10 w 2 J 1 j 3 M [20 5] 3 d";
    assert_eq!(by_gs.unwrap(), flat(&format!("q {set} {path} Q {path}")));
}

/// A quarter of a circle of radius 40 around 100,50, from the right to the top.
const QUARTER: &str = "140 50 m 140 72.1 122.1 90 100 90 c";

#[test]
fn a_wide_curve_follows_its_tangents() {
    // The chords of the curve are up to 3 degrees off, 1.5 pixels at the ends of this line.
    let f = flat(&format!("60 w {QUARTER} S"));
    for y in 0..100 {
        for x in 0..200 {
            let r = f64::hypot(x as f64 + 0.5 - 100.0, y as f64 + 0.5 - 50.0);
            let ahead = x >= 100 && y < 50;
            if ahead && r > 12.0 && r < 68.0 {
                assert_eq!(rgb(&f, x, y), BLACK, "{x},{y}");
            } else if !ahead || !(8.0..72.0).contains(&r) {
                assert_eq!(rgb(&f, x, y), WHITE, "{x},{y}");
            }
        }
    }
    // A form in the middle of the path does not disturb it.
    let form = stream_obj("/Subtype /Form /BBox [0 0 9 9]", b"0 0 m 1 1 2 2 3 9 c n");
    let split = try_flat(FORM, &format!("60 w {QUARTER} /F Do S"), &[form]);
    assert_eq!(split.unwrap(), f);
}

#[test]
fn a_curve_turns_without_gaps() {
    let circle = "140 50 m 140 72.1 122.1 90 100 90 c 77.9 90 60 72.1 60 50 c \
                  60 27.9 77.9 10 100 10 c 122.1 10 140 27.9 140 50 c s";
    let f = flat(&format!("10 w 2 j {circle}"));
    for y in 0..100 {
        for x in 0..200 {
            let r = f64::hypot(x as f64 + 0.5 - 100.0, y as f64 + 0.5 - 50.0);
            if (36.0..44.0).contains(&r) {
                assert_eq!(rgb(&f, x, y), BLACK, "{x},{y}");
            } else if !(34.0..46.0).contains(&r) {
                assert_eq!(rgb(&f, x, y), WHITE, "{x},{y}");
            }
        }
    }
    // Too small to have a chord, but not a point: the tangent turns through three quarters of a
    // circle, and the pen paints all around.
    let f = flat("10 w 50 50 m 50.1 50 50 50.1 50 50 c S");
    for (x, y) in [(50, 50), (47, 47), (52, 47), (47, 52), (52, 52)] {
        assert_eq!(rgb(&f, x, y), BLACK, "{x},{y}");
    }
}

#[test]
fn a_nearly_straight_curve_has_its_width() {
    // Short handles, 0.1 pixels off the chord, that point across it.
    for controls in ["20 50.1 120 49.9", "20 50.1 119 50"] {
        let f = flat(&format!("10 w 20 50 m {controls} 120 50 c S"));
        for x in 20..120 {
            for y in 45..55 {
                assert_eq!(rgb(&f, x, y), BLACK, "{controls}: {x},{y}");
            }
            assert_eq!((rgb(&f, x, 43), rgb(&f, x, 56)), (WHITE, WHITE));
        }
    }
}

#[test]
fn dashes_are_work() {
    // Too many to count, and far too short to see.
    let data = pdf("", "[0 0.0000000001] 0 d 0 0 m 200 0 l S", &[]);
    let lim = Limits {
        max_raster_work: 1_000_000,
        ..Limits::default()
    };
    assert_eq!(flatten_with(data, 72.0, &lim), refused("raster-work"));
}
