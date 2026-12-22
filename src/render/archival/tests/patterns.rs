//! Tiling patterns. The cell of most is 10 by 10 with ink on its columns 0 to 3.

use super::*;

/// `/P` is object 5, `/Q` object 6 and `/X` object 7. `/U` is for uncoloured patterns.
const PAGE: &str = "/Resources << /Pattern << /P 5 0 R /Q 6 0 R >> /XObject << /X 7 0 R >> \
                    /Font << /F << /Subtype /Type1 /BaseFont /Helvetica >> >> \
                    /ColorSpace << /U [/Pattern /DeviceRGB] /K [/Pattern /DeviceCMYK] >> \
                    /ExtGState << /H << /ca 0.5 /CA 0.5 >> /MUL << /BM /Multiply >> \
                    /A << /AIS true >> /OVER << /OP true >> >> >>";

const BOX: &str = "/BBox [0 0 10 10] /XStep 10 /YStep 10";
const BARS: &str = "0 0 4 10 re f";
const RED_BARS: &str = "1 0 0 rg 0 0 4 10 re f";
const USE: &str = "/Pattern cs /P scn";
const ALL: &str = "0 0 200 100 re f";
const RED: [u8; 3] = [255, 0, 0];

/// A coloured cell: `dict` extends its dictionary.
fn cell(dict: &str, content: &str) -> Vec<u8> {
    let dict = format!("/PatternType 1 /PaintType 1 /TilingType 1 {dict}");
    stream_obj(&dict, content.as_bytes())
}

/// An uncoloured cell of the usual size.
fn uncolored(content: &str) -> Vec<u8> {
    let dict = format!("/PatternType 1 /PaintType 2 /TilingType 2 {BOX}");
    stream_obj(&dict, content.as_bytes())
}

fn page(content: &str, extra: &[Vec<u8>]) -> Flat {
    try_flat(PAGE, content, extra).unwrap_or_else(|e| panic!("{content}: {e}"))
}

/// Whether column `x` has ink when the cell is at column `at`.
fn bar(x: i64, at: i64) -> bool {
    (x - at).rem_euclid(10) < 4
}

/// The same for steps of 10.5: tile i is at 10.5 i, rounded: 0, 11, 21, 32.
fn half_bar(x: i64) -> bool {
    (0..20).any(|i| (0..4).contains(&(x - (21 * i + 1) / 2)))
}

#[test]
fn tiles_lie_at_the_steps_of_the_pattern() {
    let step = |x: &str| format!("/BBox [0 0 10 10] /XStep {x} /YStep 10");
    let turned = format!("{BOX} /Matrix [0 1 -1 0 0 0]");
    let moved = format!("{BOX} /Matrix [1 0 0 1 3 0]");
    let small = "/BBox [4 0 0 4] /XStep 10 /YStep 10";
    let wide = "/BBox [0 0 15 10] /XStep 10 /YStep 10";
    let huge = "/BBox [-1000000 -1000000 1000000 1000000] /XStep 2000000 /YStep -2000000";
    let tiny = "/BBox [0 0 0.5 0.5] /XStep 0.5 /YStep 0.5";
    let cases: [(&str, &str, fn(i64, i64) -> bool); 11] = [
        (BOX, BARS, |x, _| bar(x, 0)),
        (&moved, BARS, |x, _| bar(x, 3)),
        (&turned, BARS, |_, y| bar(99 - y, 0)),
        (&step("15"), BARS, |x, _| x % 15 < 4),
        (&step("-15"), BARS, |x, _| x % 15 < 4),
        (&step("10.5"), BARS, |x, _| half_bar(x)),
        // The box cuts the cell.
        (small, "0 0 99 99 re f", |x, y| bar(x, 0) && bar(99 - y, 0)),
        // The tiles overlap: column 12 of the cell is column 2 of the next one.
        (wide, "0 0 2 10 re 12 0 1 10 re f", |x, _| x % 10 < 3),
        // Far larger than the page, and smaller than a pixel.
        (huge, "0 0 50 100 re f", |x, _| x < 50),
        (tiny, "0 0 1 1 re f", |_, _| true),
        // There is nothing in the cell.
        (BOX, "", |_, _| false),
    ];
    for (dict, content, ink) in cases {
        let f = page(&format!("{USE} {ALL}"), &[cell(dict, content)]);
        assert_ink(&f, &format!("{dict} {content}"), ink);
    }
}

#[test]
fn a_sheared_or_turned_cell_is_exact() {
    // Bands at 45 degrees: the x of a point in the pattern is half the sum of its coordinates.
    let dict = format!("{BOX} /Matrix [1 1 -1 1 100 0]");
    let turned = cell(&dict, "0 0 5 10 re f");
    let f = page(&format!("{USE} {ALL}"), &[turned]);
    for (x, y) in (0..200).flat_map(|x| (0..100).map(move |y| (x, y))) {
        let at = ((x - y) as f64 / 2.0).rem_euclid(10.0);
        // A tile is off by half a pixel on each axis at most, and marks what it touches.
        if (1.1..3.9).contains(&at) {
            assert_eq!(rgb(&f, x, y), BLACK, "{x},{y}");
        } else if (6.1..8.9).contains(&at) {
            assert_eq!(rgb(&f, x, y), WHITE, "{x},{y}");
        }
    }
    // Cells that touch leave no gap, whatever their angle and size.
    for matrix in ["1.03 0.31 -0.2 0.97 0.4 0.3", "0.37 0 0.11 0.37 0 0"] {
        let full = cell(&format!("{BOX} /Matrix [{matrix}]"), "0 0 10 10 re f");
        let f = page(&format!("{USE} {ALL}"), &[full]);
        assert_ink(&f, matrix, |_, _| true);
    }
}

#[test]
fn the_space_of_a_pattern_is_that_of_the_stream_it_is_named_in() {
    let form = |content: &str| {
        let dict = "/Subtype /Form /BBox [0 0 200 100] /Matrix [1 0 0 1 3 0]";
        stream_obj(dict, content.as_bytes())
    };
    let bars = cell(BOX, BARS);
    let draw = |content: &str, inside: &str| {
        let extra = [bars.clone(), cell(BOX, ""), form(inside)];
        page(content, &extra)
    };
    // The matrix of the page when it is named has no part in it.
    let f = draw(&format!("2 0 0 2 9 9 cm {USE} -9 -9 110 60 re f"), "");
    assert_ink(&f, "cm", |x, _| bar(x, 0));
    // Named in a form, and before it.
    let f = draw("/X Do", &format!("{USE} {ALL}"));
    assert_ink(&f, "in the form", |x, _| x >= 3 && bar(x, 3));
    let f = draw(&format!("{USE} /X Do"), ALL);
    assert_ink(&f, "before the form", |x, _| x >= 3 && bar(x, 0));
    // A pattern in a cell twice as large.
    let outer = cell(
        &format!("{BOX} /Matrix [2 0 0 2 0 0]"),
        "/Pattern cs /Q scn 0 0 10 10 re f",
    );
    let inner = cell("/BBox [0 0 5 5] /XStep 5 /YStep 5", "0 0 2 5 re f");
    let f = page(&format!("{USE} {ALL}"), &[outer, inner]);
    assert_ink(&f, "nested", |x, _| bar(x, 0));
}

#[test]
fn every_paint_can_have_a_pattern() {
    let paints = [
        "10 20 30 40 re f",
        "10 10 m 90 10 l 10 90 l h f*",
        "20 w 1 j 20 20 m 100 20 l 100 60 l 40 60 l s",
        "10 w [12 4] 0 d 30 30 50 50 re B",
        "BT /F 60 Tf -5 Tc 10 20 Td (HOH) Tj ET",
        "q 100 20 -20 60 40 10 cm /X Do Q",
        "10 10 m 90 10 l 10 90 l h W n 0 0 200 100 re f",
    ];
    let stencil = "/Subtype /Image /Width 4 /Height 2 /ImageMask true";
    let stencil = stream_obj(stencil, &[0x50, 0xa0]);
    let both = "/Pattern cs /P scn /Pattern CS /P SCN";
    let tinted = "/U cs 1 0 0 /P scn /U CS 1 0 0 /P SCN";
    for paint in paints {
        let extra = [cell(BOX, RED_BARS), vec![b'7'], stencil.clone()];
        let solid = page(paint, &extra);
        let colored = page(&format!("{both} {paint}"), &extra);
        let extra = [uncolored(BARS), vec![b'7'], stencil.clone()];
        let given = page(&format!("{tinted} {paint}"), &extra);
        for (x, y) in (0..200).flat_map(|x| (0..100).map(move |y| (x, y))) {
            let inked = rgb(&solid, x, y) == BLACK && bar(x, 0);
            let want = if inked { RED } else { WHITE };
            assert_eq!(rgb(&colored, x, y), want, "{paint}: {x},{y}");
            assert_eq!(rgb(&given, x, y), want, "{paint}: {x},{y}, uncoloured");
        }
    }
}

#[test]
fn an_uncoloured_cell_has_the_colour_of_its_paint() {
    let content = "/U cs 1 0 0 /P scn 0 0 100 100 re f 0 1 0 /P scn 100 0 100 100 re f";
    let f = page(content, &[uncolored("0 0 4 10 re f 4 w 6 0 m 6 10 l S")]);
    let got = [2, 7, 9, 102, 107, 109].map(|x| rgb(&f, x, 50));
    let green = [0, 255, 0];
    assert_eq!(got, [RED, RED, WHITE, green, green, WHITE]);

    let named = [
        "0 g",
        "0 0 0 1 K",
        "/DeviceGray cs",
        "0 sc",
        "/S sh",
        "BI /W 1 /H 1 /BPC 8 /CS /G ID x EI",
    ];
    let paint = format!("/U cs 1 0 0 /P scn {ALL}");
    for content in named {
        let got = try_flat(PAGE, &paint, &[uncolored(content)]);
        assert_eq!(got, refused("pattern-color"), "{content}");
    }
}

#[test]
fn a_cell_that_is_not_opaque_is_one_object_with_its_tiles() {
    let half = "/H gs 0 0 10 10 re f";
    let wide = "/H gs 0 0 20 10 re f";
    let overlaps = "/BBox [0 0 20 10] /XStep 10 /YStep 10";
    let text = "BT /F 60 Tf -20 Tc 10 20 Td (HOH) Tj ET";
    let uneven = "/H gs 0 0 10.5 10 re f";
    let abuts = "/BBox [0 0 10.5 10] /XStep 10.5 /YStep 10";
    // A line that crosses itself, and glyphs that overlap, have the pattern once.
    let line = "20 w 100 0 m 100 100 l 60 100 l 60 50 l 150 50 l S";
    let cases = [
        (BOX, half, format!("{USE} {ALL}"), 127),
        (BOX, half, format!("{USE} /H gs {ALL}"), 191),
        (BOX, half, format!("/Pattern CS /P SCN {line}"), 127),
        (BOX, half, format!("{USE} {text}"), 127),
        (overlaps, wide, format!("{USE} {ALL}"), 63),
        // Tiles that only touch, and share a column of pixels.
        (abuts, uneven, format!("{USE} {ALL}"), 127),
        // What is opaque in it is painted at the alpha of the page.
        (BOX, "0 0 10 10 re f", format!("{USE} /H gs {ALL}"), 127),
    ];
    for (dict, content, paint, want) in cases {
        let f = page(&paint, &[cell(dict, content)]);
        let (pixels, _) = f.image.pix.as_chunks::<4>();
        let count = |v: u8| pixels.iter().filter(|p| p[..3] == [v; 3]).count();
        assert!(count(want) > 0, "{content} {paint}");
        let all = count(want) + count(255);
        assert_eq!(all, pixels.len(), "{content} {paint}");
    }
}

#[test]
fn the_fill_shows_in_the_holes_of_a_stroke() {
    let path = "0 1 0 rg /Pattern CS /P SCN 10 w 30 30 50 50 re";
    let green = [0, 255, 0];
    // Column 28 is outside the path, and 33 and 34 are under the inside of the line.
    let cases = [
        ("", [WHITE, RED, green]),
        ("/H gs", [WHITE, [255, 127, 127], [127, 255, 127]]),
    ];
    for (gs, want) in cases {
        let f = page(&format!("{gs} {path} B"), &[cell(BOX, RED_BARS)]);
        assert_eq!([28, 33, 34].map(|x| rgb(&f, x, 50)), want, "{gs}");
    }
}

#[test]
fn patterns_that_cannot_be_drawn_are_refused() {
    let half = "/H gs 0 0 9 9 re f";
    let used = format!("{USE} {ALL}");
    let paint = used.as_str();
    let cases = [
        // The dictionary.
        ("", "", paint, "pattern"),
        ("/BBox [0 0 9 9] /XStep 9", "", paint, "pattern"),
        ("/BBox [0 0 9 9] /XStep 0 /YStep 9", "", paint, "pattern"),
        ("/BBox [0 0 9 0] /XStep 9 /YStep 9", "", paint, "pattern"),
        ("/BBox [0 0 9] /XStep 9 /YStep 9", "", paint, "pattern"),
        (
            "/BBox [0 0 9 9] /XStep 9 /YStep 9 /Matrix [1 0 0 0 0 0]",
            "",
            paint,
            "coordinate",
        ),
        // The operands.
        (BOX, "", "/Pattern cs scn", "operand"),
        (BOX, "", "/Pattern cs 1 scn", "operand"),
        (BOX, "", "/Pattern cs 1 /P scn", "operand"),
        (BOX, "", "/U cs 1 0 0 /P scn", "operand"),
        (BOX, "", "/P /P scn", "operand"),
        (BOX, "", "/Pattern cs 0 0 9 9 re f", "pattern"),
        (BOX, "", "/Pattern CS 0 0 9 9 re S", "pattern"),
        (
            BOX,
            "",
            "BT /F 9 Tf (H) Tj /Pattern cs (H) Tj ET",
            "pattern",
        ),
        // The content.
        (BOX, "0 0 9", paint, "content-end"),
        (BOX, "/P gs", paint, "resource"),
        (BOX, paint, paint, "form-depth"),
        (BOX, "/MUL gs", paint, "pattern-blend"),
        // What is below a paint that is not opaque.
        (
            BOX,
            half,
            "/A gs /Pattern cs /P scn 0 0 9 9 re f",
            "alpha-is-shape",
        ),
        (
            BOX,
            half,
            "BT /F 9 Tf (H) Tj /Pattern cs /P scn (H) Tj ET",
            "text-knockout",
        ),
        (
            BOX,
            "",
            "/OVER gs /Pattern cs /P scn 0 0 9 9 re f",
            "overprint",
        ),
        // Steps far too small, and a cell far too large.
        (
            "/BBox [0 0 9 9] /XStep 0.0001 /YStep 0.0001",
            "",
            paint,
            "raster-work",
        ),
        (
            "/BBox [0 0 100000 10] /XStep 10 /YStep 10",
            "",
            paint,
            "raster-side",
        ),
    ];
    for (dict, content, paint, what) in cases {
        let got = try_flat(PAGE, paint, &[cell(dict, content)]);
        assert_eq!(got, refused(what), "{dict} {content} {paint}");
    }

    let knockout = format!("{PAGE} /Group << /S /Transparency /K true >>");
    let got = try_flat(&knockout, paint, &[cell(BOX, half)]);
    assert_eq!(got, refused("knockout-group"));
    assert!(try_flat(&knockout, paint, &[cell(BOX, BARS)]).is_ok());

    // The kind of the pattern, and uncoloured ones.
    let kind = format!("/PatternType 3 /PaintType 1 {BOX}");
    let got = try_flat(PAGE, paint, &[stream_obj(&kind, b"")]);
    assert_eq!(got, refused("pattern"));
    let kind = format!("/PatternType 1 /PaintType 3 {BOX}");
    let got = try_flat(PAGE, paint, &[stream_obj(&kind, b"")]);
    assert_eq!(got, refused("pattern"));
    let cases = [
        (paint, "pattern"),
        ("/U cs 1 0 /P scn", "operand"),
        ("/U cs /P scn", "operand"),
        ("/OVER gs /K cs 0 0 0 1 /P scn 0 0 9 9 re f", "overprint"),
    ];
    for (paint, what) in cases {
        let got = try_flat(PAGE, paint, &[uncolored(BARS)]);
        assert_eq!(got, refused(what), "{paint}");
    }
    let paint = "/OVER gs /U cs 0 0 0 /P scn 0 0 9 9 re f";
    assert!(try_flat(PAGE, paint, &[uncolored(BARS)]).is_ok());
}

#[test]
fn an_isolated_group_in_a_cell_can_blend() {
    let group = "/Subtype /Form /BBox [0 0 10 10] /Group << /S /Transparency /I true >>";
    let content = "0.5 g 0 0 10 10 re f /MUL gs 0 0 10 10 re f";
    let extra = [
        cell(BOX, "/X Do"),
        vec![b'7'],
        stream_obj(group, content.as_bytes()),
    ];
    // A gray of 128, multiplied by itself.
    let f = page(&format!("{USE} {ALL}"), &extra);
    assert_eq!(rgb(&f, 50, 50), [64; 3]);
}

#[test]
fn the_tiles_of_every_pixel_are_work() {
    let run = |set: &str, work: i64| {
        let lim = Limits {
            max_raster_work: work,
            ..Limits::default()
        };
        let data = pdf(PAGE, &format!("{set} {ALL}"), &[cell(BOX, BARS)]);
        flatten_with(data, 72.0, &lim)
    };
    // The page is 20000 pixels.
    assert!(run("", 30_000).is_ok());
    assert_eq!(run(USE, 30_000), refused("raster-work"));
    assert!(run(USE, 100_000).is_ok());
}
