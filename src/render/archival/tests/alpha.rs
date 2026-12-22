//! Constant alpha. `/H` sets both constants to a half.

use super::*;

/// Black at a half on white, and that again on itself.
const HALF: [u8; 3] = [127; 3];
const TWICE: [u8; 3] = [63; 3];
const RED: [u8; 3] = [255, 0, 0];
const HALF_RED: [u8; 3] = [255, 127, 127];
/// White at a half on red.
const PINK: [u8; 3] = [255, 128, 128];

/// `/X` is object 5.
const PAGE: &str = "/Resources << /XObject << /X 5 0 R >> \
                    /Font << /F << /Subtype /Type1 /BaseFont /Helvetica >> >> \
                    /ExtGState << /H << /ca 0.5 /CA 0.5 >> /O << /ca 2 /CA 1 >> /N << /ca null >> \
                    /F << /ca 0.5 >> /S << /CA 0.5 >> /Z << /CA 0 >> \
                    /T << /TK false >> /A << /AIS true >> >> >>";

fn try_page(content: &str, extra: &[Vec<u8>]) -> Result<Flat> {
    try_flat(PAGE, content, extra)
}

fn page(content: &str) -> Flat {
    try_page(content, &[]).unwrap_or_else(|e| panic!("{content}: {e}"))
}

#[test]
fn a_paint_that_is_not_opaque_marks_each_pixel_once() {
    let circle = "140 50 m 140 72.1 122.1 90 100 90 c 77.9 90 60 72.1 60 50 c \
                  60 27.9 77.9 10 100 10 c 122.1 10 140 27.9 140 50 c";
    let cases = [
        "10 20 30 40 re f".to_string(),
        "10.5 20.5 30.2 40 re 20 30 60 40 re f".to_string(),
        "10 10 80 80 re 30 30 40 40 re f*".to_string(),
        "10 50 100 0 re f".to_string(),
        "10 10 m 90 90 l 90 10 l 10 90 l h f".to_string(),
        format!("{circle} f"),
        "10 10 m 90 10 l 10 90 l h W n 0 0 200 100 re f".to_string(),
        // The pieces of a stroke overlap at joins, at caps and where it crosses itself.
        "20 w 1 j 1 J 20 20 m 100 20 l 100 60 l 40 60 l 40 5 l S".to_string(),
        "20 w 2 J 100 50 m 110 50 l 100 50 l 90 50 l S".to_string(),
        "10 w 2 J [12 4] 0 d 20 20 m 100 20 l 100 80 l s".to_string(),
        "0 w 10 10 m 150 90 l 10 90 l s".to_string(),
        format!("30 w {circle} s"),
        // The glyphs overlap, and are one object with each other.
        "BT /F 60 Tf -20 Tc 10 20 Td (HOH) Tj 10 0 Td (H) Tj ET".to_string(),
    ];
    for content in &cases {
        let (opaque, half) = (page(content), page(&format!("/H gs {content}")));
        assert_eq!(half.class, Class::Gray, "{content}");
        for (x, y) in (0..200).flat_map(|x| (0..100).map(move |y| (x, y))) {
            let want = if rgb(&opaque, x, y) == BLACK {
                HALF
            } else {
                WHITE
            };
            assert_eq!(rgb(&half, x, y), want, "{content}: {x},{y}");
        }
    }
}

#[test]
fn paints_mix_with_what_is_below() {
    let square = "0 0 50 100 re f";
    let line = "100 w 0 50 m 50 50 l S";
    let cases = [
        (format!("/H gs {square} {square}"), TWICE),
        (format!("/H gs {square} {line}"), TWICE),
        (format!("1 0 0 rg {square} 1 g /H gs {square}"), PINK),
        // One constant is for fills, and the other for strokes.
        (format!("/F gs {square}"), HALF),
        (format!("/F gs {line}"), BLACK),
        (format!("/S gs {square}"), BLACK),
        (format!("/S gs {line}"), HALF),
        // What a paint of no opacity leaves.
        (format!("/Z gs {line}"), WHITE),
        // It is saved, can be set back, and is not more than 1.
        (format!("q /H gs Q {square}"), BLACK),
        (format!("/H gs /O gs {square}"), BLACK),
        (format!("/H gs /N gs {square}"), HALF),
    ];
    for (content, want) in cases {
        let f = page(&content);
        assert_eq!(rgb(&f, 25, 50), want, "{content}");
        assert_eq!(rgb(&f, 150, 50), WHITE, "{content}");
    }
}

#[test]
fn a_stroke_replaces_the_fill_of_its_path() {
    let path = "1 0 0 rg 10 w 30 30 50 50 re";
    // The outside of the line, its inside over the fill, and the fill.
    let cases = [
        ("/H", [HALF, HALF, HALF_RED]),
        ("/S", [HALF, HALF, RED]),
        ("/F", [BLACK, BLACK, HALF_RED]),
    ];
    for (gs, want) in cases {
        for op in ["B", "B*", "b", "b*"] {
            let f = page(&format!("{gs} gs {path} {op}"));
            let got = [27, 34, 35].map(|x| rgb(&f, x, 45));
            assert_eq!(got, want, "{gs} {op}");
            assert_eq!(rgb(&f, 24, 45), WHITE, "{gs} {op}");
        }
    }
    let got = try_page(&format!("/Z gs {path} B"), &[]);
    assert_eq!(got, refused("constant-alpha"));
}

#[test]
fn an_image_has_the_alpha_of_a_fill() {
    let gray = "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    let soft = format!("{gray} /SMask 6 0 R");
    let stencil = "/Subtype /Image /Width 1 /Height 1 /ImageMask true";
    let cases = [
        (gray, "/H", HALF),
        (gray, "/F", HALF),
        (gray, "/S", BLACK),
        (stencil, "/H", HALF),
        // The two are multiplied.
        (soft.as_str(), "/S", HALF),
        (soft.as_str(), "/H", [191; 3]),
    ];
    for (dict, gs, want) in cases {
        let extra = [stream_obj(dict, &[0]), stream_obj(gray, &[128])];
        let f = try_page(&format!("{gs} gs 100 0 0 100 0 0 cm /X Do"), &extra);
        let f = f.unwrap_or_else(|e| panic!("{dict} {gs}: {e}"));
        assert_eq!(rgb(&f, 50, 50), want, "{dict} {gs}");
    }
}

#[test]
fn glyphs_mix_when_the_text_says_so() {
    let text = "BT /F 60 Tf -30 Tc 10 20 Td (HH) Tj ET";
    let mixed = |f: &Flat| {
        let (pixels, _) = f.image.pix.as_chunks::<4>();
        pixels.iter().any(|p| p[..3] == TWICE)
    };
    assert!(!mixed(&page(&format!("/H gs {text}"))));
    assert!(mixed(&page(&format!("/H gs /T gs {text}"))));
    // Filled and stroked in one colour, a glyph is one paint.
    assert!(!mixed(&page(&format!("/H gs 4 w 2 Tr {text}"))));

    let cases = [
        "/H gs BT /F 60 Tf 10 20 Td 1 0 0 rg (H) Tj 0 g (H) Tj ET",
        "BT /F 60 Tf 10 20 Td (H) Tj /H gs (H) Tj ET",
        "/H gs BT /F 60 Tf 10 20 Td (H) Tj /O gs (H) Tj ET",
        // The stroke would have to take away the fill below it.
        "/H gs 1 0 0 rg BT /F 60 Tf 10 20 Td 2 Tr (H) Tj ET",
        "/H gs /T gs BT /F 60 Tf 10 20 Td 2 Tr (H) Tj ET",
        // A paint between the glyphs would cover the first, which the second then leaves out.
        "/H gs BT /F 60 Tf 10 20 Td (H) Tj /O gs 1 g 0 0 200 100 re f /H gs 0 g (H) Tj ET",
        "/H gs BT /F 60 Tf 10 20 Td (H) Tj 0 0 m 9 9 l S ET",
        "/H gs BT /F 60 Tf 10 20 Td (H) Tj /X Do ET",
        "/H gs BT /F 60 Tf 10 20 Td (H) Tj BI /W 1 /H 1 /CS /G /BPC 8 ID x EI ET",
    ];
    for content in cases {
        let got = try_page(content, &[]);
        assert_eq!(got, refused("text-knockout"), "{content}");
    }
    // Opaque glyphs hide each other, and those of two text objects mix.
    page("BT /F 60 Tf 10 20 Td 1 0 0 rg (H) Tj 0 g (H) Tj ET");
    page("/H gs BT /F 60 Tf 1 0 0 rg (H) Tj ET BT /F 60 Tf 0 g (H) Tj ET");
}

#[test]
fn groups_under_alpha() {
    const SQUARE: &str = "0 0 100 100 re f";
    const LINE: &str = "100 w 0 50 m 100 50 l S";
    let half = format!("/H gs {SQUARE}");
    let plain = "/Group << /S /Transparency >>";
    let knockout = "/Group << /S /Transparency /K true >>";
    let cases = [
        // A form that is not a group takes the constants of the page.
        ("", "/H gs", SQUARE, Ok(HALF)),
        ("", "/H gs", LINE, Ok(HALF)),
        (plain, "", half.as_str(), Ok(HALF)),
        // A group starts with its own, and that for strokes is not the one it is painted with.
        (plain, "/S gs", LINE, Ok(BLACK)),
        (plain, "/H gs", SQUARE, Ok(HALF)),
        (knockout, "", SQUARE, Ok(BLACK)),
        (knockout, "", half.as_str(), Err("knockout-group")),
        ("/Group 7", "", SQUARE, Err("object")),
    ];
    for (group, gs, content, want) in cases {
        let dict = format!("/Subtype /Form /BBox [0 0 200 100] {group}");
        let form = stream_obj(&dict, content.as_bytes());
        let got = try_page(&format!("{gs} /X Do"), &[form]);
        let name = format!("{group} {gs} {content}");
        match want {
            Ok(color) => assert_eq!(rgb(&got.unwrap(), 50, 50), color, "{name}"),
            Err(what) => assert_eq!(got, refused(what), "{name}"),
        }
    }

    let on = |group: &str, content: &str| try_flat(&format!("{PAGE} {group}"), content, &[]);
    assert_eq!(on(knockout, &half), refused("knockout-group"));
    assert!(on(knockout, SQUARE).is_ok());
    assert!(on(plain, &half).is_ok());
    // Whether the constant is the shape of a paint matters where objects knock each other out.
    let got = try_page(&format!("/A gs {half}"), &[]);
    assert_eq!(got, refused("alpha-is-shape"));
    assert!(try_page("/A gs 0 0 9 9 re f", &[]).is_ok());

    // An image whose mask is not opaque is no different from a paint that is not.
    let gray = "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    let form = "/Subtype /Form /BBox [0 0 200 100]";
    let extra = [
        stream_obj(&format!("{form} {knockout}"), b"/I Do"),
        stream_obj(&format!("{gray} /SMask 7 0 R"), &[0]),
        stream_obj(gray, &[128]),
    ];
    let page = "/Resources << /XObject << /X 5 0 R /I 6 0 R >> >>";
    let got = try_flat(page, "/X Do", &extra);
    assert_eq!(got, refused("knockout-group"));
}

#[test]
fn the_map_of_marked_pixels_is_charged() {
    // The canvas is 1000 x 500, 2 MB, and the map is as large.
    let run = |content: &str, work: i64| {
        let lim = Limits {
            max_raster_work: work,
            ..Limits::default()
        };
        flatten_with(pdf(PAGE, content, &[]), 360.0, &lim)
    };
    assert!(run("0 0 1 1 re f", 60_000).is_ok());
    assert_eq!(run("/H gs 0 0 1 1 re f", 60_000), refused("raster-work"));
    // It is made once.
    let twice = "/H gs 0 0 1 1 re f 0 0 1 1 re f";
    assert!(run(twice, 100_000).is_ok());
}

#[test]
fn the_appearance_of_an_annotation_can_be_half_there() {
    let annot = "/Annots [<< /Subtype /Highlight /Rect [20 10 60 30] /AP << /N 5 0 R >> >>]";
    let dict = "/BBox [0 0 4 2] /Group << /S /Transparency >> \
                /Resources << /ExtGState << /H << /ca 0.5 >> >> >>";
    let form = stream_obj(dict, b"/H gs 1 0 0 rg 0 0 4 2 re f");
    let f = try_flat(annot, "0 0 40 100 re f", &[form]).unwrap();
    assert_eq!(rgb(&f, 30, 80), [128, 0, 0]);
    assert_eq!(rgb(&f, 50, 80), HALF_RED);
    assert_eq!((rgb(&f, 30, 60), rgb(&f, 50, 60)), (BLACK, WHITE));
}
