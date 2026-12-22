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

/// What `f` reads from the font `objs[0]`, which is object 5.
fn read<T>(
    objs: &[Vec<u8>],
    f: impl FnOnce(&mut Raster<'_>, &Font) -> Flow<T>,
) -> std::result::Result<T, &'static str> {
    let (lim, never) = (Limits::default(), AtomicBool::new(false));
    let mut d = open(&pdf("", "", objs), &lim, &never).unwrap();
    let mem = d.ctx.xref.mem().clone();
    let canvas = Canvas::new((0, 0, 1, 1), NOTHING, &lim, &mem);
    let Ok(canvas) = canvas else {
        panic!("one pixel");
    };
    let mut r = Raster {
        d: &mut d,
        lim,
        path_held: mem.hold(),
        spaces_held: mem.hold(),
        mem,
        meter: Meter {
            used: 0,
            max: lim.raster_work(),
            cancel: &never,
        },
        points: Budget::new(&lim),
        bends: Vec::new(),
        canvas,
        forms: 0,
        depth: 0,
        spaces: HashMap::new(),
        fonts: HashMap::new(),
        font_bytes: 0,
        layers: None,
        hidden: false,
        last_stamp: 0,
    };
    let font = Object::Ref(Ref {
        num: 5,
        generation: 0,
    });
    let got = r.font(&font).and_then(|font| f(&mut r, &font));
    got.map_err(|stop| match stop {
        Stop::Refuse(what) => what,
        Stop::Fail(e) => panic!("{e}"),
    })
}

fn load(objs: &[Vec<u8>]) -> std::result::Result<Program, &'static str> {
    read(objs, |r, font| r.load(font))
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
        (font("/Subtype /Type0"), "font"),
        (font("/Subtype /Type3"), "font"),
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
        ("7 Tr (B) Tj", "glyph"),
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
fn the_mode_strokes_a_glyph_as_a_path() {
    // The text and the path that it is the same as, both after the first.
    let cases = [
        ("2 w", "1 Tr (A) Tj", "10 20 10 10 re S"),
        ("2 w 1 j 1 0 0 RG", "1 Tr (A) Tj", "10 20 10 10 re S"),
        ("2 w 1 0 0 rg", "2 Tr (A) Tj", "10 20 10 10 re B"),
        ("0 w", "1 Tr (A) Tj", "10 20 10 10 re S"),
        // The pen goes through the matrix of the page only.
        (
            "2 0 0 1 0 0 cm 1.5 w",
            "50 Tz 1 Tr (A) Tj",
            "10 20 5 10 re S",
        ),
        (
            "2 w",
            "1 Tr /F 1 Tf 20 0 0 20 10 20 Tm (A) Tj",
            "10 20 10 10 re S",
        ),
        // The stroke of a glyph lies over its own fill, and below the next glyph.
        (
            "4 w 1 0 0 rg",
            "2 Tr -2 Tc (AA) Tj",
            "10 20 10 10 re B 20 20 10 10 re B",
        ),
    ];
    let mac = [(b"cmap", ttf::cmap(&[(1, 0, ttf::format0(&[(65, 1)]))]))];
    for font in [type1c(WIDTHS), type1(WIDTHS), truetype(WIDTHS, 32, &mac)] {
        for (state, show, path) in cases {
            let content = format!("{state} BT /F 20 Tf 10 20 Td {show} ET");
            let got = try_flat(PAGE, &content, &font);
            let want = try_flat(PAGE, &format!("{state} {path}"), &font);
            assert_eq!(got, want, "{content}");
            assert!(want.is_ok(), "{path}");
        }
    }
    // Dashes start where the contour does.
    let dash = "2 w [3 2] 0 d";
    let font = type1c(WIDTHS);
    let content = format!("{dash} BT /F 20 Tf 10 20 Td 1 Tr (A) Tj ET");
    let got = try_flat(PAGE, &content, &font);
    let want = try_flat(PAGE, &format!("{dash} 10 20 10 10 re S"), &font);
    assert_eq!(got, want);
    assert!(want.is_ok());
}

#[test]
fn a_contour_without_a_segment_leaves_the_curves_of_the_others() {
    // `corner` is the place of the flag of the third point of a square, which becomes the control
    // point of a curve.
    let draw = |contours: &[&[(i16, i16)]], corner: usize| {
        let mut glyph = ttf::glyph(contours);
        glyph[corner] = 0;
        let cmap = ttf::cmap(&[(1, 0, ttf::format0(&[(65, 1)]))]);
        let data = ttf::truetype(&[glyph], &[(b"cmap", cmap)]);
        let dict = format!("/Subtype /TrueType {WIDTHS}");
        let font = embedded(&dict, 32, "FontFile2", "", &data);
        let content = "20 w BT /F 100 Tf 10 20 Td 1 Tr (A) Tj ET";
        try_flat(PAGE, content, &font).unwrap()
    };
    let square: &[(i16, i16)] = &[(0, 0), (500, 0), (500, 500), (0, 500)];
    let alone = draw(&[square], 14 + 2);
    assert_eq!(draw(&[&[(900, 900)], square], 16 + 1 + 2), alone);
}

#[test]
fn text_clips_when_its_object_ends() {
    const ALL: &str = "0 0 200 100 re f";
    const RED: [u8; 4] = [255, 0, 0, 255];
    let at = |x: i64| [x, 20, 10, 10];
    let whole = vec![[0, 0, 200, 100]];
    let cases = [
        ("7 Tr (A A) Tj", ALL, vec![at(10), at(28)]),
        // Not before.
        ("7 Tr (A) Tj 0 Tr (A) Tj", ALL, vec![at(10), at(22)]),
        ("7 Tr (A) Tj 0 Tr (A) Tj", "", vec![at(22)]),
        ("7 Tr (A) Tj 3 Tr (A) Tj", ALL, vec![at(10)]),
        ("4 Tr (A) Tj", "", vec![at(10)]),
        // To the glyphs of both text objects, which have nothing in common.
        ("7 Tr (A) Tj ET BT 50 20 Td (A) Tj", ALL, vec![]),
        // Without an outline it does not clip.
        ("7 Tr ( ) Tj () Tj", ALL, whole.clone()),
        ("7 Tr", ALL, whole.clone()),
    ];
    for font in [type1c(WIDTHS), type1(WIDTHS)] {
        for (show, after, boxes) in &cases {
            let content = format!("BT /F 20 Tf 10 20 Td {show} ET {after}");
            assert_boxes(&font, &content, boxes);
        }
        let content = format!("q BT /F 20 Tf 10 20 Td 7 Tr (A) Tj ET Q {ALL}");
        assert_boxes(&font, &content, &whole);

        // The part of the stroke outside the glyph was there before the clip.
        for mode in [5, 6] {
            let text = format!("BT /F 20 Tf 10 20 Td {mode} Tr (A) Tj ET");
            let content = format!("0 1 0 rg 4 w {text} 1 0 0 rg {ALL}");
            let f = try_flat(PAGE, &content, &font).unwrap();
            let row = [7, 8, 9, 10, 19, 20, 21, 22].map(|x| f.image.pixel(x, 75).unwrap());
            let (white, black) = ([255; 4], [0, 0, 0, 255]);
            assert_eq!(row, [white, black, black, RED, RED, black, black, white]);
        }
    }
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

/// A composite font: `encoding` is that of the font, `cid` extends its CIDFont, and the rest is as
/// for [`embedded`].
fn composite(encoding: &str, cid: &str, key: &str, file: &str, data: &[u8]) -> Vec<Vec<u8>> {
    let mut objs = embedded("", 4, key, file, data);
    let font = format!(
        "<< /Subtype /Type0 /Encoding {encoding} \
         /DescendantFonts [<< /FontDescriptor 6 0 R {cid} >>] >>"
    );
    objs[0] = font.into_bytes();
    objs
}

/// A rectangle 500 wide and high for the CIDs 7 and 32, and one 250 wide for 9.
fn cid_cff(encoding: &str, cid: &str) -> Vec<Vec<u8>> {
    let data = cff::tests::cid_font(&[7, 9, 32], ["", ""]);
    cid_type0(encoding, cid, &data)
}

fn cid_type0(encoding: &str, cid: &str, data: &[u8]) -> Vec<Vec<u8>> {
    let cid = format!("/Subtype /CIDFontType0 {cid}");
    composite(encoding, &cid, "FontFile3", "/Subtype /CIDFontType0C", data)
}

/// The CFF program `data` in an OpenType program of `upem` units per em.
fn cid_opentype(upem: u16, data: Vec<u8>) -> Vec<Vec<u8>> {
    let mut head = vec![0; 54];
    head[18..20].copy_from_slice(&upem.to_be_bytes());
    let data = ttf::opentype(&[(b"CFF ", data), (b"head", head)]);
    let cid = "/Subtype /CIDFontType0";
    composite("/Identity-H", cid, "FontFile3", "/Subtype /OpenType", &data)
}

/// Glyph 1 is a rectangle 500 wide and high, and 2 one 250 wide.
fn cid_truetype(encoding: &str, cid: &str) -> Vec<Vec<u8>> {
    let data = ttf::truetype(&[ttf::rect(500), ttf::rect(250)], &[]);
    let cid = format!("/Subtype /CIDFontType2 {cid}");
    composite(encoding, &cid, "FontFile2", "", &data)
}

/// `objs` and the stream `data`, object 8 after the three of a font.
fn and_stream(mut objs: Vec<Vec<u8>>, dict: &str, data: &[u8]) -> Vec<Vec<u8>> {
    objs.push(stream_obj(dict, data));
    objs
}

/// Codes of one byte and of two.
const CMAP: &[u8] = b"begincmap /WMode 0 def\n\
    2 begincodespacerange <00> <7F> <8000> <FFFF> endcodespacerange\n\
    1 begincidchar <20> 7 endcidchar\n\
    2 begincidrange <41> <42> 9 <8000> <80FF> 27 endcidrange endcmap";

/// The CIDs of the codes in `s`, and the glyphs of those.
fn cids(objs: &[Vec<u8>], s: &[u8]) -> Vec<(u16, u16)> {
    let got = read(objs, |r, font| {
        let program = r.load(font)?;
        let Some(Ok(font)) = &font.composite else {
            return refuse("not composite");
        };
        let (mut out, mut rest) = (Vec::new(), s);
        while let Some((cid, _, after)) = font.next_code(rest) {
            out.push((cid, program.id(cid)));
            rest = after;
        }
        assert!(rest.is_empty(), "{rest:?} is not a code");
        Ok(out)
    });
    got.unwrap()
}

#[test]
fn codes_become_cids_and_cids_glyphs() {
    let keyed = || cff::tests::cid_font(&[7, 9, 32], ["", ""]);
    let named = cff::tests::rect_font(&GLYPHS, &CFF_ENCODING);
    let map = [0, 0, 0, 0, 0, 2, 0, 1, 0];
    let codes = &b"\x00\x07\x00\x09\x00\x01\x00\x20"[..];
    let by_charset = vec![(7, 1), (9, 2), (1, 0), (32, 3)];
    let low = &b"\x00\x02\x00\x03\x00\x04"[..];
    let same = vec![(2, 2), (3, 3), (4, 4)];
    let mapped = vec![(2, 2), (3, 1), (4, 0)];
    let identity = "/CIDToGIDMap /Identity";
    let cases = [
        (cid_cff("/Identity-H", ""), codes, by_charset.clone()),
        (cid_cff("/Identity-V", ""), codes, by_charset.clone()),
        (cid_opentype(1000, keyed()), codes, by_charset),
        // Without CIDs in the program, the CID is the glyph.
        (cid_type0("/Identity-H", "", &named), low, same.clone()),
        (cid_opentype(1000, named), low, same.clone()),
        (cid_truetype("/Identity-H", ""), low, same.clone()),
        (cid_truetype("/Identity-H", identity), low, same),
        // Two bytes to a CID. The third entry is cut off.
        (
            and_stream(cid_truetype("/Identity-H", "/CIDToGIDMap 8 0 R"), "", &map),
            low,
            mapped,
        ),
        (
            and_stream(cid_cff("8 0 R", ""), "/WMode 0", CMAP),
            &b"\x20A\x80\x05B"[..],
            vec![(7, 1), (9, 2), (32, 3), (10, 0)],
        ),
    ];
    for (objs, s, want) in cases {
        let dict = String::from_utf8_lossy(&objs[0]).into_owned();
        assert_eq!(cids(&objs, s), want, "{dict}");
    }
}

#[test]
fn metrics_of_a_cid() {
    // The advance and the origin of a CID.
    let metrics = |encoding: &str, cid: &str, of: u16| {
        let got = read(&cid_cff(encoding, cid), |_, font| match &font.composite {
            Some(Ok(font)) => Ok((font.advance(of), font.origin(of))),
            _ => refuse("not composite"),
        });
        got.unwrap()
    };
    let w = "/DW 750 /W [1 [125 250] 5 7 500 7 [625] 65534 70000 1]";
    let widths = [(0, 0.75), (1, 0.125), (2, 0.25), (3, 0.75), (5, 0.5)];
    for (cid, width) in widths {
        assert_eq!(metrics("/Identity-H", w, cid), (width, [0.0; 2]), "{cid}");
    }
    // The later of two, and the last CID.
    assert_eq!(metrics("/Identity-H", w, 7).0, 0.625);
    assert_eq!(metrics("/Identity-H", w, 65535).0, 0.001);
    assert_eq!(metrics("/Identity-H", "", 7).0, 1.0);

    assert_eq!(metrics("/Identity-V", "", 7), (-1.0, [0.5, 0.88]));
    assert_eq!(metrics("/Identity-V", w, 1), (-1.0, [0.0625, 0.88]));
    let w2 = "/W [7 [500]] /DW2 [750 -500] /W2 [1 [-250 125 625 -125 0 1] 5 6 -1000 250 500]";
    let cases = [
        (7, (-0.5, [0.25, 0.75])),
        (1, (-0.25, [0.125, 0.625])),
        (2, (-0.125, [0.0, 0.001])),
        (6, (-1.0, [0.25, 0.5])),
    ];
    for (cid, want) in cases {
        assert_eq!(metrics("/Identity-V", w2, cid), want, "{cid}");
    }
}

#[test]
fn composite_fonts_place_the_glyphs() {
    let at = |x: i64, y: i64| [x, y, 10, 10];
    let small = |x: i64, y: i64| [x, y, 5, 10];
    let w = "/DW 700 /W [7 [600] 9 10 800]";
    let across = [
        ("<00070007> Tj", vec![at(10, 20), at(22, 20)]),
        ("<00090007> Tj", vec![small(10, 20), at(26, 20)]),
        ("[<0007> -500 <0007>] TJ", vec![at(10, 20), at(32, 20)]),
        ("2 Tc <00070007> Tj", vec![at(10, 20), at(24, 20)]),
        // A code of two bytes is no word space.
        ("5 Tw <00200007> Tj", vec![at(10, 20), at(24, 20)]),
        ("50 Tz <00070007> Tj", vec![small(10, 20), small(16, 20)]),
        ("3 Tr <0007> Tj 0 Tr <0007> Tj", vec![at(22, 20)]),
        ("3 Tr <00010002> Tj", Vec::new()),
        ("<> Tj", Vec::new()),
    ];
    for (show, boxes) in across {
        let content = format!("BT /F 20 Tf 10 20 Td {show} ET");
        assert_boxes(&cid_cff("/Identity-H", w), &content, &boxes);
    }
    let font = and_stream(cid_cff("8 0 R", w), "", CMAP);
    let content = "BT /F 20 Tf 10 20 Td 5 Tw <2041> Tj ET";
    assert_boxes(&font, content, &[at(10, 20), small(27, 20)]);
    let map = [0, 0, 0, 1, 0, 0, 0, 2];
    let cid = "/DW 600 /CIDToGIDMap 8 0 R";
    let font = and_stream(cid_truetype("/Identity-H", cid), "", &map);
    let content = "BT /F 20 Tf 10 20 Td <00010003> Tj ET";
    assert_boxes(&font, content, &[at(10, 20), small(22, 20)]);

    let w2 = "/W [7 [600]] /DW2 [900 -800] /W2 [9 [-700 100 500]]";
    let down = [
        ("<00070007> Tj", vec![at(44, 72), at(44, 56)]),
        ("<00090007> Tj", vec![small(48, 80), at(44, 58)]),
        ("[<0007> 500 <0007>] TJ", vec![at(44, 72), at(44, 46)]),
        ("2 Tc <00070007> Tj", vec![at(44, 72), at(44, 58)]),
        ("4 Ts <0007> Tj", vec![at(44, 76)]),
        // It narrows the glyphs, and leaves the way down.
        ("50 Tz <00070007> Tj", vec![small(47, 72), small(47, 56)]),
        ("3 Tr <0007> Tj 0 Tr <0007> Tj", vec![at(44, 56)]),
    ];
    let cmap = String::from_utf8_lossy(CMAP).replace("/WMode 0", "/WMode 1");
    let cmap = cmap.replace("<80FF> 27", "<80FF> 0");
    let by_cmap = and_stream(cid_cff("8 0 R", w2), "/WMode 1", cmap.as_bytes());
    for (show, boxes) in down {
        let content = format!("BT /F 20 Tf 50 90 Td {show} ET");
        assert_boxes(&cid_cff("/Identity-V", w2), &content, &boxes);
        let content = content.replace("<00", "<80").replace("0007>", "8007>");
        assert_boxes(&by_cmap, &content, &boxes);
    }
}

#[test]
fn composite_fonts_that_cannot_be_read_are_refused() {
    let widths = |w: &str| cid_cff("/Identity-V", w);
    let cmap = |dict: &str, data: &[u8]| and_stream(cid_cff("8 0 R", ""), dict, data);
    let fonts = |fonts: &str| {
        let font = format!("<< /Subtype /Type0 /DescendantFonts {fonts} /Encoding /Identity-H >>");
        vec![font.into_bytes()]
    };
    let keyed = || cff::tests::cid_font(&[7], ["", ""]);
    let glyphs = ttf::truetype(&[ttf::rect(500)], &[]);
    let kinds = |cid: &str, key: &str, file: &str, data: &[u8]| {
        composite("/Identity-H", &format!("/Subtype /{cid}"), key, file, data)
    };
    let (type0, type2, open) = ("CIDFontType0", "CIDFontType2", "/Subtype /OpenType");
    let cases = [
        (fonts("null"), "font"),
        (fonts("[]"), "font"),
        (fonts("[<< >> << >>]"), "font"),
        (fonts("[7]"), "font"),
        (fonts("[<< /Subtype /Type1 >>]"), "font-type"),
        (fonts("[<< /Subtype /CIDFontType0 >>]"), "font-substitute"),
        (fonts("[<< /Subtype /CIDFontType2 >>]"), "font-substitute"),
        // The predefined CMaps are not here.
        (cid_cff("/UniJIS-UTF16-H", ""), "font-cmap"),
        (cid_cff("null", ""), "font-cmap"),
        (cid_cff("7", ""), "font-cmap"),
        (cmap("/UseCMap /Identity-H", CMAP), "font-cmap"),
        (cmap("/WMode 1", CMAP), "font-cmap"),
        (cmap("", b"/Identity-H usecmap"), "font-cmap"),
        (cmap("", b"1 begincidchar <20> 7"), "font-cmap"),
        (widths("/W 5"), "font-widths"),
        (widths("/W [7]"), "font-widths"),
        (widths("/W [7 8]"), "font-widths"),
        (widths("/W [7 6 500]"), "font-widths"),
        (widths("/W [7 [1] 2]"), "font-widths"),
        (widths("/W [70000 [1]]"), "font-widths"),
        (widths("/W [-1 [1]]"), "font-widths"),
        (widths("/W [7 /A 1]"), "font-widths"),
        (widths("/W [7 [/A]]"), "object"),
        (widths("/DW /A"), "object"),
        (widths("/W2 [7 [1 2]]"), "font-widths"),
        (widths("/W2 [7 8 1 2]"), "font-widths"),
        (widths("/DW2 5"), "font-widths"),
        (widths("/DW2 [1]"), "font-widths"),
        (
            cid_truetype("/Identity-H", "/CIDToGIDMap /X"),
            "cid-to-gid-map",
        ),
        (cid_opentype(2000, keyed()), "font-program"),
        (kinds(type0, "FontFile2", "", &glyphs), "font-program"),
        (kinds(type0, "FontFile3", open, &glyphs), "font-program"),
        (
            kinds(type0, "FontFile3", "/Subtype /Type1C", &keyed()),
            "font-program",
        ),
        (
            kinds(type2, "FontFile3", "/Subtype /CIDFontType0C", &keyed()),
            "font-program",
        ),
        (kinds(type2, "FontFile2", "", &keyed()), "font-program"),
    ];
    for (objs, what) in cases {
        let dict = String::from_utf8_lossy(&objs[0]).into_owned();
        assert_eq!(load(&objs).err(), Some(what), "{dict}");
    }
    // What the font has no use for is not looked at.
    let unused = "/W2 5 /DW2 5 /CIDToGIDMap /X";
    assert!(load(&cid_cff("/Identity-H", unused)).is_ok());

    let shows = [
        (cid_cff("/Identity-H", ""), "<0001> Tj"),
        (cid_cff("/Identity-H", ""), "<0000> Tj"),
        (cid_cff("/Identity-H", ""), "<000700> Tj"),
        (cid_truetype("/Identity-H", ""), "<0009> Tj"),
        (cmap("", CMAP), "<7F> Tj"),
        (cmap("", CMAP), "<80> Tj"),
        (cmap("", CMAP), "<9000> Tj"),
    ];
    for (font, show) in shows {
        let content = |mode| format!("BT /F 20 Tf 10 20 Td {mode} Tr {show} ET");
        let got = try_flat(PAGE, &content(0), &font);
        assert_eq!(got, refused("glyph"), "{show}");
        let got = try_flat(PAGE, &content(3), &font);
        assert!(got.is_ok(), "{show}: {got:?}");
    }
}

#[test]
fn a_glyph_that_is_a_bomb_refuses_only_the_page_that_shows_it() {
    let font = cid_type0("/Identity-H", "", &cff::tests::cid_bomb_font());
    assert_boxes(&font, "BT /F 20 Tf 10 20 Td <0007> Tj ET", &[]);
    let got = try_flat(PAGE, "BT /F 20 Tf 10 20 Td <0008> Tj ET", &font);
    assert_eq!(got, refused("glyph"));
}

#[test]
fn invisible_text_in_a_composite_font_never_refuses_the_page() {
    let bare = |dict: &str| vec![format!("<< /Subtype /Type0 {dict} >>").into_bytes()];
    let no_program = "/Encoding /Identity-H /DescendantFonts [<< /Subtype /CIDFontType2 >>]";
    let predefined = "/Encoding /GBK-EUC-H /DescendantFonts [<< /Subtype /CIDFontType0 >>]";
    // The font, whether the text after it has a position, and why it is refused when visible.
    let cases = [
        (bare(no_program), true, "font-substitute"),
        (cid_type0("/Identity-H", "", b"%!"), true, "font-program"),
        (bare(predefined), false, "font-cmap"),
        (cid_cff("/Identity-H", "/W 5"), false, "font-widths"),
        (bare(""), false, "font"),
    ];
    for (mut objs, known, what) in cases {
        let page = format!(
            "/Resources << /Font << /F 5 0 R /H {} 0 R >> >>",
            5 + objs.len()
        );
        objs.push(b"<< /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
        let hidden = "BT /F 20 Tf 10 20 Td 3 Tr <00070007> Tj [5 <0007> 5] TJ";
        let f = try_flat(&page, &format!("{hidden} ET"), &objs).unwrap();
        assert_ink(&f, what, |_, _| false);
        let visible = "/H 20 Tf 0 Tr (A) Tj ET";
        let got = try_flat(&page, &format!("{hidden} {visible}"), &objs);
        if known {
            assert!(got.is_ok(), "{what}: {got:?}");
        } else {
            assert_eq!(got, refused("text-position"), "{what}");
        }
        let got = try_flat(&page, &format!("{hidden} 1 1 Td {visible}"), &objs);
        assert!(got.is_ok(), "{what}: {got:?}");
        let got = try_flat(&page, "BT /F 20 Tf <0007> Tj ET", &objs);
        assert_eq!(got, refused(what));
    }
}

#[test]
fn a_composite_font_that_is_cut_off_is_drawn_or_refused() {
    let content = "BT /F 20 Tf 10 20 Td <20> Tj ET";
    let cmap = String::from_utf8_lossy(CMAP);
    let fonts = [
        (cid_cff("8 0 R", ""), cmap.to_string()),
        (cid_truetype("8 0 R", ""), cmap.replace("<20> 7", "<20> 1")),
    ];
    for (objs, cmap) in fonts {
        let whole = and_stream(objs, "", cmap.as_bytes());
        let got = try_flat(PAGE, content, &whole);
        assert!(got.is_ok(), "{got:?}");
        // The program, and the CMap. A stream is as long as before, for `/Length`.
        for i in [2, 3] {
            let start = whole[i].windows(7).position(|w| w == b"stream\n");
            let end = whole[i].len() - b"\nendstream".len();
            for len in (start.unwrap() + 7..end).step_by(7) {
                let mut objs = whole.clone();
                objs[i][len..end].fill(0);
                let got = try_flat(PAGE, content, &objs);
                let refused = matches!(got, Err(Error::Unrenderable { .. }));
                assert!(got.is_ok() || refused, "{i} {len}: {got:?}");
            }
        }
    }
}
