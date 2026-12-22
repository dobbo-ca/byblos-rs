//! Blend modes, transparency groups and soft masks.
//!
//! The backdrop is 51, 153, 204 and the source 102, 204, 51. Multiplied they are 20, 122, 41.

use super::*;

const BACK: &str = "0.2 0.6 0.8 rg 0 0 100 100 re f";
const PAINT: &str = "0.4 0.8 0.2 rg 0 0 100 100 re f";
const SOURCE: [u8; 3] = [102, 204, 51];
const PRODUCT: [u8; 3] = [20, 122, 41];
/// The product and the source, each at a half over the backdrop.
const HALF_PRODUCT: [u8; 3] = [35, 137, 122];
const HALF_SOURCE: [u8; 3] = [77, 179, 127];
/// Black at a half on white.
const HALF: [u8; 3] = [127; 3];

/// `/X` is object 5, and the soft mask of `/L` object 6. `/H` is a half, `/O` opaque.
const PAGE: &str = "/Resources << /XObject << /X 5 0 R >> \
                    /Font << /F << /Subtype /Type1 /BaseFont /Helvetica >> >> \
                    /ExtGState << /H << /ca 0.5 /CA 0.5 >> /O << /ca 1 /CA 1 >> \
                    /MUL << /BM /Multiply >> /DIF << /BM /Difference >> /N << /BM /Normal >> \
                    /LIST << /BM [/New /Multiply /Screen] >> /NEW << /BM [/New] >> \
                    /NULL << /BM null >> /L << /SMask 6 0 R >> /NONE << /SMask /None >> >> >>";

const PLAIN: &str = "/Group << /S /Transparency >>";
const ISOLATED: &str = "/Group << /S /Transparency /I true >>";
const KNOCKOUT: &str = "/Group << /S /Transparency /K true >>";

fn form(group: &str, content: &str) -> Vec<u8> {
    let dict = format!("/Subtype /Form /BBox [0 0 200 100] {group}");
    stream_obj(&dict, content.as_bytes())
}

fn page(content: &str, extra: &[Vec<u8>]) -> Flat {
    try_flat(PAGE, content, extra).unwrap_or_else(|e| panic!("{content}: {e}"))
}

#[test]
fn a_paint_blends_with_what_is_below() {
    let line = "0.4 0.8 0.2 RG 100 w 0 50 m 100 50 l S";
    let image = "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceRGB";
    let image = [stream_obj(image, &SOURCE)];
    let draw = "100 0 0 100 0 0 cm /X Do";
    let cases = [
        (format!("{BACK} /MUL gs {PAINT}"), PRODUCT),
        (format!("{BACK} /MUL gs {line}"), PRODUCT),
        (format!("{BACK} /MUL gs {draw}"), PRODUCT),
        (format!("{BACK} /LIST gs {PAINT}"), PRODUCT),
        (format!("{BACK} /MUL gs /NULL gs {PAINT}"), PRODUCT),
        (format!("{BACK} /DIF gs {PAINT}"), [51, 51, 153]),
        (format!("{BACK} /MUL gs /H gs {PAINT}"), HALF_PRODUCT),
        (format!("{BACK} /MUL gs /H gs {draw}"), HALF_PRODUCT),
        (format!("{BACK} /MUL gs /N gs {PAINT}"), SOURCE),
        (format!("{BACK} q /MUL gs Q {PAINT}"), SOURCE),
        // The paper is not part of the page, so there is nothing to blend with.
        (format!("/MUL gs {PAINT}"), SOURCE),
        (format!("/DIF gs {PAINT}"), SOURCE),
        // Black at a half is below: half of the source is multiplied by it.
        (
            format!("/H gs 0 g 0 0 100 100 re f /O gs /MUL gs {PAINT}"),
            [51, 102, 25],
        ),
    ];
    for (content, want) in cases {
        let f = page(&content, &image);
        assert_eq!(rgb(&f, 50, 50), want, "{content}");
        assert_eq!(rgb(&f, 150, 50), WHITE, "{content}");
    }
    let got = try_flat(PAGE, "/NEW gs", &[]);
    assert_eq!(got, refused("blend-mode"));
}

#[test]
fn a_paint_that_blends_marks_each_pixel_once() {
    // A gray of 128, and that multiplied by itself once.
    let gray = "0.5 g 0.5 G 0 0 200 100 re f /MUL gs";
    let cases = [
        "20 w 1 j 1 J 20 20 m 100 20 l 100 60 l 40 60 l 40 5 l S",
        "BT /F 60 Tf -20 Tc 10 20 Td (HOH) Tj ET",
        // The stroke replaces the fill of its path.
        "10 w 30 30 50 50 re B",
    ];
    for content in cases {
        let f = page(&format!("{gray} {content}"), &[]);
        let (pixels, _) = f.image.pix.as_chunks::<4>();
        let count = |v: u8| pixels.iter().filter(|p| p[..3] == [v; 3]).count();
        assert!(count(64) > 0, "{content}");
        assert_eq!(count(64) + count(128), pixels.len(), "{content}");
    }
}

#[test]
fn a_group_is_one_object() {
    let pair = "0 g 0 0 60 100 re f 1 0 0 rg 40 0 60 100 re f";
    for group in [PLAIN, ISOLATED, KNOCKOUT] {
        let f = page("/H gs /X Do", &[form(group, pair)]);
        let got = [20, 50, 80, 150].map(|x| rgb(&f, x, 50));
        let red = [255, 127, 127];
        assert_eq!(got, [HALF, red, red, WHITE], "{group}");
    }
    // The clip of the page and the box of the group cut it.
    let turned = stream_obj(
        &format!("/Subtype /Form /BBox [0 0 40 40] /Matrix [1 1 -1 1 100 10] {ISOLATED}"),
        b"-99 -99 999 999 re f",
    );
    let f = page("0 0 200 50 re W n /H gs /X Do", &[turned]);
    let got = [(100, 60), (100, 40), (65, 85)].map(|(x, y)| rgb(&f, x, y));
    assert_eq!(got, [HALF, WHITE, WHITE]);
    // None of it is to be seen, but it still has to be sound.
    let outside = "300 0 9 9 re W n /H gs /X Do";
    let f = page(outside, &[form(ISOLATED, "/H gs 0 0 99 99 re f")]);
    assert_ink(&f, "outside", |_, _| false);
    let got = try_flat(PAGE, outside, &[form(ISOLATED, "/S sh")]);
    assert_eq!(got, refused("resource"));
}

#[test]
fn an_isolated_group_does_not_see_the_backdrop() {
    let multiply = format!("/MUL gs {PAINT}");
    let multiply = multiply.as_str();
    let half_black = "/H gs 0 g 0 0 100 100 re f";
    let cases = [
        (PLAIN, "", multiply, PRODUCT),
        (PLAIN, "/H gs", multiply, HALF_PRODUCT),
        (ISOLATED, "", multiply, SOURCE),
        (ISOLATED, "/H gs", multiply, HALF_SOURCE),
        // The mode of the group itself.
        (PLAIN, "/MUL gs", PAINT, PRODUCT),
        (ISOLATED, "/MUL gs", PAINT, PRODUCT),
        (ISOLATED, "/MUL gs /H gs", PAINT, HALF_PRODUCT),
        // The backdrop is taken out of the group again: a quarter of black.
        (PLAIN, "/H gs", half_black, [38, 115, 153]),
        (ISOLATED, "/H gs", half_black, [38, 115, 153]),
    ];
    for (group, gs, content, want) in cases {
        let f = page(&format!("{BACK} {gs} /X Do"), &[form(group, content)]);
        assert_eq!(rgb(&f, 50, 50), want, "{group} {gs} {content}");
        assert_eq!(rgb(&f, 150, 50), WHITE, "{group} {gs} {content}");
    }

    // A group in a group: the inner one sees what the outer one painted, and no more.
    let page_of = "/Resources << /XObject << /X 5 0 R /Y 6 0 R >> /ExtGState << \
                   /H << /ca 0.5 >> /MUL << /BM /Multiply >> >> >>";
    let inner = form(PLAIN, multiply);
    let nested = |below: &str, inside: &str| {
        let outer = form(ISOLATED, &format!("{inside} /H gs /Y Do"));
        let extra = [outer, inner.clone()];
        let f = try_flat(page_of, &format!("{below} /X Do"), &extra).unwrap();
        rgb(&f, 50, 50)
    };
    assert_eq!(nested("", BACK), HALF_PRODUCT);
    // The source at a half, less a step of rounding for each group.
    assert_eq!(nested(BACK, ""), [77, 178, 128]);
}

#[test]
fn what_is_not_opaque_in_a_knockout_group_is_refused() {
    let inside = [
        format!("/MUL gs {PAINT}"),
        format!("/L gs {PAINT}"),
        "/MUL gs /X Do".to_string(),
        "/H gs /X Do".to_string(),
    ];
    let group = form(PLAIN, PAINT);
    let extra = [form(ISOLATED, PAINT), mask("", "Alpha"), group];
    for content in inside {
        let page = format!("{PAGE} {KNOCKOUT}");
        let got = try_flat(&page, &content, &extra);
        assert_eq!(got, refused("knockout-group"), "{content}");
    }
}

/// A soft mask whose group is object 7.
fn mask(entries: &str, kind: &str) -> Vec<u8> {
    format!("<< /Type /Mask /S /{kind} /G 7 0 R {entries} >>").into_bytes()
}

const GRAY: &str = "/Group << /S /Transparency /CS /DeviceGray >>";
const SQUARE: &str = "0 g 0 0 200 100 re f";

/// The page at the columns 25, 75 and 150.
fn columns(f: &Flat) -> [u8; 3] {
    [25, 75, 150].map(|x| {
        let [r, g, b] = rgb(f, x, 50);
        assert_eq!((r, g), (g, b), "{x}");
        r
    })
}

#[test]
fn a_soft_mask_is_the_alpha_of_what_is_painted() {
    let steps = "1 g 0 0 50 100 re f 0.5 g 50 0 50 100 re f";
    let alphas = "0 g 0 0 50 100 re f /H gs 50 0 50 100 re f";
    let green = "0 1 0 rg 0 0 50 100 re f";
    let invert = "/TR << /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>";
    let rgb_group = "/Group << /S /Transparency /I true /CS /DeviceRGB >>";
    let lone_gray = "/Group << /S /Transparency /I true /CS /DeviceGray >>";
    let multiply = "/MUL gs 0.5 g 0 0 100 100 re f";
    let cases = [
        ("Luminosity", "", GRAY, steps, [0, 127, 255]),
        ("Luminosity", "/BC [0]", GRAY, steps, [0, 127, 255]),
        ("Luminosity", "/BC [1]", GRAY, steps, [0, 127, 0]),
        ("Luminosity", "/TR /Identity", GRAY, steps, [0, 127, 255]),
        ("Luminosity", invert, GRAY, steps, [255, 128, 0]),
        // 0.59 of 255 is 150.
        ("Luminosity", "", rgb_group, green, [105, 255, 255]),
        ("Luminosity", "/BC [0 1 0]", rgb_group, "", [105; 3]),
        // The group is over /BC, and sees it unless it is isolated.
        ("Luminosity", "/BC [0.5]", GRAY, multiply, [191, 191, 127]),
        ("Luminosity", "/BC [0.5]", lone_gray, multiply, [127; 3]),
        ("Alpha", "", GRAY, alphas, [0, 127, 255]),
        ("Alpha", "", ISOLATED, alphas, [0, 127, 255]),
        ("Alpha", "/BC [1]", GRAY, alphas, [0, 127, 255]),
        ("Alpha", invert, GRAY, alphas, [255, 128, 0]),
        // Black is as good as any other colour.
        ("Alpha", "", GRAY, steps, [0, 0, 255]),
    ];
    for (kind, entries, group, content, want) in cases {
        let extra = [
            form(PLAIN, SQUARE),
            mask(entries, kind),
            form(group, content),
        ];
        let name = format!("{kind} {entries} {group} {content}");
        // A path and a group.
        for paint in [SQUARE, "/X Do"] {
            let f = page(&format!("/L gs {paint}"), &extra);
            assert_eq!(columns(&f), want, "{name}: {paint}");
        }
        let f = page(&format!("/L gs /NONE gs {SQUARE}"), &extra);
        assert_eq!(columns(&f), [0; 3], "{name}");
    }
}

#[test]
fn a_soft_mask_has_the_matrix_and_the_clip_of_its_gs() {
    let steps = "1 g 0 0 50 100 re f 0.5 g 50 0 50 100 re f";
    let image = "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    let extra = [
        stream_obj(image, &[0]),
        mask("", "Luminosity"),
        form(GRAY, steps),
        stream_obj(&format!("{image} /SMask 9 0 R"), &[0]),
        stream_obj(image, &[128]),
        stream_obj(&format!("{image} /Mask 11 0 R"), &[128]),
        stream_obj(
            "/Subtype /Image /Width 2 /Height 1 /ImageMask true /BitsPerComponent 1",
            &[0x40],
        ),
        stream_obj(
            &format!("{} /Mask [0 0]", image.replace("/Width 1", "/Width 2")),
            &[0, 128],
        ),
    ];
    let page_of = PAGE.replace("/X 5 0 R", "/X 5 0 R /SOFT 8 0 R /HARD 10 0 R /KEY 12 0 R");
    let draw = "200 0 0 100 0 0 cm";
    let cases = [
        (format!("/L gs {SQUARE}"), [0, 127, 255]),
        // Half as wide.
        (
            format!("0.5 0 0 1 0 0 cm /L gs 2 0 0 1 0 0 cm {SQUARE}"),
            [127, 255, 255],
        ),
        (
            format!("q 0 0 60 100 re W n /L gs {SQUARE} Q 140 0 60 100 re f"),
            [0, 255, 0],
        ),
        // The second mask replaces the first, and `/ca` multiplies it.
        (format!("/L gs /L gs {SQUARE}"), [0, 127, 255]),
        (format!("/H gs /L gs {SQUARE}"), [127, 191, 255]),
        (format!("/L gs {draw} /X Do"), [0, 127, 255]),
        // The mask of an image overrides it.
        (format!("/L gs {draw} /SOFT Do"), [127; 3]),
        // So does its explicit mask, which paints the left half,
        (format!("/L gs {draw} /HARD Do"), [128, 128, 255]),
        // and its colour key, which leaves the left half out.
        (format!("/L gs {draw} /KEY Do"), [255, 255, 128]),
        // Set in the middle of a path.
        (
            "0 0 m 200 0 l /L gs 200 100 l 0 100 l h f".to_string(),
            [0, 127, 255],
        ),
        // Nothing is left to be seen.
        (format!("300 0 9 9 re W n /L gs {SQUARE}"), [255; 3]),
    ];
    for (content, want) in cases {
        let f = try_flat(&page_of, &content, &extra);
        let f = f.unwrap_or_else(|e| panic!("{content}: {e}"));
        assert_eq!(columns(&f), want, "{content}");
    }

    // Glyphs that knock each other out have one mask.
    let text = "/L gs BT /F 60 Tf 10 20 Td (H) Tj";
    assert!(try_flat(&page_of, &format!("{text} (H) Tj ET"), &extra).is_ok());
    for change in ["/L gs", "/NONE gs", "/MUL gs"] {
        let got = try_flat(&page_of, &format!("{text} {change} (H) Tj ET"), &extra);
        assert_eq!(got, refused("text-knockout"), "{change}");
    }
}

#[test]
fn damaged_soft_masks_are_refused() {
    let two = "/TR << /FunctionType 2 /Domain [0 1] /C0 [1 1] /C1 [0 0] /N 1 >>";
    let itself = "/L gs 0 0 9 9 re f";
    let cases = [
        ("<< /G 7 0 R >>", GRAY, "", "soft-mask"),
        ("<< /S /New /G 7 0 R >>", GRAY, "", "soft-mask"),
        ("<< /S /Alpha >>", GRAY, "", "soft-mask"),
        ("<< /S /Alpha /G << >> >>", GRAY, "", "soft-mask"),
        ("<< /S /Alpha /G 99 0 R >>", GRAY, "", "resource"),
        ("[]", GRAY, "", "soft-mask"),
        ("/New", GRAY, "", "soft-mask"),
        (
            "<< /S /Luminosity /G 7 0 R /BC [1 1] >>",
            "",
            "",
            "soft-mask",
        ),
        (
            "<< /S /Luminosity /G 7 0 R /BC [1] >>",
            PLAIN,
            "",
            "soft-mask",
        ),
        (
            "<< /S /Luminosity /G 7 0 R /BC [1 1] >>",
            GRAY,
            "",
            "soft-mask",
        ),
        ("<< /S /Alpha /G 7 0 R /TR /New >>", GRAY, "", "soft-mask"),
        ("<< /S /Alpha /G 7 0 R /TR 7 >>", GRAY, "", "function"),
        (
            "<< /S /Alpha /G 7 0 R >>",
            "/OC << >>",
            "",
            "optional-content",
        ),
        ("<< /S /Alpha /G 7 0 R >>", GRAY, "/S sh", "resource"),
        ("<< /S /Alpha /G 7 0 R >>", GRAY, itself, "form-depth"),
    ];
    for (mask, group, content, what) in cases {
        let extra = [vec![b'7'], mask.as_bytes().to_vec(), form(group, content)];
        let got = try_flat(PAGE, "/L gs", &extra);
        assert_eq!(got, refused(what), "{mask} {group} {content}");
    }
    let extra = [vec![b'7'], mask(two, "Alpha"), form(GRAY, "")];
    assert_eq!(try_flat(PAGE, "/L gs", &extra), refused("function"));
}

#[test]
fn the_canvas_of_a_group_is_charged() {
    let dot = "0 0 1 1 re f";
    let run = |content: &str, extra: &[Vec<u8>], dpi: f64, lim: &Limits| {
        flatten_with(pdf(PAGE, content, extra), dpi, lim)
    };
    // The canvas is 1000 x 500, and clearing it is an eighth of that.
    let work = Limits {
        max_raster_work: 60_000,
        ..Limits::default()
    };
    let masked = [vec![b'7'], mask("", "Alpha"), form(PLAIN, dot)];
    assert!(run("/X Do", &[form(PLAIN, dot)], 360.0, &work).is_ok());
    let got = run("/X Do", &[form(ISOLATED, dot)], 360.0, &work);
    assert_eq!(got, refused("raster-work"));
    let got = run("/L gs", &masked, 360.0, &work);
    assert_eq!(got, refused("raster-work"));

    // The canvas takes 8 MB of a ledger of 16 MiB, and each group as much.
    let memory = Limits {
        max_alloc: 16 << 20,
        ..Limits::default()
    };
    let nested = PAGE.replace("/X 5 0 R", "/X 5 0 R /Y 6 0 R");
    for (group, fits) in [(PLAIN, true), (ISOLATED, false)] {
        let extra = [form(group, "/Y Do"), form(group, dot)];
        let got = flatten_with(pdf(&nested, "/X Do", &extra), 720.0, &memory);
        assert_eq!(got.is_ok(), fits, "{group}");
        assert!(fits || matches!(got, Err(Error::Alloc { .. })), "{group}");
    }
}
