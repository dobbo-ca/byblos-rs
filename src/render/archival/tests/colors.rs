//! Colour spaces and the functions they use. `/C` is the space under test and object 5 the first
//! of the extra ones.

use super::images::pack;
use super::*;

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// From no ink at 0 to `[1 0 0.2]` in RGB at 1.
const TINT: &str = "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0.2] /N 1 >>";

/// The page painted in the space `space` after the operators `ops`.
fn try_fill(space: &str, ops: &str, extra: &[Vec<u8>]) -> Result<Flat> {
    let page = format!("/Resources << /ColorSpace << /C {space} >> >>");
    try_flat(&page, &format!("/C cs {ops} 0 0 200 100 re f"), extra)
}

fn fill(space: &str, ops: &str, extra: &[Vec<u8>]) -> [u8; 3] {
    let f = try_fill(space, ops, extra);
    let f = f.unwrap_or_else(|e| panic!("{space} {ops}: {e}"));
    rgb(&f, 100, 50)
}

/// The page covered by an image in the space `space`, its samples of `bits` bits in one row.
fn try_image(space: &str, bits: u32, codes: &[u32], w: usize, rest: &str) -> Result<Flat> {
    let page = format!("/Resources << /XObject << /I 5 0 R >> /ColorSpace << /C {space} >> >>");
    let dict = format!(
        "/Subtype /Image /Width {w} /Height 1 /BitsPerComponent {bits} /ColorSpace {space} {rest}"
    );
    let extra = [
        stream_obj(&dict, &pack(codes, bits)),
        MULTIPLY.as_bytes().to_vec(),
    ];
    try_flat(&page, "200 0 0 100 0 0 cm /I Do", &extra)
}

/// The colours of the `w` samples of [`try_image`].
fn image(space: &str, bits: u32, codes: &[u32], w: usize, rest: &str) -> Vec<[u8; 3]> {
    let f = try_image(space, bits, codes, w, rest);
    let f = f.unwrap_or_else(|e| panic!("{space} {rest}: {e}"));
    let at = |i: usize| ((2 * i + 1) * 100 / w) as i64;
    (0..w).map(|i| rgb(&f, at(i), 50)).collect()
}

/// From `a b` to `a b ab`.
const MULTIPLY: &str = "<< /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1] /Length 21 >>\n\
                        stream\n{1 index 1 index mul}\nendstream";

fn near(got: [u8; 3], want: [u8; 3]) -> bool {
    got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 3)
}

#[test]
fn separations_paint_their_alternate_colour() {
    let space = format!("[/Separation /Spot /DeviceRGB {TINT}]");
    let cases = [
        // The initial colour is the full tint.
        ("", [255, 0, 51]),
        ("0.5 sc", [255, 128, 153]),
        ("0 scn", WHITE),
        ("7 scn", [255, 0, 51]),
        ("-7 scn", WHITE),
    ];
    for (ops, want) in cases {
        assert_eq!(fill(&space, ops, &[]), want, "{ops}");
    }
    // The space as an object of its own, for a stroke, and for all colorants.
    let extra = [format!("[/Separation /All /DeviceRGB {TINT} ]").into_bytes()];
    let page = "/Resources << /ColorSpace << /C 5 0 R >> >>";
    let content = "/C CS 0.5 SCN 40 w 0 50 m 200 50 l S /C CS /C cs 0 0 200 10 re f";
    let f = try_flat(page, content, &extra).unwrap();
    assert_eq!(rgb(&f, 100, 50), [255, 128, 153]);
    assert_eq!(rgb(&f, 100, 95), [255, 0, 51]);
}

#[test]
fn exponential_functions() {
    let cases = [
        ("/C0 [0] /C1 [1] /N 2", "0.5 sc", 64),
        ("/C0 [1] /C1 [0] /N 0.5", "0.25 sc", 128),
        // The values that are left out are 0 and 1.
        ("/N 1", "0.2 sc", 51),
        ("/N 1 /Range [0.4 0.6]", "0.2 sc", 102),
        ("/N 1 /Range [0.4 0.6]", "0.8 sc", 153),
        ("/N 0", "0 sc", 255),
    ];
    for (entries, ops, want) in cases {
        let space = format!(
            "[/Separation /S /DeviceGray << /FunctionType 2 /Domain [0 1] {entries} >>]"
        );
        assert_eq!(fill(&space, ops, &[]), [want; 3], "{entries}");
    }
}

#[test]
fn sampled_functions() {
    let gray = "[/Separation /S /DeviceGray 5 0 R]";
    let one = "/FunctionType 0 /Domain [0 1] /Range [0 1]";
    for bits in [1, 2, 4, 8, 12, 16, 24, 32] {
        let max = u32::MAX >> (32 - bits);
        let dict = format!("{one} /Size [3] /BitsPerSample {bits}");
        let table = [stream_obj(&dict, &pack(&[0, max, 0], bits))];
        for (x, want) in [("0.25", 128), ("0.5", 255), ("0.9", 51), ("1", 0)] {
            let got = fill(gray, &format!("{x} sc"), &table);
            assert_eq!(got, [want; 3], "{bits} bits at {x}");
        }
    }
    let cases = [
        ("/Encode [1 0]", "0.2 sc", 204),
        ("/Encode [0.5 0.5]", "1 sc", 128),
        // Past the last sample is the last sample.
        ("/Encode [0 9]", "1 sc", 255),
        ("/Decode [1 0]", "0.2 sc", 204),
        ("/Decode [0 2]", "0.2 sc", 102),
        ("/Order 3", "0.2 sc", 51),
        ("/Filter /ASCIIHexDecode", "0.2 sc", 51),
    ];
    for (entries, ops, want) in cases {
        let dict = format!("{one} /Size [2] /BitsPerSample 8 {entries}");
        let hex = entries.starts_with("/Filter");
        let data: &[u8] = if hex { b"00FF>" } else { &[0, 255] };
        let got = fill(gray, ops, &[stream_obj(&dict, data)]);
        assert_eq!(got, [want; 3], "{entries}");
    }

    // Three outputs, one after the other.
    let dict = "/FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1] /Size [2] /BitsPerSample 8";
    let table = [stream_obj(dict, &[255, 255, 255, 0, 51, 255])];
    let got = fill("[/Separation /S /DeviceRGB 5 0 R]", "0.5 sc", &table);
    assert_eq!(got, [128, 153, 255]);

    // Two inputs: the first is the one whose samples are next to each other.
    let dict = "/FunctionType 0 /Domain [0 1 0 1] /Range [0 1] /Size [2 2] /BitsPerSample 8";
    let table = [stream_obj(dict, &[0, 100, 200, 255])];
    let cases = [
        ("0 0", 0),
        ("1 0", 100),
        ("0 1", 200),
        ("1 1", 255),
        ("0.5 0", 50),
        ("0 0.5", 100),
        ("0.5 0.5", 139),
    ];
    for (tints, want) in cases {
        let ops = format!("{tints} scn");
        let got = fill("[/DeviceN [/A /B] /DeviceGray 5 0 R]", &ops, &table);
        assert_eq!(got, [want; 3], "{tints}");
    }
}

#[test]
fn stitching_functions() {
    let gray = "[/Separation /S /DeviceGray 5 0 R]";
    let ramp = b"<< /FunctionType 2 /Domain [0 1] /N 1 >>";
    let cases = [
        ("[0.5]", "[0 1 1 0]", "0.25", 128),
        ("[0.5]", "[0 1 1 0]", "0.5", 255),
        ("[0.5]", "[0 1 1 0]", "0.9", 51),
        ("[0.5]", "[0 1 1 0]", "1", 0),
        // A first part that is one point, and a last one.
        ("[0]", "[0 1 1 0]", "0", 0),
        ("[0]", "[0 1 1 0]", "0.2", 204),
        ("[1]", "[0 1 1 0]", "0.2", 51),
        ("[1]", "[0 1 1 0]", "1", 255),
    ];
    for (bounds, encode, x, want) in cases {
        let stitch = format!(
            "<< /FunctionType 3 /Domain [0 1] /Functions [6 0 R 6 0 R] /Bounds {bounds} \
             /Encode {encode} >>"
        );
        let extra = [stitch.into_bytes(), ramp.to_vec()];
        let got = fill(gray, &format!("{x} sc"), &extra);
        assert_eq!(got, [want; 3], "{bounds} at {x}");
    }
}

#[test]
fn device_n_spaces() {
    let extra = [MULTIPLY.as_bytes().to_vec()];
    for space in [
        "[/DeviceN [/A /None] /DeviceRGB 5 0 R]",
        "[/DeviceN [/A /B] [/DeviceRGB] 5 0 R << /Subtype /NChannel >>]",
        "[/DeviceN [/A /B] [/CalRGB << /WhitePoint [0.9505 1 1.089] /Gamma [2.2 2.2 2.2] \
         /Matrix [0.4124 0.2126 0.0193 0.3576 0.7152 0.1192 0.1805 0.0722 0.9505] >>] 5 0 R]",
    ] {
        assert_eq!(fill(space, "", &extra), WHITE, "{space}");
        let got = fill(space, "0.5 1 scn", &extra);
        assert!(near(got, [128, 255, 128]), "{space}: {got:?}");
    }
}

/// The primaries of sRGB, with its white point.
const SRGB: &str = "/WhitePoint [0.9505 1 1.089] \
                    /Matrix [0.4124 0.2126 0.0193 0.3576 0.7152 0.1192 0.1805 0.0722 0.9505]";

#[test]
fn cie_based_spaces() {
    let gray = |entries: &str| format!("[/CalGray << /WhitePoint [0.9505 1 1.089] {entries} >>]");
    let cal = |entries: &str| format!("[/CalRGB << {SRGB} {entries} >>]");
    let lab = |entries: &str| format!("[/Lab << /WhitePoint [0.96422 1 0.82521] {entries} >>]");
    let wide = lab("/Range [-128 127 -128 127]");
    // Half the light of white is stored as 188 in sRGB, and a quarter of it as 137.
    let exact = [
        (gray(""), "", BLACK),
        (gray(""), "1 sc", WHITE),
        (gray(""), "0.5 sc", [188; 3]),
        (gray("/Gamma 2 /BlackPoint [.1 .1 .1]"), "0.5 sc", [137; 3]),
        (cal(""), "", BLACK),
        (cal(""), "1 1 1 sc", WHITE),
        (cal(""), "0.5 0.5 0.5 sc", [188; 3]),
        (cal("/Gamma [2 2 2]"), "0.5 0.5 0.5 sc", [137; 3]),
        (cal(""), "1 0 0 sc", RED),
        (cal("/Gamma [1 2 1]"), "0 0.5 0 sc", [0, 137, 0]),
        (lab(""), "", BLACK),
        (lab(""), "100 0 0 sc", WHITE),
        (lab(""), "200 0 0 sc", WHITE),
        (lab(""), "50 0 0 sc", [119; 3]),
    ];
    for (space, ops, want) in exact {
        assert_eq!(fill(&space, ops, &[]), want, "{space} {ops}");
    }
    // The primaries of sRGB under D50.
    let close = [
        ("54.2917 80.8125 69.8851 sc", RED),
        ("87.8181 -79.2873 80.9902 sc", GREEN),
        ("29.5676 68.2986 -112.0294 sc", BLUE),
    ];
    for (ops, want) in close {
        let got = fill(&wide, ops, &[]);
        assert!(near(got, want), "{ops}: {got:?}");
    }
    // The range holds a* and b*.
    let edge = fill(&lab(""), "50 100 -100 sc", &[]);
    assert_eq!(fill(&lab(""), "50 120 -120 sc", &[]), edge);
    assert_ne!(fill(&wide, "50 120 -120 sc", &[]), edge);
}

#[test]
fn icc_profiles_go_by_their_components() {
    let icc = |entries: &str| [stream_obj(entries, b"not read")];
    let space = "[/ICCBased 5 0 R]";
    let lab = "/N 3 /Range [0 100 -128 127 -128 127] \
               /Alternate [/Lab << /WhitePoint [0.96422 1 0.82521] >>]";
    let cases = [
        ("/N 1", "", BLACK),
        ("/N 1", "0.5 sc", [128; 3]),
        ("/N 3", "0 1 0 sc", GREEN),
        ("/N 3 /Alternate /DeviceCMYK", "0 0 1 sc", BLUE),
        // It starts without ink, unlike DeviceCMYK.
        ("/N 4", "", WHITE),
        ("/N 4", "0 1 1 0 sc", RED),
        (lab, "100 0 0 sc", WHITE),
        (lab, "50 0 0 sc", [119; 3]),
    ];
    for (entries, ops, want) in cases {
        assert_eq!(fill(space, ops, &icc(entries)), want, "{entries} {ops}");
    }
    // Lab with another number of components, and a Lab alternate that is damaged.
    let damaged = [
        lab.replace("/N 3", "/N 1"),
        lab.replace("/N 3", "/N 4"),
        "/N 3 /Alternate [/Lab]".to_string(),
        "/N 3 /Alternate [/Lab << /WhitePoint [1 1 1] >> 0]".to_string(),
    ];
    for entries in damaged {
        let got = try_fill(space, "", &icc(&entries));
        assert_eq!(got, refused("color-space"), "{entries}");
    }
}

#[test]
fn indexed_colours() {
    let cases = [
        ("", RED),
        ("1 sc", GREEN),
        ("0.6 scn", GREEN),
        ("9 sc", GREEN),
        ("-3 sc", RED),
    ];
    for (ops, want) in cases {
        let space = "[/Indexed /DeviceRGB 1 <FF000000FF00>]";
        assert_eq!(fill(space, ops, &[]), want, "{ops}");
    }
    // The bytes of the table go over the range of each component of the base.
    let tint = format!("[/Indexed [/Separation /S /DeviceRGB {TINT}] 2 <00FF80>]");
    assert_eq!(fill(&tint, "1 sc", &[]), [255, 0, 51]);
    let lab = "[/Indexed [/Lab << /WhitePoint [0.96422 1 0.82521] /Range [-128 127 -128 127] >>] \
               1 <000000FF8080>]";
    assert_eq!(fill(lab, "1 sc", &[]), WHITE);
}

#[test]
fn default_colour_spaces() {
    let page = |entries: &str| format!("/Resources << /ColorSpace << {entries} >> >>");
    let icc = [
        stream_obj("/N 1", b""),
        stream_obj("/N 3", b""),
        stream_obj("/N 4", b""),
    ];
    let same = page(
        "/DefaultGray [/ICCBased 5 0 R] /DefaultRGB [/ICCBased 6 0 R] \
         /DefaultCMYK [/ICCBased 7 0 R]",
    );
    let content = "0 1 0 rg 0 0 200 100 re f";
    let f = try_flat(&same, content, &icc).unwrap();
    assert_eq!(rgb(&f, 100, 50), GREEN);
    let gray = "[/CalGray << /WhitePoint [1 1 1] >>]";
    for entries in [
        "/DefaultRGB [/ICCBased 5 0 R]".to_string(),
        "/DefaultCMYK /DeviceRGB".to_string(),
        format!("/DefaultGray {gray}"),
        format!("/DefaultGray [/Separation /S /DeviceRGB {TINT}]"),
    ] {
        let got = try_flat(&page(&entries), content, &icc);
        assert_eq!(got, refused("default-color-space"), "{entries}");
    }
}

#[test]
fn images_in_special_spaces() {
    let tint = format!("[/Separation /S /DeviceRGB {TINT}]");
    let full = [255, 0, 51];
    assert_eq!(image(&tint, 8, &[0, 255], 2, ""), [WHITE, full]);
    assert_eq!(image(&tint, 1, &[0, 1], 2, ""), [WHITE, full]);
    let back = image(&tint, 16, &[0, 65535], 2, "/Decode [1 0]");
    assert_eq!(back, [full, WHITE]);

    let n = "[/DeviceN [/A /B] /DeviceRGB 6 0 R]";
    let codes = [255, 255, 255, 0, 51, 255];
    let want = [WHITE, RED, [51, 255, 51]];
    assert_eq!(image(n, 8, &codes, 3, ""), want);
    let keyed = image(n, 8, &codes, 3, "/Mask [255 255 0 0]");
    assert_eq!(keyed, [WHITE, WHITE, [51, 255, 51]]);

    let gray = "[/CalGray << /WhitePoint [1 1 1] >>]";
    assert_eq!(image(gray, 4, &[0, 15], 2, ""), [BLACK, WHITE]);
    let cal = format!("[/CalRGB << {SRGB} >>]");
    let codes = [255, 255, 255, 255, 0, 0];
    assert_eq!(image(&cal, 8, &codes, 2, ""), [WHITE, RED]);
    // Without /Decode the samples go over the range of Lab.
    let lab = "[/Lab << /WhitePoint [0.96422 1 0.82521] /Range [-128 127 -128 127] >>]";
    let codes = [255, 128, 128, 0, 128, 128];
    assert_eq!(image(lab, 8, &codes, 2, ""), [WHITE, BLACK]);

    // Black of one colorant is ink like any other: one sample marks the pixel.
    let black = "[/Separation /Black /DeviceGray << /FunctionType 2 /Domain [0 1] /C0 [1] \
                 /C1 [0] /N 1 >>]";
    let mut codes = [0; 800];
    codes[402] = 1;
    let f = try_image(black, 1, &codes, 800, "").unwrap();
    assert_ink(&f, "one sample", |x, _| x == 100);

    // By name, from an inline image.
    let page = format!("/Resources << /ColorSpace << /C {tint} >> >>");
    let content = "200 0 0 100 0 0 cm BI /W 1 /H 1 /BPC 8 /CS /C /F /AHx ID FF> EI";
    let f = try_flat(&page, content, &[]).unwrap();
    assert_eq!(rgb(&f, 100, 50), full);
}

#[test]
fn colour_spaces_that_cannot_be_drawn_are_refused() {
    let white = "/WhitePoint [1 1 1]";
    let cases = [
        ("[/Separation /None /DeviceRGB 5 0 R]", "color-space"),
        ("[/DeviceN [/None /None] /DeviceRGB 5 0 R]", "color-space"),
        ("[/DeviceN [] /DeviceRGB 5 0 R]", "color-space"),
        ("[/DeviceN /A /DeviceRGB 5 0 R]", "color-space"),
        ("[/DeviceN [/A 7] /DeviceRGB 5 0 R]", "color-space"),
        ("[/Separation /A /Pattern 5 0 R]", "pattern"),
        ("[/Separation /A 6 0 R 5 0 R]", "color-space"),
        ("[/Separation /A /DeviceRGB]", "color-space"),
        ("6 0 R", "color-space"),
        ("[/Indexed [/Pattern] 0 <00>]", "pattern"),
        // Another number of inputs, and of outputs.
        ("[/Separation /A /DeviceRGB 5 0 R]", "function"),
        ("[/DeviceN [/A /B] /DeviceGray 5 0 R]", "function"),
        ("[/Separation /A /DeviceRGB /Identity]", "function"),
        ("[/CalGray]", "color-space"),
        ("[/CalGray << >>]", "color-space"),
        ("[/CalGray << /WhitePoint [1 1] >>]", "color-space"),
        ("[/CalGray << /WhitePoint [1 0.9 1] >>]", "color-space"),
        ("[/CalRGB << /WhitePoint [0 1 1] >>]", "color-space"),
        ("[/Lab << /WhitePoint [1 1 -1] >>]", "color-space"),
        ("[/ICCBased << /N 3 >>]", "color-space"),
        ("[/Nope]", "color-space"),
    ];
    let extra = [
        MULTIPLY.as_bytes().to_vec(),
        b"[/Separation /A 6 0 R 5 0 R]".to_vec(),
    ];
    for (space, what) in cases {
        assert_eq!(try_fill(space, "", &extra), refused(what), "{space}");
    }
    let cases = [
        format!("[/CalGray << {white} /Gamma 0 >>]"),
        format!("[/CalRGB << {white} /Gamma [1 1 -1] >>]"),
        format!("[/CalRGB << {white} /Gamma [1 1] >>]"),
        format!("[/CalRGB << {white} /Matrix [1 0 0] >>]"),
        format!("[/Lab << {white} /Range [1 0 0 1] >>]"),
    ];
    for space in cases {
        let got = try_fill(&space, "", &[]);
        assert_eq!(got, refused("color-space"), "{space}");
    }

    let tint = format!("[/Separation /S /DeviceRGB {TINT}]");
    for ops in ["0 0 sc", "/P scn", "scn", "(x) sc"] {
        assert_eq!(try_fill(&tint, ops, &[]), refused("operand"), "{ops}");
    }
    let got = try_image("[/Indexed /DeviceGray 0 <00>]", 16, &[0], 1, "");
    assert_eq!(got, refused("image"));
}

#[test]
fn overprinted_colorants_are_refused() {
    let tint = format!("[/Separation /S /DeviceRGB {TINT}]");
    let indexed = format!("[/Indexed {tint} 0 <00>]");
    let icc = "[/ICCBased 6 0 R]".to_string();
    let cmyk = "[/Indexed /DeviceCMYK 0 <00000000>]".to_string();
    for (space, image) in [(tint, false), (indexed, false), (icc, true), (cmyk, true)] {
        let page = format!(
            "/Resources << /ColorSpace << /C {space} >> /XObject << /I 5 0 R >> \
             /ExtGState << /G << /OP true >> >> >>"
        );
        let dict = format!(
            "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace {space}"
        );
        let extra = [stream_obj(&dict, &[0; 4]), stream_obj("/N 4", b"")];
        for ops in ["/C cs 0 0 9 9 re f", "/C CS 0 0 9 9 re S"] {
            let got = try_flat(&page, &format!("/G gs {ops}"), &extra);
            assert_eq!(got, refused("overprint"), "{space} {ops}");
            assert!(try_flat(&page, ops, &extra).is_ok(), "{space} {ops}");
        }
        // An image of all four inks leaves nothing below it.
        let got = try_flat(&page, "/G gs /I Do", &extra);
        assert_eq!(got.is_ok(), image, "{space}");
    }
    let cal = "[/CalGray << /WhitePoint [1 1 1] >>]";
    let page = format!(
        "/Resources << /ColorSpace << /C {cal} >> /ExtGState << /G << /OP true >> >> >>"
    );
    assert!(try_flat(&page, "/G gs /C cs 0 0 9 9 re f", &[]).is_ok());
}

#[test]
fn functions_that_are_damaged_are_refused() {
    let object = |dict: &str| format!("<< {dict} >>").into_bytes();
    let two = "/FunctionType 2 /Domain [0 1]";
    let zero = "/FunctionType 0 /Domain [0 1] /Range [0 1] /BitsPerSample 8";
    let four = "/FunctionType 4 /Domain [0 1]";
    let three = "/FunctionType 3 /Domain [0 1]";
    let cases = [
        (object(""), "function"),
        (object("/FunctionType 1 /Domain [0 1]"), "function"),
        (object("/FunctionType 2 /N 1"), "function"),
        (object(two), "function"),
        (object("/FunctionType 2 /Domain [1 0] /N 1"), "function"),
        (object("/FunctionType 2 /Domain [0] /N 1"), "function"),
        (object("/FunctionType 2 /Domain [0 1 0 1] /N 1"), "function"),
        (object(&format!("{two} /N 1 /C0 [0 0]")), "function"),
        (object(&format!("{two} /N 1 /C0 [] /C1 []")), "function"),
        (object(&format!("{two} /N 1 /C0 7")), "object"),
        (object(&format!("{two} /N 1 /Range [0 1 0 1]")), "function"),
        (object(&format!("{two} /N 1 /Range [1 0]")), "function"),
        // 0 has no such power.
        (object(&format!("{two} /N -1")), "function"),
        // Not a stream.
        (object(&format!("{zero} /Size [1]")), "function"),
        (object(&format!("{four} /Range [0 1]")), "function"),
        (stream_obj(zero, &[0]), "function"),
        (stream_obj(&format!("{zero} /Size [0]"), &[0]), "function"),
        (stream_obj(&format!("{zero} /Size [1.5]"), &[0]), "function"),
        (stream_obj(&format!("{zero} /Size [1 1]"), &[0]), "function"),
        // Too few samples, and far too few.
        (stream_obj(&format!("{zero} /Size [2]"), &[0]), "function"),
        (
            stream_obj(&format!("{zero} /Size [4000000000]"), &[0]),
            "function",
        ),
        (
            stream_obj(&format!("{zero} /Size [1] /Encode [0]"), &[0]),
            "function",
        ),
        (
            stream_obj(&format!("{zero} /Size [1] /Decode [0 1 0 1]"), &[0]),
            "function",
        ),
        (
            stream_obj(&format!("{zero} /Size [1] /Order 2"), &[0]),
            "function",
        ),
        (
            stream_obj(&zero.replace("Sample 8", "Sample 3"), &[0]),
            "function",
        ),
        (
            stream_obj(&format!("{zero} /Size [1] /Filter /DCTDecode"), &[0]),
            "function",
        ),
        (stream_obj(four, b"{}"), "function"),
        (stream_obj(&format!("{four} /Range [0 1]"), b""), "function"),
        (
            stream_obj(&format!("{four} /Range [0 1]"), b"{pop}"),
            "function",
        ),
        (object(three), "function"),
        (
            object(&format!("{three} /Functions [] /Encode []")),
            "function",
        ),
        // Itself, without an end.
        (
            object(&format!("{three} /Functions [5 0 R] /Encode [0 1]")),
            "function",
        ),
        (
            object(&format!(
                "{three} /Functions [6 0 R 6 0 R] /Bounds [2] /Encode [0 1 0 1]"
            )),
            "function",
        ),
        (
            object(&format!(
                "{three} /Functions [6 0 R 6 0 R] /Encode [0 1 0 1]"
            )),
            "function",
        ),
        (
            object(&format!("{three} /Functions [6 0 R] /Encode [0 1 0 1]")),
            "function",
        ),
        (
            object(&format!("{three} /Functions [9 0 R] /Encode [0 1]")),
            "resource",
        ),
    ];
    let ramp = object(&format!("{two} /N 1"));
    for (function, what) in cases {
        let text = String::from_utf8_lossy(&function).into_owned();
        let extra = [function, ramp.clone()];
        let got = try_fill("[/Separation /S /DeviceGray 5 0 R]", "0 sc", &extra);
        assert_eq!(got, refused(what), "{text}");
    }
}

#[test]
fn functions_are_work() {
    let program = format!("{{{}}}", "1 pop ".repeat(1000));
    let dict = "/FunctionType 4 /Domain [0 1] /Range [0 1]";
    let page = "/Resources << /ColorSpace << /C [/Separation /S /DeviceGray 5 0 R] >> >>";
    let content = format!("/C cs {}", "0 sc ".repeat(1000));
    let data = pdf(page, &content, &[stream_obj(dict, program.as_bytes())]);
    assert!(flatten_with(data.clone(), 72.0, &Limits::default()).is_ok());
    let lim = Limits {
        max_raster_work: 1_000_000,
        ..Limits::default()
    };
    assert_eq!(flatten_with(data, 72.0, &lim), refused("raster-work"));
}
