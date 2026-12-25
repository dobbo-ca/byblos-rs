//! Images. Object 5 is the image and fills the page of 200 x 100 unless a test says otherwise.

use super::*;
use crate::bitmap::Bitmap;
use crate::jbig2;
use crate::pdfdoc::tests::{zlib_stored, zlib_zeros};

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

const IMAGE: &str = "/Resources << /XObject << /I 5 0 R >> >>";
const FILL: &str = "200 0 0 100 0 0 cm /I Do";

/// Four gray samples in a row.
const FOUR: &str = "/Width 4 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray";
const GRAYS: [u8; 4] = [0, 85, 170, 255];

fn image(dict: &str, data: &[u8]) -> Vec<u8> {
    stream_obj(&format!("/Subtype /Image {dict}"), data)
}

/// The page with the image `dict` drawn by `content`; `extra` are the objects from 6.
fn try_draw(content: &str, dict: &str, data: &[u8], extra: &[Vec<u8>]) -> Result<Flat> {
    let mut objs = vec![image(dict, data)];
    objs.extend_from_slice(extra);
    try_flat(IMAGE, content, &objs)
}

fn draw(content: &str, dict: &str, data: &[u8]) -> Flat {
    let f = try_draw(content, dict, data, &[]);
    f.unwrap_or_else(|e| panic!("{content} {dict}: {e}"))
}

/// The colours in the middle of `n` equal columns of the page.
fn columns(f: &Flat, n: i64) -> Vec<[u8; 3]> {
    let at = |i| (2 * i + 1) * 100 / n;
    (0..n).map(|i| rgb(f, at(i), 50)).collect()
}

fn grays(v: &[u8]) -> Vec<[u8; 3]> {
    v.iter().map(|&v| [v; 3]).collect()
}

fn hex(data: &[u8]) -> Vec<u8> {
    let digits: String = data.iter().map(|b| format!("{b:02x}")).collect();
    format!("{digits}>").into_bytes()
}

/// `codes` of `width` bits each, the highest bit first.
pub(super) fn pack(codes: &[u32], width: u32) -> Vec<u8> {
    let bits = |code: &u32| {
        let code = *code;
        (0..width).rev().map(move |i| (code >> i) as u8 & 1)
    };
    let bits: Vec<u8> = codes.iter().flat_map(bits).collect();
    let byte = |b: &[u8]| (0..8).fold(0, |v, i| (v << 1) | b.get(i).copied().unwrap_or(0));
    bits.chunks(8).map(byte).collect()
}

#[test]
fn every_bit_depth_and_decode() {
    let cases: [(u32, &[u8], &[u8]); 5] = [
        (1, &[0b1010_0000], &[255, 0, 255, 0]),
        (2, &[0b0001_1011], &GRAYS),
        (4, &[0x05, 0xaf], &GRAYS),
        (8, &GRAYS, &GRAYS),
        (16, &[0, 0, 0x55, 0x55, 0xaa, 0xaa, 0xff, 0xff], &GRAYS),
    ];
    for (bits, data, want) in cases {
        let dict = format!(
            "/Width 4 /Height 1 /BitsPerComponent {bits} /ColorSpace /DeviceGray /Interpolate true"
        );
        assert_eq!(columns(&draw(FILL, &dict, data), 4), grays(want), "{bits}");
        let back: Vec<u8> = want.iter().map(|v| 255 - v).collect();
        let f = draw(FILL, &format!("{dict} /Decode [1 0]"), data);
        assert_eq!(columns(&f, 4), grays(&back), "{bits} inverted");
    }
    // Each component has its own range.
    let dict = "/Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceRGB \
                /Decode [1 0 0 1 0 0.2]";
    assert_eq!(rgb(&draw(FILL, dict, &[0, 0, 255]), 9, 9), [255, 0, 51]);
}

#[test]
fn rows_start_on_a_byte_and_at_the_top() {
    let dict = "/Width 3 /Height 2 /BitsPerComponent 1 /ColorSpace /DeviceGray";
    let f = draw("90 0 0 100 0 0 cm /I Do", dict, &[0b0101_1111, 0b1011_1111]);
    assert_ink(&f, "rows", |x, y| {
        let middle = (30..60).contains(&x);
        if y < 50 { x < 90 && !middle } else { middle }
    });
    assert_eq!(f.class, Class::Bitonal);
}

#[test]
fn colour_spaces() {
    let icc = |entries: &str| stream_obj(entries, b"");
    let cases: [(&str, &[u8], [u8; 3]); 14] = [
        ("/DeviceGray", &[7], [7; 3]),
        ("[/DeviceRGB]", &[1, 2, 3], [1, 2, 3]),
        ("/DeviceCMYK", &[0, 255, 255, 0], RED),
        ("/DeviceCMYK", &[0, 0, 0, 255], BLACK),
        ("[/ICCBased 6 0 R]", &[7], [7; 3]),
        ("[/ICCBased 7 0 R]", &[1, 2, 3], [1, 2, 3]),
        ("[/ICCBased 8 0 R]", &[255, 255, 0, 0], BLUE),
        ("9 0 R", &[1], GREEN),
        ("[/Indexed /DeviceRGB 1 <FF00000000FF>]", &[1], BLUE),
        ("[/Indexed /DeviceGray 1 (a\\142)]", &[1], [98; 3]),
        ("[/Indexed [/ICCBased 8 0 R] 0 <00FFFF00>]", &[0], RED),
        ("[/Indexed /DeviceRGB 1 10 0 R]", &[1], [4, 5, 6]),
        // Past the end of the palette is its last colour.
        ("[/Indexed /DeviceGray 1 <0009>]", &[200], [9; 3]),
        ("[/Indexed /DeviceGray 1 <000907>]", &[1], [9; 3]),
    ];
    let extra = [
        icc("/N 1"),
        icc("/N 3 /Range [0 1 0 1 0 1] /Alternate /DeviceRGB"),
        icc("/N 4"),
        b"[/Indexed /DeviceRGB 1 <000000 00FF00>]".to_vec(),
        stream_obj("/Filter /ASCIIHexDecode", b"010203040506>"),
    ];
    for (space, data, want) in cases {
        let dict = format!("/Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace {space}");
        let f = try_draw(FILL, &dict, data, &extra);
        let f = f.unwrap_or_else(|e| panic!("{space}: {e}"));
        assert_eq!(rgb(&f, 100, 50), want, "{space}");
    }
    // Two bits to an index.
    let dict = "/Width 4 /Height 1 /BitsPerComponent 2 \
                /ColorSpace [/Indexed /DeviceGray 3 <0A141E28>]";
    let f = draw(FILL, dict, &[0b1101_1000]);
    assert_eq!(columns(&f, 4), grays(&[40, 20, 30, 10]));
    let f = draw(FILL, &format!("{dict} /Decode [3 0]"), &[0b1101_1000]);
    assert_eq!(columns(&f, 4), grays(&[10, 30, 20, 40]));
}

#[test]
fn byte_filters() {
    let tagged = zlib_stored(&[2, 0, 85, 170, 255]);
    let cases: [(&str, Vec<u8>); 8] = [
        ("", GRAYS.to_vec()),
        ("/Filter /ASCIIHexDecode", hex(&GRAYS)),
        ("/Filter /ASCII85Decode", b"!*-'!~>".to_vec()),
        ("/Filter /RunLengthDecode", vec![3, 0, 85, 170, 255, 128]),
        ("/Filter /LZWDecode", pack(&[256, 0, 85, 170, 255, 257], 9)),
        ("/Filter [/FlateDecode]", zlib_stored(&GRAYS)),
        (
            "/Filter [/ASCIIHexDecode /FlateDecode]",
            hex(&zlib_stored(&GRAYS)),
        ),
        (
            "/Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 4 >>",
            tagged,
        ),
    ];
    for (filter, data) in cases {
        let f = draw(FILL, &format!("{FOUR} {filter}"), &data);
        assert_eq!(columns(&f, 4), grays(&GRAYS), "{filter}");
    }
}

/// One row of eight pixels in Group 4 (T.6): two white, three black, three white.
const GROUP4: [u8; 2] = [0x2f, 0x40];
const EIGHT: &str = "/Width 8 /Height 1 /ColorSpace /DeviceGray";

#[test]
fn ccitt_images() {
    let filter = "/Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns 8";
    let run = |x: i64| (50..125).contains(&x);
    let f = draw(FILL, &format!("{EIGHT} {filter} >>"), &GROUP4);
    assert_ink(&f, "group 4", |x, _| run(x));
    let inverted = format!("{EIGHT} {filter} /BlackIs1 true >>");
    let f = draw(FILL, &inverted, &GROUP4);
    assert_ink(&f, "BlackIs1", |x, _| !run(x));
}

fn jbig2_page() -> Vec<u8> {
    let page = Bitmap {
        width: 8,
        height: 2,
        stride: 1,
        pix: vec![0b1000_0001, 0b0001_0000],
    };
    let never = AtomicBool::new(false);
    jbig2::encode_generic(&page, &Limits::default(), &never).unwrap()
}

#[test]
fn jbig2_images() {
    let dict = "/Width 8 /Height 2 /ColorSpace /DeviceGray /Filter /JBIG2Decode";
    let ink = |x: i64, y: i64| {
        if y < 50 {
            !(25..175).contains(&x)
        } else {
            (75..100).contains(&x)
        }
    };
    let data = jbig2_page();
    assert_ink(&draw(FILL, dict, &data), "jbig2", ink);
    let f = draw(FILL, &format!("{dict} /Decode [1 0]"), &data);
    assert_ink(&f, "inverted", |x, y| !ink(x, y));

    // Symbols in a stream of their own.
    let globals = include_bytes!("../../../../tests/data/jbig2/symbol-globals.jb2");
    let data = include_bytes!("../../../../tests/data/jbig2/symbol-page.jb2");
    let (lim, never) = (Limits::default(), AtomicBool::new(false));
    let page = jbig2::decode_embedded_stream_with_globals(globals, data, &lim, &never).unwrap();
    let (w, h) = (page.width, page.height);
    let dict = format!(
        "/Width {w} /Height {h} /ColorSpace /DeviceGray /Filter /JBIG2Decode \
         /DecodeParms << /JBIG2Globals 6 0 R >>"
    );
    let page_box = format!("{IMAGE} /MediaBox [0 0 {w} {h}]");
    let content = format!("{w} 0 0 {h} 0 0 cm /I Do");
    let objs = [image(&dict, data), stream_obj("", globals)];
    let f = try_flat(&page_box, &content, &objs).unwrap();
    assert_ink(&f, "globals", |x, y| {
        let (x, y) = (x as usize, y as usize);
        (page.pix[y * page.stride + x / 8] >> (7 - x % 8)) & 1 == 1
    });
    // Without them the text has no symbols.
    let dict = dict.replace("/JBIG2Globals 6 0 R", "");
    assert!(try_draw(FILL, &dict, data, &[]).is_err());
}

fn jpeg_of(image: jpeg::EncodeImage<'_>) -> Vec<u8> {
    let opts = jpeg::EncodeOptions {
        quality: 100,
        chroma444: true,
    };
    let never = AtomicBool::new(false);
    jpeg::encode(image, &opts, &jpeg::Limits::default(), &never).unwrap()
}

/// A gray JPEG of 16 x 16, all of it `v`.
fn gray_jpeg(v: u8) -> Vec<u8> {
    let image = jpeg::Gray {
        pix: vec![v; 256],
        stride: 16,
        rect: jpeg::Rect::new(0, 0, 16, 16),
    };
    jpeg_of(jpeg::EncodeImage::Gray(&image))
}

const JPEG: &str = "/Width 16 /Height 16 /BitsPerComponent 8 /Filter /DCTDecode";

#[test]
fn dct_images() {
    let near = |got: [u8; 3], want: [u8; 3]| got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 3);
    let gray = format!("{JPEG} /ColorSpace /DeviceGray");
    let f = draw(FILL, &gray, &gray_jpeg(90));
    let got = rgb(&f, 100, 50);
    assert!(near(got, [90; 3]), "{got:?}");

    let rgba = [200, 40, 90, 255];
    let image = jpeg::Rgba {
        pix: rgba.repeat(256),
        stride: 64,
        rect: jpeg::Rect::new(0, 0, 16, 16),
    };
    let data = jpeg_of(jpeg::EncodeImage::Rgba(&image));
    let f = draw(FILL, &format!("{JPEG} /ColorSpace /DeviceRGB"), &data);
    let got = rgb(&f, 100, 50);
    assert!(near(got, [200, 40, 90]), "{got:?}");

    // Inks stored inverted, as Adobe does: blue at the top and yellow at the bottom.
    let data = include_bytes!("../../../../tests/data/img2pdf/cmyk.jpg");
    let dict = "/Width 16 /Height 12 /BitsPerComponent 8 /Filter /DCTDecode \
                /ColorSpace /DeviceCMYK /Decode [1 0 1 0 1 0 1 0]";
    let f = draw(FILL, dict, data);
    let ([r, _, b], [r2, _, b2]) = (rgb(&f, 100, 3), rgb(&f, 100, 96));
    assert!(b > r.saturating_add(100) && r2 > b2.saturating_add(100));
}

#[test]
fn a_stencil_paints_the_fill_colour_where_it_is_0() {
    let content = format!("0 0 1 rg 0 0 200 100 re f 1 0 0 rg {FILL}");
    let dict = "/Width 4 /Height 1 /ImageMask true";
    let f = draw(&content, dict, &[0b0101_1111]);
    assert_eq!(columns(&f, 4), [RED, BLUE, RED, BLUE]);
    let dict = format!("{dict} /BitsPerComponent 1 /Decode [1 0]");
    let f = draw(&content, &dict, &[0b0101_1111]);
    assert_eq!(columns(&f, 4), [BLUE, RED, BLUE, RED]);
}

const ONE_RED: &str = "/Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceRGB";

#[test]
fn masks_of_images() {
    let hard = image("/Width 2 /Height 1 /ImageMask true", &[0b0111_1111]);
    let soft = image(
        "/Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray",
        &[255, 128],
    );
    let extra = [hard, soft];
    let cases = [
        ("/Mask 6 0 R", [RED, WHITE]),
        ("/SMask 7 0 R", [RED, [255, 127, 127]]),
        // The soft one counts.
        ("/SMask 7 0 R /Mask 6 0 R", [RED, [255, 127, 127]]),
        ("/Mask [255 255 0 0 0 1]", [WHITE, WHITE]),
        ("/Mask [255 255 0 0 1 1]", [RED, RED]),
        ("/Mask null /SMask null", [RED, RED]),
    ];
    for (mask, want) in cases {
        let f = try_draw(FILL, &format!("{ONE_RED} {mask}"), &RED, &extra);
        let f = f.unwrap_or_else(|e| panic!("{mask}: {e}"));
        assert_eq!(columns(&f, 2), want, "{mask}");
    }
    // The key is compared with the samples and not with what /Decode makes of them.
    let f = draw(FILL, &format!("{FOUR} /Decode [1 0] /Mask [0 85]"), &GRAYS);
    assert_eq!(columns(&f, 4), grays(&[255, 255, 85, 0]));
    let f = draw(
        &format!("0 1 0 rg 0 0 200 100 re f {FILL}"),
        "/Width 2 /Height 1 /BitsPerComponent 1 /ColorSpace /DeviceGray /Mask [1 1]",
        &[0b0100_0000],
    );
    assert_eq!(columns(&f, 2), [BLACK, GREEN]);
}

#[test]
fn samples_are_averaged_when_scaled_down() {
    // On the pixels 10 and 11 of row 89.
    let small = "2 0 0 1 10 10 cm /I Do";
    let two = |f: &Flat| [rgb(f, 10, 89)[0], rgb(f, 11, 89)[0]];
    assert_eq!(two(&draw(small, FOUR, &[0, 255, 100, 100])), [128, 100]);
    // A sample on two pixels counts for a part in each.
    let three = "/Width 3 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    assert_eq!(two(&draw(small, three, &[0, 90, 240])), [30, 190]);
    let tall = "/Width 1 /Height 4 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    assert_eq!(two(&draw(small, tall, &[0, 20, 40, 60])), [30, 30]);

    // The samples that the key takes out do not count.
    let keyed = format!("{FOUR} /Mask [255 255]");
    assert_eq!(two(&draw(small, &keyed, &[0, 255, 255, 255])), [0, 255]);
    // Half of a pixel is masked.
    let soft = image(FOUR, &[255, 0, 255, 255]);
    let one = "/Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /SMask 6 0 R";
    let f = try_draw(small, one, &[0], &[soft]).unwrap();
    assert_eq!(two(&f), [127, 0]);
}

#[test]
fn one_black_sample_marks_the_pixel() {
    let small = "2 0 0 1 10 10 cm /I Do";
    let bits = "/Width 8 /Height 1 /BitsPerComponent 1";
    let cases = [
        (format!("{bits} /ColorSpace /DeviceGray"), 0b1111_0111),
        (
            format!("{bits} /ColorSpace /DeviceGray /Decode [1 0]"),
            0b0000_1000,
        ),
        (
            format!("{bits} /ColorSpace [/Indexed /DeviceRGB 1 <FFFFFF 000000>]"),
            0b0000_0001,
        ),
        (format!("{bits} /ImageMask true"), 0b1111_1110),
    ];
    for (dict, data) in cases {
        let f = draw(small, &dict, &[data]);
        assert_ink(&f, &dict, |x, y| (x, y) == (11, 89));
    }
    // Not for two other colours.
    let dict = format!("{bits} /ColorSpace [/Indexed /DeviceGray 1 <0064>]");
    assert_eq!(rgb(&draw(small, &dict, &[0b1111_0111]), 11, 89), [75; 3]);

    // One black row in 1000, on its own row of pixels at any size.
    let mut rows = [0xff; 1000];
    rows[503] = 0;
    let dict = "/Width 8 /Height 1000 /BitsPerComponent 1 /ColorSpace /DeviceGray";
    for high in [1, 3, 7, 50, 99] {
        let f = draw(&format!("8 0 0 {high} 0 0 cm /I Do"), dict, &rows);
        let row = 100 - high + 503 * high / 1000;
        assert_ink(&f, dict, |x, y| x < 8 && y == row);
    }
}

#[test]
fn an_image_follows_the_ctm() {
    // Read from the upper left: 50 and 100, then 150 and 200.
    let dict = "/Width 2 /Height 2 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    let data = [50, 100, 150, 200];
    let cases = [
        ("100 0 0 100 50 0", [50, 100, 150, 200]),
        ("-100 0 0 100 150 0", [100, 50, 200, 150]),
        ("100 0 0 -100 50 100", [150, 200, 50, 100]),
        ("0 100 -100 0 150 0", [100, 200, 50, 150]),
        ("0 -100 100 0 50 100", [150, 50, 200, 100]),
        ("0 100 100 0 50 0", [200, 100, 150, 50]),
        // All but upright.
        ("100 0.05 0.05 100 50 0", [50, 100, 150, 200]),
    ];
    for (ctm, want) in cases {
        let f = draw(&format!("{ctm} cm /I Do"), dict, &data);
        let got = [(75, 25), (125, 25), (75, 75), (125, 75)].map(|(x, y)| rgb(&f, x, y)[0]);
        assert_eq!(got, want, "{ctm}");
        assert_eq!((rgb(&f, 49, 50), rgb(&f, 150, 50)), (WHITE, WHITE), "{ctm}");
        assert_eq!((rgb(&f, 50, 0)[0], rgb(&f, 149, 99)[0]), (want[0], want[3]));
    }

    // Turned by 45 degrees: the first sample is on the left.
    let f = draw("40 40 -40 40 100 10 cm /I Do", dict, &data);
    let got = [(80, 50), (100, 30), (100, 70), (120, 50)].map(|(x, y)| rgb(&f, x, y)[0]);
    assert_eq!(got, data);
    assert_eq!((rgb(&f, 65, 20), rgb(&f, 135, 80)), (WHITE, WHITE));
    // Sheared.
    let f = draw("100 0 50 100 20 0 cm /I Do", dict, &data);
    let got = [(83, 25), (133, 25), (58, 75), (108, 75)].map(|(x, y)| rgb(&f, x, y)[0]);
    assert_eq!(got, data);
    assert_eq!((rgb(&f, 25, 10), rgb(&f, 150, 90)), (WHITE, WHITE));
}

#[test]
fn a_line_survives_a_turn_and_a_smaller_scale() {
    let mut rows = vec![0xff; 25 * 200];
    rows[25 * 100..25 * 101].fill(0);
    let dict = "/Width 200 /Height 200 /BitsPerComponent 1 /ColorSpace /DeviceGray";
    let f = draw("40 40 -40 40 100 10 cm /I Do", dict, &rows);
    for x in 81..119 {
        assert!((0..100).any(|y| rgb(&f, x, y) == BLACK), "column {x}");
    }
}

#[test]
fn strips_meet_and_small_images_have_a_pixel() {
    let black = "/Width 1 /Height 1 /BitsPerComponent 1 /ColorSpace /DeviceGray";
    let strips = "q 100 0 0 10.5 0 50 cm /I Do Q q 100 0 0 10.5 0 39.5 cm /I Do Q";
    let cases = [
        (strips, 0..100, 40..61),
        ("100 0 0 0.2 0 50.4 cm /I Do", 0..100, 49..50),
        ("0.2 0 0 100 30.4 0 cm /I Do", 30..31, 0..100),
        ("100 0 0 0 0 50 cm /I Do", 0..100, 50..51),
        ("100 0 0 0 0 0 cm /I Do", 0..100, 99..100),
        ("0.01 0 0 0.01 30.5 50.5 cm /I Do", 30..31, 49..50),
        // Off the page.
        ("100 0 0 100 -100 0 cm /I Do", 0..0, 0..0),
        ("0 0 50 100 re W n 200 0 0 100 0 0 cm /I Do", 0..50, 0..100),
    ];
    for (content, columns, rows) in cases {
        assert_ink(&draw(content, black, &[0]), content, |x, y| {
            columns.contains(&x) && rows.contains(&y)
        });
    }
    // A clip that is not a rectangle.
    let triangle = "10 10 m 90 10 l 10 90 l h";
    let f = draw(&format!("{triangle} W n {FILL}"), black, &[0]);
    assert_eq!(f, flat(&format!("{triangle} f")));
}

#[test]
fn inline_images() {
    let page = "/Resources << /ColorSpace << /Two [/Indexed /DeviceRGB 1 <FF000000FF00>] >> >>";
    let cases = [
        ("/W 4 /H 1 /BPC 8 /CS /G /F /AHx", "0055AAFF>", 4),
        (
            "/Width 4 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray \
             /Filter /ASCIIHexDecode /Interpolate true /L 9",
            "0055AAFF>",
            4,
        ),
        ("/W 4 /H 1 /BPC 8 /CS /G /F [/AHx /RL]", "030055AAFF80>", 4),
        ("/W 4 /H 1 /BPC 8 /CS /G /F /A85 /D [0 1]", "!*-'!~>", 4),
        ("/W 1 /H 1 /BPC 8 /CS /RGB", "abc", 1),
        ("/W 1 /H 1 /BPC 8 /CS /CMYK /F /AHx", "00FFFF00>", 1),
        ("/W 2 /H 1 /BPC 1 /CS [/I /RGB 1 (abcdef)]", "@", 2),
        ("/W 2 /H 1 /BPC 1 /CS /Two /F /AHx", "40>", 2),
        ("/W 2 /H 1 /IM true /D [1 0]", "@", 2),
        (
            "/W 8 /H 1 /IM true /F [/AHx /CCF] /DP [null << /K -1 /Columns 8 >>]",
            "2F40>",
            8,
        ),
    ];
    let want: [Vec<[u8; 3]>; 10] = [
        grays(&GRAYS),
        grays(&GRAYS),
        grays(&GRAYS),
        grays(&GRAYS),
        vec![[97, 98, 99]],
        vec![RED],
        vec![[97, 98, 99], [100, 101, 102]],
        vec![RED, GREEN],
        vec![WHITE, BLACK],
        grays(&[255, 255, 0, 0, 0, 255, 255, 255]),
    ];
    for ((dict, data, n), want) in cases.into_iter().zip(want) {
        // What follows is drawn too.
        let square = "0 -.1 .1 .1 re f";
        let content = format!("200 0 0 90 0 10 cm BI {dict} ID {data}\nEI {square}");
        let f = try_flat(page, &content, &[]);
        let f = f.unwrap_or_else(|e| panic!("{dict}: {e}"));
        assert_eq!(columns(&f, n), want, "{dict}");
        assert_eq!(rgb(&f, 4, 95), BLACK, "{dict}");
    }
}

#[test]
fn inline_images_that_cannot_be_drawn_are_refused() {
    let gray = "/W 2 /H 1 /BPC 8 /CS /G";
    let cases = [
        (
            "BI /W 4 /H 1 /BPC 8 /CS /G ID a EI".to_string(),
            "image-data",
        ),
        // The byte after ID and a CR is a line feed, and not a sample.
        (format!("BI {gray} ID\r\nab EI"), "image-data"),
        (format!("BI {gray} ID abc EI"), "image-data"),
        (format!("BI {gray} /F /RL ID \u{1}abEI Q EI"), "image-data"),
        (format!("BI {gray} /F /Nope ID ab EI"), "image-data"),
        (format!("BI {gray} /F [7] ID ab EI"), "image"),
        (format!("BI {gray} /W 2 ID ab EI"), "image"),
        (format!("BI {gray} /Width 2 ID ab EI"), "image"),
        (format!("BI {gray} /D [0 ID ab EI"), "image"),
        (format!("BI {gray} /D [[[[[0]]]]] ID ab EI"), "image"),
        (format!("BI {gray} 7 7 ID ab EI"), "image"),
        (format!("BI {gray} /D ID ab EI"), "image"),
        ("BI /W 2 /H 1 /BPC 8 ID ab EI".into(), "image"),
        ("BI /W 2 /H 1 /BPC 8 /CS /X ID ab EI".into(), "resource"),
        (format!("7 BI {gray} ID ab EI"), "operand"),
    ];
    for (content, what) in cases {
        assert_eq!(try_flat("", &content, &[]), refused(what), "{content:?}");
    }
}

#[test]
fn images_that_cannot_be_drawn_are_refused() {
    let one = "/Width 1 /Height 1 /BitsPerComponent 8";
    let gray = format!("{one} /ColorSpace /DeviceGray");
    let stencil = "/Width 8 /Height 1 /ImageMask true";
    let ccitt = format!("{EIGHT} /Filter /CCITTFaxDecode /DecodeParms");
    let jpeg = format!("{JPEG} /ColorSpace /DeviceGray");
    let cases = [
        // The dictionary.
        (format!("{one} /ColorSpace null"), "image"),
        ("/Width 1 /ColorSpace /DeviceGray".into(), "image"),
        (gray.replace("/Width 1", "/Width 0"), "image"),
        (gray.replace("/Width 1", "/Width -1"), "image"),
        (gray.replace("/Width 1", "/Width (1)"), "object"),
        (gray.replace("Component 8", "Component 3"), "image"),
        (gray.replace("/BitsPerComponent 8", ""), "image"),
        (format!("{gray} /Decode [0]"), "image"),
        (format!("{gray} /Decode [0 (1)]"), "object"),
        (format!("{gray} /SMaskInData 1"), "soft-mask"),
        (format!("{gray} /ImageMask 1"), "object"),
        // Its data.
        (gray.replace("/Width 1", "/Width 2"), "image-data"),
        (format!("{gray} /F (elsewhere)"), "image-data"),
        (format!("{gray} /Filter /FlateDecode"), "image-data"),
        (format!("{gray} /Filter /LZWDecode"), "image-data"),
        (
            format!("{gray} /Filter [/DCTDecode /FlateDecode]"),
            "image-data",
        ),
        (format!("{gray} /Filter /JPXDecode"), "image-data"),
        // Colour spaces.
        (format!("{one} /ColorSpace /Pattern"), "pattern"),
        (format!("{one} /ColorSpace /Named"), "color-space"),
        (format!("{one} /ColorSpace [/CalGray << >>]"), "color-space"),
        (format!("{one} /ColorSpace [/Lab << >>]"), "color-space"),
        (
            format!("{one} /ColorSpace [/Separation /A /DeviceGray 6 0 R]"),
            "function",
        ),
        (
            format!("{one} /ColorSpace [/ICCBased 6 0 R]"),
            "color-space",
        ),
        (
            format!("{one} /ColorSpace [/ICCBased 7 0 R]"),
            "color-space",
        ),
        (
            format!("{one} /ColorSpace [/ICCBased 8 0 R]"),
            "color-space",
        ),
        (
            format!("{one} /ColorSpace [/Indexed /DeviceRGB 1 <000000>]"),
            "color-space",
        ),
        (
            format!("{one} /ColorSpace [/Indexed /DeviceGray 256 <00>]"),
            "color-space",
        ),
        (
            format!("{one} /ColorSpace [/Indexed [/Indexed 7 7 7] 0 (a)]"),
            "color-space",
        ),
        // Stencils.
        (format!("{stencil} /BitsPerComponent 8"), "image"),
        (format!("{stencil} /Decode [0 0]"), "image"),
        (format!("{stencil} /Mask [0 0]"), "image"),
        (format!("{stencil} /SMask 6 0 R"), "image"),
        (format!("{stencil} /Filter /DCTDecode"), "image"),
        // Masks.
        (format!("{gray} /Mask 6 0 R"), "image"),
        (format!("{gray} /Mask /None"), "image"),
        (format!("{gray} /Mask [0]"), "image"),
        (format!("{gray} /Mask [2 1]"), "image"),
        (format!("{gray} /Mask [0.5 1]"), "image"),
        (format!("{gray} /SMask 9 0 R"), "matte"),
        (format!("{gray} /SMask 10 0 R"), "color-space"),
        (format!("{gray} /SMask 11 0 R"), "image"),
        (format!("{gray} /SMask 12 0 R"), "resource"),
        // Codecs.
        (format!("{ccitt} << /K 1 /Columns 8 >>"), "ccitt-mixed"),
        (format!("{ccitt} << /K -1 >>"), "image-data"),
        (format!("{ccitt} << /K -1 /Columns 7 >>"), "image-data"),
        (format!("{ccitt} << /K -1 /Columns 8 >>"), "image-data"),
        (format!("{EIGHT} /Filter /JBIG2Decode"), "image-data"),
        (jpeg.clone(), "image-data"),
        (jpeg.replace("Component 8", "Component 1"), "image"),
    ];
    let mask = "/Width 1 /Height 1 /BitsPerComponent 8";
    let extra = [
        stream_obj("/N 2", b""),
        stream_obj("/N 3 /Range [0 100 -128 127 -128 127]", b""),
        stream_obj("/N 3 /Alternate [/Lab << >>]", b""),
        image(&format!("{mask} /ColorSpace /DeviceGray /Matte [0]"), &[0]),
        image(&format!("{mask} /ColorSpace /DeviceRGB"), &[0; 3]),
        image(&format!("{mask} /ColorSpace /DeviceGray /Mask [0 0]"), &[0]),
    ];
    for (dict, what) in cases {
        let got = try_draw(FILL, &dict, &[0], &extra);
        assert_eq!(got, refused(what), "{dict}");
    }

    let overprint = "/Resources << /XObject << /I 5 0 R >> /ExtGState << /G << /op true >> >> >>";
    let content = format!("/G gs 0 0 0 1 k {FILL}");
    let got = try_flat(overprint, &content, &[image(stencil, &[0])]);
    assert_eq!(got, refused("overprint"));
    // A parallelogram without an area.
    let got = try_draw("50 50 50 50 0 0 cm /I Do", &gray, &[0], &[]);
    assert_eq!(got, refused("coordinate"));
}

#[test]
fn damaged_and_unsupported_codec_data_is_refused() {
    let jpeg = gray_jpeg(90);
    let gray = format!("{JPEG} /ColorSpace /DeviceGray");
    assert!(try_draw(FILL, &gray, &jpeg, &[]).is_ok());
    let cut = &jpeg[..jpeg.len() - 6];
    assert_eq!(try_draw(FILL, &gray, cut, &[]), refused("image-data"));
    // Another size, and another number of components, than the dictionary has.
    let other = gray.replace("/Width 16", "/Width 8");
    assert_eq!(try_draw(FILL, &other, &jpeg, &[]), refused("image-data"));
    let other = format!("{JPEG} /ColorSpace /DeviceRGB");
    assert_eq!(try_draw(FILL, &other, &jpeg, &[]), refused("image-data"));
    // Arithmetic coding.
    let sof = jpeg.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
    let mut other = jpeg.clone();
    other[sof + 1] = 0xc9;
    assert_eq!(try_draw(FILL, &gray, &other, &[]), refused("dct"));
    // A transform that is not the default.
    let data = include_bytes!("../../../../tests/data/img2pdf/cmyk.jpg");
    let cmyk = "/Width 16 /Height 12 /Filter /DCTDecode /ColorSpace /DeviceCMYK";
    assert!(try_draw(FILL, cmyk, data, &[]).is_ok());
    let other = format!("{cmyk} /DecodeParms << /ColorTransform 1 >>");
    assert_eq!(try_draw(FILL, &other, data, &[]), refused("dct"));

    let dict = "/Width 8 /Height 2 /ColorSpace /DeviceGray /Filter /JBIG2Decode";
    let page = jbig2_page();
    assert!(try_draw(FILL, dict, &page, &[]).is_ok());
    let cut = &page[..page.len() - 4];
    assert_eq!(try_draw(FILL, dict, cut, &[]), refused("image-data"));
    let other = dict.replace("/Height 2", "/Height 3");
    assert_eq!(try_draw(FILL, &other, &page, &[]), refused("image-data"));
    // The second segment, a generic region, made a halftone region.
    let mut other = page.clone();
    assert_eq!(other[34], 39);
    other[34] = 23;
    assert_eq!(try_draw(FILL, dict, &other, &[]), refused("jbig2"));
}

#[test]
fn caps_on_images() {
    let ten = "/Width 10 /Height 10 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    let bomb = image(&format!("{ten} /Filter /FlateDecode"), &zlib_zeros(8 << 20));
    let got = try_flat(IMAGE, FILL, &[bomb]);
    assert_eq!(got, refused("image-bytes"));

    let data = pdf(IMAGE, FILL, &[image(ten, &[0; 100])]);
    assert!(flatten_with(data.clone(), 72.0, &Limits::default()).is_ok());
    let lim = Limits {
        max_image_pixels: 99,
        ..Limits::default()
    };
    let got = flatten_with(data.clone(), 72.0, &lim);
    assert_eq!(got, refused("image-pixels"));
    let lim = Limits {
        max_raster_work: 30_000,
        ..Limits::default()
    };
    assert_eq!(flatten_with(data, 72.0, &lim), refused("raster-work"));

    // Claims 100 MB on a ledger of 16 MiB: the data is short, and nothing is allocated for it.
    let huge = "/Width 10000 /Height 10000 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    let lim = Limits {
        max_alloc: 16 << 20,
        ..Limits::default()
    };
    let data = pdf(IMAGE, FILL, &[image(huge, &[0])]);
    assert_eq!(flatten_with(data, 72.0, &lim), refused("image-data"));
    // Data past the last sample is not drawn, and is let through.
    let mut more = GRAYS.to_vec();
    more.extend_from_slice(b"\r\n\0");
    assert_eq!(columns(&draw(FILL, FOUR, &more), 4), grays(&GRAYS));
}

#[test]
fn a_white_strip_does_not_erase_a_thin_black_one() {
    let strip = |ctm: &str, data: &str| {
        format!("q {ctm} cm BI /W 1 /H 1 /BPC 1 /CS /G /F /AHx ID {data}> EI Q ")
    };
    // Both strips are under a pixel high and on row 49.
    for [black, white] in [
        ["100 0 0 .5 0 50.5", "100 0 0 .5 0 50"],
        ["100 0 0 .3 0 50.7", "100 0 0 9.7 0 41"],
        ["100 2 0 .5 0 50.5", "100 2 0 .5 0 50"],
    ] {
        let alone = flat(&strip(black, "00"));
        let both = flat(&(strip(black, "00") + &strip(white, "80")));
        assert_eq!(alone, both, "{black}");
        assert_ne!(both, flat(""), "{black}");
    }
}

/// The last sample of an image whose `ID` ends in CR LF, and that has no white space before `EI`.
#[test]
fn an_inline_image_shifted_by_a_line_feed_is_refused() {
    let content = "BI /W 2 /H 1 /BPC 8 /CS /G ID\r\na\0EI ";
    assert_eq!(try_flat("", content, &[]), refused("image-data"));
    // A first sample that is a line feed, where the number of samples says where they end.
    let content = "200 0 0 100 0 0 cm BI /W 2 /H 1 /BPC 8 /CS /G ID \naEI ";
    let f = try_flat("", content, &[]).unwrap();
    assert_eq!(columns(&f, 2), grays(&[10, 97]));
}

#[test]
fn jpegs_with_damage_that_no_decoder_reports_are_refused() {
    let data = include_bytes!("../../../../tests/data/img2pdf/cmyk.jpg");
    let cmyk = "/Width 16 /Height 12 /Filter /DCTDecode /ColorSpace /DeviceCMYK";
    let sos = data.windows(2).position(|w| w == [0xff, 0xda]).unwrap();
    // A restart interval, which the decoder of four components resynchronizes in silence.
    let mut other = data.to_vec();
    other.splice(sos..sos, [0xff, 0xdd, 0, 4, 0, 1]);
    assert_eq!(try_draw(FILL, cmyk, &other, &[]), refused("dct"));
    // The scan names three of the four components.
    let mut other = data.to_vec();
    assert_eq!(other[sos + 4], 4);
    other[sos + 3] -= 2;
    other[sos + 4] = 3;
    other.drain(sos + 11..sos + 13);
    assert_eq!(try_draw(FILL, cmyk, &other, &[]), refused("image-data"));
}

/// 48 x 36, RGB and lossless, with the PNG of the same samples.
const JPX_RGB: &[u8] = include_bytes!("../../../../tests/data/img2pdf/dpi-300x150.jp2");
const PNG_RGB: &[u8] = include_bytes!("../../../../tests/data/img2pdf/dpi-300x150.png");
/// 16 x 12: one gradient in RGB, in CMYK and in gray.
const JPX_SMALL: &[u8] = include_bytes!("../../../../tests/data/img2pdf/rgb.jp2");
const JPX_CMYK: &[u8] = include_bytes!("../../../../tests/data/img2pdf/cmyk.jp2");
const JPX_GRAY: &[u8] = include_bytes!("../../../../tests/data/img2pdf/gray.jp2");

/// The JPX image `data` of `w` by `h`, a point to a sample.
fn try_jpx(dict: &str, data: &[u8], (w, h): (i64, i64)) -> Result<Flat> {
    let page = format!("{IMAGE} /MediaBox [0 0 {w} {h}]");
    let dict = format!("/Width {w} /Height {h} /Filter /JPXDecode {dict}");
    let content = format!("{w} 0 0 {h} 0 0 cm /I Do");
    try_flat(&page, &content, &[image(&dict, data)])
}

/// Every pixel, row by row.
fn jpx(dict: &str, data: &[u8], size: (i64, i64)) -> Vec<[u8; 3]> {
    let f = try_jpx(dict, data, size).unwrap_or_else(|e| panic!("{dict}: {e}"));
    let row = |y| (0..size.0).map(move |x| (x, y));
    let all = (0..size.1).flat_map(row);
    all.map(|(x, y)| rgb(&f, x, y)).collect()
}

fn position(data: &[u8], what: &[u8]) -> usize {
    data.windows(what.len()).position(|w| w == what).unwrap()
}

/// The JP2 file `data` with one more box at the end of its header.
fn with_box(data: &[u8], kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let at = position(data, b"jp2h") - 4;
    let size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
    let more = body.len() as u32 + 8;
    let end = at + size as usize;
    let mut out = data[..at].to_vec();
    out.extend_from_slice(&(size + more).to_be_bytes());
    out.extend_from_slice(&data[at + 4..end]);
    out.extend_from_slice(&more.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out.extend_from_slice(&data[end..]);
    out
}

/// The roles of the components: each has its number, its type and the colour it is for.
fn with_roles(data: &[u8], roles: &[[u16; 3]]) -> Vec<u8> {
    let mut body = (roles.len() as u16).to_be_bytes().to_vec();
    body.extend(roles.iter().flatten().flat_map(|v| v.to_be_bytes()));
    with_box(data, b"cdef", &body)
}

#[test]
fn jpx_images() {
    let (lim, never) = (Limits::default(), AtomicBool::new(false));
    let png = crate::image::decode(PNG_RGB, &lim, &never).unwrap();
    let at = |i: i64| {
        let (r, g, b, _) = png.rgba_at(i % 48, i / 48);
        [r, g, b].map(|v| (v >> 8) as u8)
    };
    let want: Vec<[u8; 3]> = (0..48 * 36).map(at).collect();
    let size = (48, 36);
    let codestream = &JPX_RGB[position(JPX_RGB, &[0xff, 0x4f, 0xff, 0x51])..];
    let ignored = "/ColorSpace /DeviceRGB /BitsPerComponent 1 /Decode [1 0 1 0 1 0]";
    for dict in ["", "/ColorSpace /DeviceRGB", ignored] {
        assert_eq!(jpx(dict, JPX_RGB, size), want, "{dict}");
        assert_eq!(jpx(dict, codestream, size), want, "{dict}, no boxes");
    }

    // The colour space of the dictionary counts: an ICC profile, and sYCC.
    let colr = position(JPX_RGB, b"colr") + 4;
    for (at, v) in [(colr, 2), (colr + 6, 18)] {
        let mut other = JPX_RGB.to_vec();
        other[at] = v;
        assert_eq!(jpx("/ColorSpace /DeviceRGB", &other, size), want);
        assert_eq!(try_jpx("", &other, size), refused("color-space"));
    }

    // Blue first.
    let data = with_roles(JPX_RGB, &[[0, 0, 3], [1, 0, 2], [2, 0, 1]]);
    let turned: Vec<_> = want.iter().map(|&[r, g, b]| [b, g, r]).collect();
    assert_ne!(turned, want);
    assert_eq!(jpx("/ColorSpace /DeviceRGB", &data, size), turned);

    // An index is not scaled, and no colour of the palette is mixed with another.
    let size = (16, 12);
    let gray = jpx("/ColorSpace /DeviceGray", JPX_GRAY, size);
    assert!(gray[0][0] < 100 && gray[191][0] > 150);
    let palette: String = (0..=255).rev().map(|v| format!("{v:02x}")).collect();
    let dict = format!("/ColorSpace [/Indexed /DeviceGray 255 <{palette}>]");
    let back: Vec<_> = gray.iter().map(|p| p.map(|v| 255 - v)).collect();
    assert_eq!(jpx(&dict, JPX_GRAY, size), back);

    // As a soft mask of red.
    let mask = "/Width 16 /Height 12 /ColorSpace /DeviceGray /Filter /JPXDecode";
    let page = format!("{IMAGE} /MediaBox [0 0 16 12]");
    let objs = [
        image(&format!("{ONE_RED} /SMask 6 0 R"), &RED),
        image(mask, JPX_GRAY),
    ];
    let f = try_flat(&page, "16 0 0 12 0 0 cm /I Do", &objs).unwrap();
    for (x, y) in [(0, 0), (7, 5), (15, 11)] {
        let [v, ..] = back[(y * 16 + x) as usize];
        assert_eq!(rgb(&f, x, y), [255, v, v]);
    }
}

#[test]
fn jpx_inks_and_opacity_are_told_apart() {
    let size = (16, 12);
    let want = jpx("", JPX_SMALL, size);
    assert_eq!(jpx("/ColorSpace /DeviceCMYK", JPX_CMYK, size), want);
    assert_eq!(jpx("", JPX_CMYK, size), want);
    let space = "/ColorSpace /DeviceRGB";
    assert_eq!(try_jpx(space, JPX_CMYK, size), refused("image-data"));

    // The same components as three colours and an opacity, which has no part in it.
    let roles = [[0, 0, 1], [1, 0, 2], [2, 0, 3], [3, 1, 0]];
    let data = with_roles(JPX_CMYK, &roles);
    let inks: Vec<_> = want.iter().map(|p| p.map(|v| 255 - v)).collect();
    assert_eq!(jpx(space, &data, size), inks);
    let got = try_jpx("/ColorSpace /DeviceCMYK", &data, size);
    assert_eq!(got, refused("image-data"));
    let got = try_jpx(&format!("{space} /SMaskInData 1"), &data, size);
    assert_eq!(got, refused("soft-mask"));

    // Multiplied by the opacity, a colour that is missing, a component named twice, and one that
    // is not there.
    for (i, role) in [
        (3, [3, 2, 0]),
        (2, [2, 0, 4]),
        (3, [2, 1, 0]),
        (3, [4, 1, 0]),
    ] {
        let mut roles = roles;
        roles[i] = role;
        let data = with_roles(JPX_CMYK, &roles);
        assert_eq!(try_jpx(space, &data, size), refused("jpx"), "{role:?}");
    }

    // Gray and opacity: 16 levels to a column and 5 to a row.
    let codestream = include_bytes!("../../../../tests/data/jpx/ga8_53.j2k");
    let gray = "/ColorSpace /DeviceGray";
    assert_eq!(try_jpx(gray, codestream, size), refused("image-data"));
    let mut data = JPX_GRAY[..position(JPX_GRAY, b"jp2c") - 4].to_vec();
    data.extend_from_slice(b"\0\0\0\0jp2c");
    data.extend_from_slice(codestream);
    let data = with_roles(&data, &[[0, 0, 1], [1, 1, 0]]);
    let got = jpx(gray, &data, size);
    let levels: Vec<u8> = (0..64).map(|i| i % 16 * 16 + i / 16 * 5).collect();
    assert_eq!(got[..64], grays(&levels));
}

#[test]
fn a_jpx_image_of_16_bits() {
    let data = include_bytes!("../../../../tests/data/jpx/g48x40_16_53.j2k");
    let got = jpx("/ColorSpace /DeviceGray", data, (48, 40));
    // 0x0603, 0x2073, 0x2f73 and 0x49e3.
    let corners = [0, 47, 39 * 48, 40 * 48 - 1].map(|i| got[i]);
    assert_eq!(corners[..], grays(&[6, 32, 47, 74]));
}

#[test]
fn jpx_images_that_cannot_be_drawn_are_refused() {
    let (size, space) = ((16, 12), "/ColorSpace /DeviceRGB");
    let cases = [
        ("/ColorSpace /DeviceGray", "image-data"),
        ("/ImageMask true", "jpx"),
        ("/ColorSpace /DeviceRGB /Mask [0 0 0 0 0 0]", "jpx"),
    ];
    for (dict, what) in cases {
        assert_eq!(try_jpx(dict, JPX_SMALL, size), refused(what), "{dict}");
    }
    let got = try_jpx(space, JPX_SMALL, (16, 11));
    assert_eq!(got, refused("image-data"));
    let cut = &JPX_SMALL[..JPX_SMALL.len() - 6];
    assert_eq!(try_jpx(space, cut, size), refused("image-data"));
    let palette = with_box(JPX_SMALL, b"pclr", &[0; 8]);
    assert_eq!(try_jpx(space, &palette, size), refused("jpx"));

    // Damage anywhere is refused or drawn, and nothing panics.
    for i in 0..JPX_SMALL.len() {
        let mut other = JPX_SMALL.to_vec();
        other[i] ^= 0xff;
        let got = try_jpx(space, &other, size);
        let known = matches!(got, Ok(_) | Err(Error::Unrenderable { .. }));
        assert!(known, "byte {i}: {:?}", got.err());
    }
}

/// The decoder gets what is left of the ledger, and going over it says nothing about the page.
#[test]
fn a_jpx_image_keeps_to_the_ledger() {
    let page = format!("{IMAGE} /MediaBox [0 0 48 36]");
    let dict = "/Width 48 /Height 36 /Filter /JPXDecode";
    let with = pdf(&page, "48 0 0 36 0 0 cm /I Do", &[image(dict, JPX_RGB)]);
    let without = pdf(&page, "", &[image(dict, JPX_RGB)]);
    let (mut drawn, mut over) = (0, 0);
    for step in 1..512 {
        let lim = Limits {
            max_alloc: step << 12,
            ..Limits::default()
        };
        if flatten_with(without.clone(), 72.0, &lim).is_err() {
            continue;
        }
        match flatten_with(with.clone(), 72.0, &lim) {
            Ok(_) => drawn += 1,
            Err(Error::Alloc { .. }) => over += 1,
            Err(e) => panic!("{} bytes: {e}", lim.max_alloc),
        }
    }
    assert!(drawn > 0 && over > 0, "{drawn} drawn, {over} over");
}
