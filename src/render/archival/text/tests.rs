//! The fonts are built here, or bundled. Object 5 is the font `/F`, 6 its descriptor and 7 its
//! program, unless a test says otherwise.

use super::super::tests::{assert_ink, flatten_with, pdf, refused, try_flat};
use super::*;
use crate::pdfdoc::open;
use crate::pdfdoc::tests::stream_obj;
use crate::render::sfnt::truetype_font as ttf;
use crate::render::{cff, type1};
use pdf::object::Ref;

const PAGE: &str = "/Resources << /Font << /F 5 0 R >> >>";

/// The rectangles of the Type 1 fonts: `A` is 500 wide and 500 high.
const GLYPHS: [(&str, i32); 6] = [
    ("A", 500),
    ("Adieresis", 100),
    ("quotesingle", 100),
    ("quoteright", 100),
    ("Euro", 100),
    ("x.alt", 100),
];

/// Codes 1 to 6 are the six glyphs.
const CFF_ENCODING: [u8; 8] = [0, 6, 1, 2, 3, 4, 5, 6];
const T1_ENCODING: &str = "/Encoding 256 array\n0 1 255 {1 index exch /.notdef put} for\n\
                           dup 1 /A put\ndup 2 /Adieresis put\ndup 3 /quotesingle put\n\
                           dup 4 /quoteright put\ndup 5 /Euro put\ndup 6 /x.alt put\n\
                           readonly def\n";

/// A font with a program: `dict` extends its dictionary, `flags` are those of its descriptor, and
/// `key` is the entry with the program `data`, a stream with `file` in its dictionary.
fn embedded(dict: &str, flags: i64, key: &str, file: &str, data: &[u8]) -> Vec<Vec<u8>> {
    let font = format!("<< /Type /Font /BaseFont /X /FontDescriptor 6 0 R {dict} >>");
    let descriptor = format!("<< /Flags {flags} /MissingWidth 300 /{key} 7 0 R >>");
    let file = stream_obj(file, data);
    vec![font.into_bytes(), descriptor.into_bytes(), file]
}

fn type1c(dict: &str) -> Vec<Vec<u8>> {
    let data = cff::tests::rect_font(&GLYPHS, &CFF_ENCODING);
    let dict = format!("/Subtype /Type1 {dict}");
    embedded(&dict, 4, "FontFile3", "/Subtype /Type1C", &data)
}

fn type1(dict: &str) -> Vec<Vec<u8>> {
    let data = type1::tests::rect_font(&GLYPHS, T1_ENCODING);
    embedded(&format!("/Subtype /Type1 {dict}"), 4, "FontFile", "", &data)
}

/// Glyph 1 is as `A` of the others, and 2 is a rectangle 100 wide.
fn truetype(dict: &str, flags: i64, extra: &[(&[u8; 4], Vec<u8>)]) -> Vec<Vec<u8>> {
    let data = ttf::truetype(&[ttf::rect(500), ttf::rect(100)], extra);
    let dict = format!("/Subtype /TrueType {dict}");
    embedded(&dict, flags, "FontFile2", "", &data)
}

/// The program of the font `objs[0]`, which is object 5.
fn load(objs: &[Vec<u8>]) -> std::result::Result<Program, &'static str> {
    let (lim, never) = (Limits::default(), AtomicBool::new(false));
    let mut d = open(&pdf("", "", objs), &lim, &never).unwrap();
    let mem = d.ctx.xref.mem().clone();
    let mut r = Raster {
        d: &mut d,
        lim,
        path_held: mem.hold(),
        mem,
        meter: Meter {
            used: 0,
            max: lim.raster_work(),
            cancel: &never,
        },
        points: Budget::new(&lim),
        bends: Vec::new(),
        image: Rgba::new(Rect::new(0, 0, 1, 1), &lim).unwrap(),
        forms: 0,
        fonts: HashMap::new(),
        font_bytes: 0,
    };
    let font = Object::Ref(Ref {
        num: 5,
        generation: 0,
    });
    let got = r.font(&font).and_then(|font| r.load(&font));
    got.map_err(|stop| match stop {
        Stop::Refuse(what) => what,
        Stop::Fail(e) => panic!("{e}"),
    })
}

fn ids(objs: &[Vec<u8>], codes: &[u8]) -> Vec<u16> {
    let program = load(objs).unwrap();
    codes.iter().map(|c| program.ids[usize::from(*c)]).collect()
}

#[test]
fn encodings_give_the_codes_of_a_type_1_font_their_names() {
    // The codes, and the glyph of each by its place in GLYPHS from 1.
    let cases: [(&str, &[u8], &[u16]); 8] = [
        ("", &[1, 4, 6, 7, 65], &[1, 4, 6, 0, 0]),
        (
            "/Encoding /WinAnsiEncoding",
            &[65, 0xc4, 39, 0x92, 0x80, 1],
            &[1, 2, 3, 4, 5, 0],
        ),
        (
            "/Encoding /MacRomanEncoding",
            &[65, 0x80, 39, 0xd5, 0xdb, 1],
            &[1, 2, 3, 4, 0, 0],
        ),
        (
            "/Encoding /StandardEncoding",
            &[65, 39, 0xa9, 0xc4, 1],
            &[1, 4, 3, 0, 0],
        ),
        // Over the encoding of the program.
        (
            "/Encoding << /Differences [65 /Euro /x.alt 300 /A -1 /A /A] >>",
            &[65, 66, 1, 0],
            &[5, 6, 1, 1],
        ),
        (
            "/Encoding << /BaseEncoding /WinAnsiEncoding /Differences [65 /Euro 2 /g7] >>",
            &[65, 39, 1, 2],
            &[5, 3, 0, 0],
        ),
        // A name that the program does not have hides the glyph.
        ("/Encoding << /Differences [1 /B] >>", &[1, 2], &[0, 2]),
        ("/Encoding << /Differences [1 /.notdef] >>", &[1], &[0]),
    ];
    for (dict, codes, want) in cases {
        assert_eq!(ids(&type1c(dict), codes), want, "{dict}");
        // The glyphs of a Type 1 program have no numbers but names.
        let program = load(&type1(dict)).unwrap();
        let Outlines::Type1(t1) = &program.outlines else {
            panic!("{dict}: not a Type 1 program");
        };
        for (code, id) in codes.iter().zip(want) {
            let code = usize::from(*code);
            assert_eq!(program.ids[code], u16::from(*id != 0), "{dict} {code}");
            if let Some(i) = id.checked_sub(1) {
                let (name, _) = GLYPHS[usize::from(i)];
                assert_eq!(t1.enc[code], name.as_bytes(), "{dict} {code}");
            }
        }
    }
}

#[test]
fn flags_and_encoding_choose_how_a_truetype_font_is_read() {
    let subtables = [
        (3, 1, ttf::format4(&[(0x41, 1), (0x201c, 2), (0x2022, 2)])),
        (1, 0, ttf::format0(&[(0x41, 2), (0xd2, 1)])),
    ];
    let tables = [
        (b"cmap", ttf::cmap(&subtables)),
        (b"post", ttf::post(&["g"])),
    ];
    // The flags are 4 for symbolic and 32 for not.
    let cases: [(&str, i64, &[u8], &[u16]); 9] = [
        // StandardEncoding fills what a dictionary leaves open, but not a name: 0xB7 is bullet.
        (
            "/Encoding << /BaseEncoding /MacRomanEncoding >>",
            32,
            &[0x41, 0xb7],
            &[1, 2],
        ),
        ("/Encoding /MacRomanEncoding", 32, &[0xb7], &[0]),
        ("/Encoding /WinAnsiEncoding", 32, &[0x41, 0x93], &[1, 2]),
        ("/Encoding /MacRomanEncoding", 32, &[0x41, 0xd2], &[1, 2]),
        ("", 32, &[0x41, 0xd2], &[1, 0]),
        ("", 4, &[0x41, 0xd2], &[2, 1]),
        ("", 0, &[0x41, 0xd2], &[2, 1]),
        ("/Encoding /WinAnsiEncoding", 4, &[0x41, 0xd2], &[1, 1]),
        (
            "/Encoding << /Differences [1 /g /A] >>",
            32,
            &[1, 2, 0x41],
            &[1, 1, 1],
        ),
    ];
    for (dict, flags, codes, want) in cases {
        let got = ids(&truetype(dict, flags, &tables), codes);
        assert_eq!(got, want, "{dict} {flags}");
    }
}

/// The glyph `name` in the face that stands in for `font`.
fn face_glyph(font: &str, name: &str) -> u16 {
    let program = substitute_program(font.as_bytes(), 0).unwrap();
    let cff = cff_to_sfnt_named(program, &[(0, name)], &[]).unwrap();
    assert_ne!(cff.code2gid[0], 0, "{font} {name}");
    cff.code2gid[0]
}

#[test]
fn a_font_without_a_program_takes_a_bundled_face() {
    // The font, a code, its glyph and the advance of that in thousandths.
    let cases = [
        ("/Type1 /BaseFont /Helvetica", 65, "A", 667.0),
        ("/Type1 /BaseFont /Helvetica", 39, "quoteright", 222.0),
        (
            "/Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding",
            39,
            "quotesingle",
            191.0,
        ),
        (
            "/TrueType /BaseFont /Arial,Bold /Encoding /MacRomanEncoding",
            0x80,
            "Adieresis",
            722.0,
        ),
        ("/TrueType /BaseFont /Times", 39, "quoteright", 333.0),
        // The encoding of a standard font is known, symbolic or not.
        (
            "/Type1 /BaseFont /ABCDEF+Times-Roman /FontDescriptor << /Flags 4 >>",
            39,
            "quoteright",
            333.0,
        ),
        ("/Type1 /BaseFont /Symbol", 97, "alpha", 631.0),
        ("/Type1 /BaseFont /ZapfDingbats", 33, "a1", 974.0),
        // The metrics of the standard font win over those of the face, whatever the code.
        (
            "/Type1 /BaseFont /Helvetica /Encoding << /Differences [1 /Euro] >>",
            1,
            "Euro",
            556.0,
        ),
    ];
    for (font, code, name, width) in cases {
        let program = load(&[format!("<< /Subtype {font} >>").into_bytes()]).unwrap();
        let base = font.split("/BaseFont /").nth(1).unwrap();
        let base = base.split(' ').next().unwrap();
        assert_eq!(program.ids[code], face_glyph(base, name), "{font}");
        let advance = program.advance.unwrap()[code];
        assert!((advance - width / 1000.0).abs() < 1e-9, "{font}: {advance}");
    }
}

#[test]
fn fonts_that_cannot_be_read_are_refused() {
    let font = |dict: &str| vec![format!("<< {dict} >>").into_bytes()];
    let widths = "/Subtype /Type1 /BaseFont /Helvetica /Widths";
    let cases = [
        (font("/Subtype /Type0"), "font-type"),
        (font("/Subtype /Type3"), "font-type"),
        (font(""), "font-type"),
        (vec![b"[1]".to_vec()], "font"),
        (font("/Subtype /Type1"), "font"),
        (font(&format!("{widths} [1]")), "font-widths"),
        (font(&format!("{widths} 1 /FirstChar 1")), "font-widths"),
        (font(&format!("{widths} [/A] /FirstChar 1")), "object"),
        // A face whose glyphs nobody knows here.
        (
            font("/Subtype /Type1 /BaseFont /SegoeUISymbol"),
            "font-substitute",
        ),
        (
            font("/Subtype /TrueType /BaseFont /Arial /FontDescriptor << /Flags 4 >>"),
            "font-encoding",
        ),
        (
            font("/Subtype /Type1 /BaseFont /TimesPhoneticIPA /FontDescriptor << /Flags 4 >>"),
            "font-encoding",
        ),
        // A program that is there is never replaced.
        (
            embedded("/Subtype /Type1", 4, "FontFile", "", b"%!"),
            "font-program",
        ),
        (
            embedded("/Subtype /Type1", 4, "FontFile2", "", b""),
            "font-program",
        ),
        (
            embedded("/Subtype /TrueType", 4, "FontFile2", "", b"OTTO"),
            "font-program",
        ),
        (
            embedded("/Subtype /Type1", 4, "FontFile3", "/Subtype /OpenType", b""),
            "font-program",
        ),
        (
            embedded("/Subtype /Type1", 4, "FontFile", "/Filter /DCTDecode", b""),
            "font-program",
        ),
        (
            font("/Subtype /Type1 /FontDescriptor << /FontFile 9 0 R >>"),
            "resource",
        ),
        (
            font("/Subtype /Type1 /FontDescriptor << /FontFile 1 0 R >>"),
            "font-program",
        ),
    ];
    for (objs, what) in cases {
        let dict = String::from_utf8_lossy(&objs[0]).into_owned();
        assert_eq!(load(&objs).err(), Some(what), "{dict}");
    }
    for encoding in [
        "/MacExpertEncoding",
        "7",
        "<< /BaseEncoding /X >>",
        "<< /Differences 1 >>",
        "<< /Differences [/A] >>",
        "<< /Differences [1 (A)] >>",
    ] {
        let got = load(&type1c(&format!("/Encoding {encoding}")));
        assert_eq!(got.err(), Some("font-encoding"), "{encoding}");
    }
}

/// `A` is code 65 and 600 wide; every other code is 300 wide.
const WIDTHS: &str = "/Encoding /WinAnsiEncoding /FirstChar 65 /Widths [600]";

/// Asserts that `content` paints the rectangles x, y, width, height, y up.
fn assert_boxes(font: &[Vec<u8>], content: &str, boxes: &[[i64; 4]]) {
    let f = try_flat(PAGE, content, font);
    let f = f.unwrap_or_else(|e| panic!("{content}: {e}"));
    assert_ink(&f, content, |px, py| {
        let inside = |b: &[i64; 4]| {
            let [x, y, w, h] = *b;
            (x..x + w).contains(&px) && (y..y + h).contains(&(99 - py))
        };
        boxes.iter().any(inside)
    });
}

#[test]
fn text_operators_place_the_glyphs() {
    // At size 20 the rectangle is 10 by 10 and its advance 12.
    let at = |x: i64, y: i64| [x, y, 10, 10];
    let half = |x: i64| [x, 20, 5, 10];
    let one = at(10, 20);
    let two = |x: i64| vec![one, at(x, 20)];
    let up = vec![one, at(40, 32), at(40, 44)];
    let turned = vec![at(40, 60), at(40, 72)];
    let cases = [
        ("(AA) Tj", two(22)),
        // A space has no glyph in this font, and moves by 6.
        ("(A A) Tj", two(28)),
        ("(A\\240A) Tj", two(28)),
        ("2 Tc (AA) Tj", two(24)),
        // On code 32 only.
        ("5 Tw (A A) Tj", two(33)),
        ("5 Tw (A\\240A) Tj", two(28)),
        ("[(A) -500 (A)] TJ", two(32)),
        ("[(A) 100 (A)] TJ", two(20)),
        ("5 Ts (A) Tj", vec![at(10, 25)]),
        ("50 Tz (AA) Tj", vec![half(10), half(16)]),
        ("50 Tz 4 Tc (AA) Tj", vec![half(10), half(18)]),
        ("50 Tz [(A) -500 (A)] TJ", vec![half(10), half(21)]),
        ("30 0 Td (A) Tj", vec![at(40, 20)]),
        ("12 TL (A) Tj T* (A) Tj", vec![one, at(10, 8)]),
        ("(A) Tj 30 12 TD (A) Tj T* (A) Tj", up),
        ("-20 TL (A) Tj (A) '", vec![one, at(10, 40)]),
        ("-20 TL 5 2 (A A) \"", vec![at(10, 40), at(37, 40)]),
        ("2 0 0 1 50 60 Tm (A) Tj", vec![[50, 60, 20, 10]]),
        ("0 1 -1 0 50 60 Tm (AA) Tj", turned),
        ("/F 10 Tf (A) Tj", vec![[10, 20, 5, 5]]),
        ("/F -20 Tf (A) Tj", vec![at(0, 10)]),
        // Not visible, but it moves.
        ("3 Tr (A) Tj 0 Tr (A) Tj", vec![at(22, 20)]),
        ("3 Tr (AB\\001) Tj", Vec::new()),
        ("() Tj [] TJ", Vec::new()),
    ];
    let mac = [(b"cmap", ttf::cmap(&[(1, 0, ttf::format0(&[(65, 1)]))]))];
    for font in [type1c(WIDTHS), type1(WIDTHS), truetype(WIDTHS, 32, &mac)] {
        for (show, boxes) in &cases {
            let content = format!("BT /F 20 Tf 10 20 Td {show} ET");
            assert_boxes(&font, &content, boxes);
        }
    }
}

#[test]
fn text_state_outlives_the_text_object_and_goes_into_a_form() {
    let mut objs = type1c(WIDTHS);
    objs.push(stream_obj(
        "/Subtype /Form /BBox [0 0 200 100]",
        b"BT 60 20 Td (A) Tj ET /F 10 Tf",
    ));
    let page = "/Resources << /Font << /F 5 0 R >> /XObject << /X 8 0 R >> \
                /ExtGState << /G << /Font [5 0 R 40] /TK true >> >> >>";
    let content = "/F 20 Tf 2 Tc BT 10 20 Td (AA) Tj ET /X Do q /G gs BT 100 20 Td (A) Tj ET Q \
                   BT 150 20 Td (A) Tj ET";
    let f = try_flat(page, content, &objs).unwrap();
    assert_ink(&f, "state", |x, y| {
        let small = [10, 24, 60, 150];
        let small = small.iter().any(|&l| (l..l + 10).contains(&x)) && (70..80).contains(&y);
        small || (100..120).contains(&x) && (60..80).contains(&y)
    });
}

#[test]
fn text_that_cannot_be_drawn_is_refused() {
    let cases = [
        // A code without a glyph, first and later.
        ("(B) Tj", "glyph"),
        ("(A\\001) Tj", "glyph"),
        ("(A\\304B) Tj", "glyph"),
        ("1 Tr (A) Tj", "text-mode"),
        ("2 Tr (A) Tj", "text-mode"),
        ("7 Tr (A) Tj", "text-mode"),
        ("8 Tr", "operand"),
        ("0.5 Tr", "operand"),
        ("0 Tz (A) Tj", "text-matrix"),
        ("/F 0 Tf (A) Tj", "text-matrix"),
        ("1 0 1 0 0 0 Tm (A) Tj", "text-matrix"),
        ("9999999999999 0 Td (A) Tj", "coordinate"),
        ("BT", "text-object"),
        ("q", "text-object"),
        ("Q", "text-object"),
        ("ET ET BT", "text-object"),
        ("ET (A) Tj BT", "text-object"),
        ("ET 1 0 Td BT", "text-object"),
        ("7 Tj", "operand"),
        ("(A) (A) Tj", "operand"),
        ("(A) TJ", "operand"),
        ("[/A] TJ", "operand"),
        ("[(A)", "operand"),
        ("1 (A) \"", "operand"),
        ("/G 9 Tf", "resource"),
        ("9 /F Tf", "operand"),
    ];
    for font in [type1c(WIDTHS), type1(WIDTHS)] {
        for (show, what) in cases {
            let content = format!("BT /F 20 Tf 10 20 Td {show} ET");
            let got = try_flat(PAGE, &content, &font);
            assert_eq!(got, refused(what), "{content}");
        }
    }
    let got = try_flat(PAGE, "BT (A) Tj ET", &type1c(WIDTHS));
    assert_eq!(got, refused("font"));
    let got = try_flat(PAGE, "BT /F 9 Tf", &type1c(WIDTHS));
    assert_eq!(got, refused("content-end"));
}

#[test]
fn invisible_text_needs_no_program_but_visible_text_needs_its_width() {
    // No face, and no widths.
    let mut objs = vec![b"<< /Subtype /Type1 /BaseFont /SegoeUISymbol >>".to_vec()];
    objs.push(b"<< /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    let page = "/Resources << /Font << /F 5 0 R /H 6 0 R >> >>";
    let hidden = "BT /F 20 Tf 3 Tr (A) Tj";
    let f = try_flat(page, &format!("{hidden} (B) Tj ET"), &objs).unwrap();
    assert_ink(&f, "hidden", |_, _| false);
    let visible = "/H 20 Tf 0 Tr (A) Tj ET";
    let got = try_flat(page, &format!("{hidden} {visible}"), &objs);
    assert_eq!(got, refused("text-position"));
    for known in ["1 1 Td", "1 1 TD", "1 0 0 1 1 1 Tm", "T*", "ET BT"] {
        let got = try_flat(page, &format!("{hidden} {known} {visible}"), &objs);
        assert!(got.is_ok(), "{known}: {got:?}");
    }

    // A program that cannot be read is tried once, not at each string.
    let font = embedded(
        "/Subtype /Type1",
        4,
        "FontFile3",
        "/Subtype /Type1C",
        &[0; 10_000],
    );
    let content = format!("BT /F 20 Tf 3 Tr {}ET", "(A) Tj ".repeat(100));
    let lim = Limits {
        max_raster_work: 1 << 20,
        ..Limits::default()
    };
    let got = flatten_with(pdf(PAGE, &content, &font), 72.0, &lim);
    assert!(got.is_ok(), "{got:?}");

    // The program is there, but only the standard fonts may leave out the widths.
    let font = type1c("/Encoding /WinAnsiEncoding");
    let got = try_flat(PAGE, "BT /F 20 Tf (A) Tj ET", &font);
    assert_eq!(got, refused("font-widths"));
}

#[test]
fn contours_without_a_segment_paint_nothing() {
    let square: &[(i16, i16)] = &[(0, 0), (0, 500), (500, 500), (500, 0)];
    let glyph = ttf::glyph(&[square, &[(900, 900)], &[(2000, 0), (2000, 0)]]);
    let cmap = ttf::cmap(&[(1, 0, ttf::format0(&[(65, 1)]))]);
    let data = ttf::truetype(&[glyph], &[(b"cmap", cmap)]);
    let dict = format!("/Subtype /TrueType {WIDTHS}");
    let font = embedded(&dict, 32, "FontFile2", "", &data);
    let content = "BT /F 20 Tf 10 20 Td (A) Tj ET";
    assert_boxes(&font, content, &[[10, 20, 10, 10]]);
    // The path of the page that is under construction stays.
    let content = "50 50 m 60 50 l BT /F 20 Tf 10 20 Td (A) Tj ET 60 60 l 50 60 l f";
    assert_boxes(&font, content, &[[10, 20, 10, 10], [50, 50, 10, 10]]);
}

#[test]
fn a_bundled_face_is_drawn_at_the_widths_of_the_font() {
    let font = |widths: &str| {
        let font = format!("<< /Subtype /Type1 /BaseFont /Courier {widths} >>");
        [font.into_bytes()]
    };
    let content = "BT /F 50 Tf 10 20 Td (HH) Tj ET";
    let ink = |f: &Flat, mut columns: std::ops::Range<i64>| {
        let inked = |x| (0..100).any(|y| f.image.pixel(x, y).unwrap()[0] == 0);
        columns.any(inked)
    };
    // The advance of Courier is 600, so 30 points here.
    let f = try_flat(PAGE, content, &font("")).unwrap();
    assert!(ink(&f, 10..40) && ink(&f, 40..70) && !ink(&f, 70..200));
    let wide = font("/FirstChar 72 /Widths [2000]");
    let f = try_flat(PAGE, content, &wide).unwrap();
    assert!(ink(&f, 10..40) && !ink(&f, 40..110) && ink(&f, 110..140));
}

#[test]
fn caps_and_damage() {
    let content = "BT /F 20 Tf 10 20 Td (A) Tj ET";
    let data = pdf(PAGE, content, &type1c(WIDTHS));
    let with = |set: fn(&mut Limits)| {
        let mut lim = Limits::default();
        set(&mut lim);
        flatten_with(data.clone(), 72.0, &lim)
    };
    let got = with(|l| l.max_font_program_bytes = 50);
    assert_eq!(got, refused("font-program-bytes"));
    let got = with(|l| l.max_render_font_bytes = 50);
    assert_eq!(got, refused("render-font-bytes"));
    let got = with(|l| l.max_raster_work = 500);
    assert_eq!(got, refused("raster-work"));
    let got = with(|l| l.max_path_points = 3);
    assert_eq!(got, refused("path-points"));

    // Cut off anywhere, a program is drawn or refused.
    let cmap = ttf::cmap(&[(1, 0, ttf::format0(&[(65, 1)]))]);
    let programs = [
        (
            "/Type1",
            "FontFile3",
            "/Subtype /Type1C",
            cff::tests::rect_font(&GLYPHS, &CFF_ENCODING),
        ),
        (
            "/Type1",
            "FontFile",
            "",
            type1::tests::rect_font(&GLYPHS, T1_ENCODING),
        ),
        (
            "/TrueType",
            "FontFile2",
            "",
            ttf::truetype(&[ttf::rect(500)], &[(b"cmap", cmap)]),
        ),
    ];
    for (subtype, key, file, data) in programs {
        let dict = format!("/Subtype {subtype} {WIDTHS}");
        for len in (0..data.len()).step_by(7) {
            let font = embedded(&dict, 32, key, file, &data[..len]);
            let got = try_flat(PAGE, content, &font);
            let refused = matches!(got, Err(Error::Unrenderable { .. }));
            assert!(got.is_ok() || refused, "{key} {len}: {got:?}");
        }
    }
}
