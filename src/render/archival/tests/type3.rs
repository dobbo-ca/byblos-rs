//! Type 3 fonts. Object 5 is the font `/F`, and 6 to 8 are its glyphs for `A`, `B` and `C`. A glyph
//! space of 50 is 10 pixels at size 20, and the advance is 12.

use super::*;

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

const PAGE: &str = "/Resources << /Font << /F 5 0 R >> /XObject << /X 9 0 R >> \
                    /ExtGState << /H << /ca 0.5 >> /S << /CA 0.5 >> >> >>";

const FONT: &str = "/Subtype /Type3 /FontBBox [0 0 50 50] /FontMatrix [0.01 0 0 0.01 0 0] \
                    /Encoding << /Differences [32 /space 65 /a /b /c /d] >> \
                    /CharProcs << /a 6 0 R /b 7 0 R /c 8 0 R >> \
                    /FirstChar 65 /Widths [60 60 60 60]";

/// A square in the colour of the text, and one that is blue.
const SHAPE: &str = "60 0 0 0 50 50 d1 0 0 50 50 re f";
const COLORED: &str = "60 0 d0 0 0 1 rg 0 0 50 50 re f";

/// The font `dict` with [`SHAPE`], [`COLORED`] and `glyph`, and then `extra`.
fn font(dict: &str, glyph: &str, extra: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut objs = vec![format!("<< {dict} >>").into_bytes()];
    for content in [SHAPE, COLORED, glyph] {
        objs.push(stream_obj("", content.as_bytes()));
    }
    objs.extend_from_slice(extra);
    objs
}

/// The page that shows `show` at 10,20 in size 20, with `glyph` for `C`.
fn try_show(show: &str, glyph: &str) -> Result<Flat> {
    let content = format!("BT /F 20 Tf 10 20 Td {show} ET");
    try_flat(PAGE, &content, &font(FONT, glyph, &[]))
}

/// Asserts that `show` paints the rectangles x, y, width, height, y up, in black.
fn assert_boxes(show: &str, glyph: &str, boxes: &[[i64; 4]]) {
    let f = try_show(show, glyph).unwrap_or_else(|e| panic!("{show} {glyph}: {e}"));
    assert_ink(&f, &format!("{show} {glyph}"), |px, py| {
        let inside = |b: &[i64; 4]| {
            let [x, y, w, h] = *b;
            (x..x + w).contains(&px) && (y..y + h).contains(&(99 - py))
        };
        boxes.iter().any(inside)
    });
}

#[test]
fn a_glyph_lies_where_the_text_is() {
    let at = |x: i64, y: i64| [x, y, 10, 10];
    let cases = [
        ("(AA) Tj", vec![at(10, 20), at(22, 20)]),
        // A space without a glyph, and without a width.
        ("(A A) Tj", vec![at(10, 20), at(22, 20)]),
        ("2 Tc (AA) Tj", vec![at(10, 20), at(24, 20)]),
        ("[(A) -500 (A)] TJ", vec![at(10, 20), at(32, 20)]),
        ("5 Ts (A) Tj", vec![at(10, 25)]),
        ("50 Tz (AA) Tj", vec![[10, 20, 5, 10], [16, 20, 5, 10]]),
        ("0 1 -1 0 50 60 Tm (AA) Tj", vec![at(40, 60), at(40, 72)]),
        // The mode has no part in it.
        ("1 Tr (A) Tj", vec![at(10, 20)]),
        ("2 Tr (A) Tj", vec![at(10, 20)]),
    ];
    for (show, boxes) in cases {
        assert_boxes(show, "", &boxes);
    }
    // The font turned upside down, and with an origin of its own.
    let dict = FONT.replace("[0.01 0 0 0.01 0 0]", "[0.01 0 0 -0.01 0.5 0]");
    let content = "BT /F 20 Tf 10 20 Td (A) Tj ET";
    let f = try_flat(PAGE, content, &font(&dict, "", &[])).unwrap();
    assert_ink(&f, "turned", |x, y| {
        (20..30).contains(&x) && (80..90).contains(&y)
    });
}

#[test]
fn a_glyph_says_whether_it_has_colours() {
    let f = try_show("1 0 0 rg (AB) Tj 0 g (A) Tj", "").unwrap();
    let row = [15, 27, 39].map(|x| rgb(&f, x, 75));
    assert_eq!(row, [RED, BLUE, BLACK]);

    let whole = [[10, 20, 10, 10]];
    // With d0 it starts with the colour of the text all the same.
    assert_boxes("(C) Tj", "60 0 d0 0 0 50 50 re f", &whole);
    // A stencil has no colour of its own.
    let stencil = "50 0 0 50 0 0 cm BI /W 1 /H 1 /IM true /F /AHx ID 00> EI";
    assert_boxes("(C) Tj", &format!("60 0 0 0 9 9 d1 {stencil}"), &whole);
    // The box is not a clip, and a glyph can be empty.
    assert_boxes("(C) Tj", "60 0 0 0 1 1 d1 0 0 50 50 re f", &whole);
    assert_boxes("(C) Tj", "60 0 0 0 0 0 d1", &[]);
    assert_boxes("(C) Tj", "", &[]);

    // A line has the colour for strokes or that of the text, so the two must be the same.
    let line = "60 0 0 0 50 50 d1 50 w 0 25 m 50 25 l S";
    assert_boxes("(C) Tj", line, &whole);
    let f = try_show("1 0 0 rg 1 0 0 RG (C) Tj", line).unwrap();
    assert_eq!(rgb(&f, 15, 75), RED);
    let got = try_show("1 0 0 rg (C) Tj", line);
    assert_eq!(got, refused("glyph-color"));
    let own = line.replace("0 0 50 50 d1", "d0 0 0 1 RG");
    let f = try_show("1 0 0 rg (C) Tj", &own).unwrap();
    assert_eq!(rgb(&f, 15, 75), BLUE);
}

#[test]
fn the_state_of_a_glyph_ends_with_it() {
    let glyph = "60 0 d0 q 0 1 0 rg 9 w 1 0 0 1 99 99 cm 0 0 1 1 re W n";
    assert_boxes("(CA) Tj", glyph, &[[22, 20, 10, 10]]);
    // A path of the page that is under construction stays.
    let content = "50 50 m 60 50 l BT /F 20 Tf 10 20 Td (A) Tj ET 60 60 l 50 60 l f";
    let f = try_flat(PAGE, content, &font(FONT, "", &[])).unwrap();
    assert_ink(&f, "path", |x, y| {
        let glyph = (10..20).contains(&x) && (70..80).contains(&y);
        glyph || (50..60).contains(&x) && (40..50).contains(&y)
    });
}

#[test]
fn a_glyph_has_the_resources_of_its_font_or_of_the_page() {
    let form = |x: i64| {
        let content = format!("{x} 0 25 50 re f");
        stream_obj("/Subtype /Form /BBox [0 0 50 50]", content.as_bytes())
    };
    let extra = [form(0), form(25)];
    let content = "BT /F 20 Tf 10 20 Td (C) Tj ET";
    let own = format!("{FONT} /Resources << /XObject << /X 10 0 R >> >>");
    for (dict, left) in [(FONT, 10), (own.as_str(), 15)] {
        let objs = font(dict, "60 0 d0 /X Do", &extra);
        let f = try_flat(PAGE, content, &objs).unwrap();
        assert_ink(&f, dict, |x, y| {
            (left..left + 5).contains(&x) && (70..80).contains(&y)
        });
    }
    let got = try_flat(PAGE, content, &font(FONT, "60 0 d0 /Y Do", &extra));
    assert_eq!(got, refused("resource"));
}

#[test]
fn a_glyph_can_show_text() {
    let nested = "60 0 0 0 50 50 d1 BT /F 100 Tf (A) Tj ET";
    assert_boxes("(C) Tj", nested, &[[10, 20, 10, 10]]);
    // Whether it starts with the text state of the page is not settled.
    for state in ["2 Tc", "2 Tw", "2 Ts", "50 Tz", "1 Tr"] {
        let got = try_show(&format!("{state} (C) Tj"), nested);
        assert_eq!(got, refused("text-state"), "{state}");
        assert!(try_show(&format!("{state} (A) Tj"), nested).is_ok());
    }
    // The same for its leading, which counts only when the glyph starts a line with it.
    assert!(try_show("14 TL (C) Tj", nested).is_ok());
    for op in ["T*", "(A) '", "0 0 (A) \""] {
        let glyph = format!("60 0 0 0 50 50 d1 BT /F 100 Tf {op} ET");
        let got = try_show("14 TL (C) Tj", &glyph);
        assert_eq!(got, refused("text-state"), "{op}");
        assert!(try_show("(C) Tj", &glyph).is_ok(), "{op}");
        let own = glyph.replace("100 Tf", "100 Tf 5 TL");
        assert!(try_show("14 TL (C) Tj", &own).is_ok(), "{op}");
    }
    let got = try_show("(C) Tj", "60 0 d0 BT (A) Tj ET");
    assert_eq!(got, refused("font"));
    // Without an end.
    let got = try_show("(C) Tj", "60 0 d0 BT /F 100 Tf (C) Tj ET");
    assert_eq!(got, refused("form-depth"));
}

#[test]
fn glyphs_that_cannot_be_drawn_are_refused() {
    let image = "BI /W 1 /H 1 /CS /G /BPC 8 /F /AHx ID 00> EI";
    let shape = "60 0 0 0 50 50 d1";
    let shapes = [
        // It must start with what it is.
        ("0 0 50 50 re f".to_string(), "glyph"),
        ("q 60 0 d0 Q".to_string(), "glyph"),
        (image.to_string(), "glyph"),
        ("60 d0".to_string(), "operand"),
        ("60 0 d1".to_string(), "operand"),
        ("60 0 d0 60 0 d0".to_string(), "operator"),
        (format!("{shape} 0 g"), "glyph-color"),
        (format!("{shape} /X sh"), "glyph-color"),
        (format!("{shape} {image}"), "glyph-color"),
        (format!("{shape} 0 0 9"), "content-end"),
    ];
    for (glyph, what) in shapes {
        assert_eq!(try_show("(C) Tj", &glyph), refused(what), "{glyph}");
    }
    // The start of a glyph is nowhere else, not in a form of it either.
    assert_eq!(try_flat("", "60 0 d0", &[]), refused("operator"));
    let form = stream_obj("/Subtype /Form /BBox [0 0 9 9]", b"60 0 d0");
    let objs = font(FONT, "60 0 d0 /X Do", &[form]);
    let got = try_flat(PAGE, "BT /F 20 Tf (C) Tj ET", &objs);
    assert_eq!(got, refused("operator"));

    let shows = [
        // A code without a glyph, and one without a name.
        ("(D) Tj", "glyph"),
        ("(Z) Tj", "glyph"),
        // Editions differ on the first, and viewers on the others.
        ("3 Tr (A) Tj", "text-mode"),
        ("4 Tr (A) Tj", "text-mode"),
        ("7 Tr (A) Tj", "text-mode"),
        ("0 Tz (A) Tj", "text-matrix"),
        // What is not opaque would have to be put together first.
        ("/H gs (A) Tj", "glyph-alpha"),
        ("/S gs (A) Tj", "glyph-alpha"),
    ];
    for (show, what) in shows {
        assert_eq!(try_show(show, ""), refused(what), "{show}");
    }
}

#[test]
fn type_3_fonts_that_cannot_be_read_are_refused() {
    let without = |key: &str| FONT.replace(key, "/Other");
    let matrix = |m: &str| FONT.replace("0.01 0 0 0.01 0 0", m);
    let cases = [
        (without("/FontMatrix"), "font"),
        (without("/CharProcs"), "font"),
        (without("/Widths"), "font-widths"),
        (without("/Encoding"), "glyph"),
        (matrix("1"), "font"),
        (matrix("0.01 0.01 0 0.01 0 0"), "font-matrix"),
        (matrix("0.01 0 0 0 0 0"), "text-matrix"),
        (FONT.replace("/a 6 0 R", "/a << >>"), "glyph"),
        (FONT.replace("/a 6 0 R", "/a 5 0 R"), "glyph"),
        (FONT.replace("/a 6 0 R", "/a 99 0 R"), "resource"),
        (format!("{FONT} /Resources 7"), "font"),
    ];
    for (dict, what) in cases {
        let content = "BT /F 20 Tf 10 20 Td (A) Tj ET";
        let got = try_flat(PAGE, content, &font(&dict, "", &[]));
        assert_eq!(got, refused(what), "{dict}");
    }
}

#[test]
fn looking_for_the_resources_of_a_font_is_work() {
    let keys: String = (0..2000).map(|i| format!("/K{i} 0 ")).collect();
    let dict = format!("{FONT} {keys}");
    let content = format!("BT /F 20 Tf {} ET", "()Tj ".repeat(1000));
    let data = pdf(PAGE, &content, &font(&dict, "", &[]));
    let lim = Limits {
        max_raster_work: 2_000_000,
        ..Limits::default()
    };
    assert_eq!(flatten_with(data, 72.0, &lim), refused("raster-work"));
}

#[test]
fn each_glyph_is_work_but_no_form() {
    let content = format!("BT /F 20 Tf 10 20 Td ({}) Tj ET", "A".repeat(100));
    let run = |lim: Limits| flatten_with(pdf(PAGE, &content, &font(FONT, "", &[])), 72.0, &lim);
    let one = Limits {
        max_form_invocations: 1,
        ..Limits::default()
    };
    assert!(run(one).is_ok());
    let work = Limits {
        max_raster_work: 100_000,
        ..Limits::default()
    };
    assert_eq!(run(work), refused("raster-work"));
}

#[test]
fn a_glyph_that_paints_with_transparency_cannot_knock_out() {
    let got = try_show("-6 Tc (CC) Tj", "60 0 d0 /H gs 0 0 50 50 re f");
    assert_eq!(got, refused("knockout-group"));
}
