//! Every document is built here, one feature or one refusal each. At 72 dpi one pixel is one
//! point and device row 0 is the top of the 200 x 100 page.

use super::*;
use crate::opendoc::open_document;
use crate::pdfdoc::tests::{stream_obj, strict_pdf};

const BLACK: [u8; 3] = [0, 0, 0];
const WHITE: [u8; 3] = [255, 255, 255];

/// A document of one page: `page` extends the page dictionary, `content` is object 4 and `extra`
/// are the objects from 5.
fn pdf(page: &str, content: &str, extra: &[Vec<u8>]) -> Vec<u8> {
    let mut objs = vec![stream_obj("", content.as_bytes())];
    objs.extend_from_slice(extra);
    strict_pdf(&format!("/Contents 4 0 R {page}"), &objs)
}

fn flatten_with(data: Vec<u8>, dpi: f64, lim: &Limits) -> Result<Flat> {
    let never = AtomicBool::new(false);
    open_document(Arc::new(data), lim, &never)?.flatten_page(1, dpi, &never)
}

fn try_flat(page: &str, content: &str, extra: &[Vec<u8>]) -> Result<Flat> {
    flatten_with(pdf(page, content, extra), 72.0, &Limits::default())
}

fn flat(content: &str) -> Flat {
    try_flat("", content, &[]).unwrap_or_else(|e| panic!("{content}: {e}"))
}

/// The error for a page that is refused for `what`.
fn refused(what: &'static str) -> Result<Flat> {
    Err(Error::Unrenderable { page: 1, what })
}

fn rgb(f: &Flat, x: i64, y: i64) -> [u8; 3] {
    let p = f.image.pixel(x, y).unwrap();
    assert_eq!(p[3], 255, "opaque at {x},{y}");
    [p[0], p[1], p[2]]
}

/// Asserts that the pixels `ink` names, as columns and rows, are black and all others white.
fn assert_ink(f: &Flat, name: &str, ink: impl Fn(i64, i64) -> bool) {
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
    ("0 0 9 9 re b", "stroke"),
    ("0 0 9 9 re B", "stroke"),
    ("0 0 9 9 re b*", "stroke"),
    ("0 0 9 9 re B*", "stroke"),
    ("/P << >> BDC", ""),
    ("BI /W 1 /H 1 /BPC 8 /CS /G ID x EI", "image"),
    ("/P BMC", ""),
    ("BT", "text"),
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
    ("ET", "text"),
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
    ("0 0 m 9 9 l s", "stroke"),
    ("0 0 m 9 9 l S", "stroke"),
    ("0 SC", ""),
    ("0 sc", ""),
    ("0 SCN", ""),
    ("0 scn", ""),
    ("/S sh", "shading"),
    ("T*", "text"),
    ("0 Tc", "text"),
    ("0 0 Td", "text"),
    ("0 0 TD", "text"),
    ("/F 9 Tf", "text"),
    ("(x) Tj", "text"),
    ("[(x)] TJ", "text"),
    ("0 TL", "text"),
    ("1 0 0 1 0 0 Tm", "text"),
    ("0 Tr", "text"),
    ("0 Ts", "text"),
    ("0 Tw", "text"),
    ("100 Tz", "text"),
    ("0 0 m 1 1 2 2 v n", ""),
    ("1 w", ""),
    ("0 0 9 9 re W n", ""),
    ("0 0 9 9 re W* n", ""),
    ("0 0 m 1 1 2 2 y n", ""),
    ("(x) '", "text"),
    ("0 0 (x) \"", "text"),
];

#[test]
fn every_operator_is_drawn_or_refused() {
    let page = "/Resources << /XObject << /F 5 0 R >> /ExtGState << /GS << >> >> >>";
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
            "/ColorSpace << /X [/Pattern /DeviceRGB] >>",
            "/X cs",
            "pattern",
        ),
        ("", "/Pattern cs /P scn", "pattern"),
        (
            "/ColorSpace << /X [/Indexed /DeviceRGB 0 <000000>] >>",
            "/X cs",
            "color-space",
        ),
        (
            "/ColorSpace << /X [/Separation /A /DeviceGray 9 0 R] >>",
            "/X CS",
            "color-space",
        ),
        ("/ColorSpace << /X 7 >>", "/X cs", "color-space"),
        ("/ColorSpace << /X 9 0 R >>", "/X cs", "resource"),
        ("", "/X cs", "resource"),
        (
            "/ColorSpace << /DefaultRGB [/CalRGB << >>] >>",
            "",
            "default-color-space",
        ),
        ("", "/G gs", "resource"),
        ("/ExtGState << /G [] >>", "/G gs", "resource"),
        (
            "/ExtGState << /G << /ca 0.5 >> >>",
            "/G gs",
            "constant-alpha",
        ),
        (
            "/ExtGState << /G << /CA 0.1 >> >>",
            "/G gs",
            "constant-alpha",
        ),
        ("/ExtGState << /G << /ca (x) >> >>", "/G gs", "object"),
        (
            "/ExtGState << /G << /BM /Multiply >> >>",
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
        ("", "/X Do", "resource"),
        ("/XObject << /X 9 0 R >>", "/X Do", "resource"),
        ("/XObject << /X << >> >>", "/X Do", "xobject"),
        ("", "/OC /P BDC EMC", "optional-content"),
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
        ("/Subtype /Form /BBox [0 0 9 9]", "0 0 m 9 9 l S", "stroke"),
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
        (
            "/Contents 4 0 R /Annots [<< /Subtype /Link >>]",
            "annotation",
        ),
        // Not viewed, but printed.
        ("/Contents 4 0 R /Annots [<< /F 36 >>]", "annotation"),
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
