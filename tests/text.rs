//! `extract_text` on the hand fixtures of tests/data/text (tests/text/compare.sh checks the
//! same files against `pdftotext`), on a stamped text layer, and at its limits.

use byblos::stamp::{PositionedWord, TextLayer, stamp_text_layer};
use byblos::text::{PageText, extract_text};
use byblos::{Error, Limits, Rect, Result};
use std::sync::atomic::AtomicBool;

fn run(data: &[u8], limits: &Limits) -> Result<Vec<PageText>> {
    extract_text(data, limits, &AtomicBool::new(false))
}

const HELVETICA: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";

/// A valid zlib header, then a reserved deflate block type: nothing decodes.
const CORRUPT: &str = "<< /Type /XObject /Subtype /Form /BBox [0 0 90 90] /Filter /FlateDecode \
                       /Length 7 >>\nstream\n\x78\x01\x07\0\0\0\0\nendstream";

fn stream(content: &str) -> String {
    format!(
        "<< /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

/// A one-page document that draws `content` with Helvetica as /F1.
fn one_page(content: &str) -> Vec<u8> {
    document("/Contents 4 0 R", content, HELVETICA, &[])
}

/// A one-page document: `page` is added to the page dictionary, object 4 is a stream of
/// `content`, object 5 is `font` (/F1) and `extra` starts at object 6.
fn document(page: &str, content: &str, font: &str, extra: &[String]) -> Vec<u8> {
    let mut bodies = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] {page} \
             /Resources << /Font << /F1 5 0 R >> >> >>"
        ),
        stream(content),
        font.to_string(),
    ];
    bodies.extend_from_slice(extra);
    pdf(&bodies)
}

/// A PDF whose objects 1.. are `bodies`; object 1 is the catalog.
fn pdf(bodies: &[String]) -> Vec<u8> {
    let mut buf = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        offsets.push(buf.len());
        buf.push_str(&format!("{} 0 obj\n{body}\nendobj\n", i + 1));
    }
    let start = buf.len();
    let size = bodies.len() + 1;
    buf.push_str(&format!("xref\n0 {size}\n0000000000 65535 f \n"));
    for off in offsets {
        buf.push_str(&format!("{off:010} 00000 n \n"));
    }
    buf.push_str(&format!(
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    ));
    buf.into_bytes()
}

#[test]
fn fixtures() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/text");
    let want = [
        ("annots", "page body\nfilled value\ntyped note\n"),
        ("boxes", "inside both\noutside cropbox\n"),
        ("cff", "Hello\n"),
        (
            "columns",
            "left first\nleft second\nright first\nright second\n",
        ),
        ("differences", "\u{410}\u{411}\u{412}\nfinal words\n"),
        ("encodings", "café naïve\nrésumé\nfinally floor\n"),
        ("forms", "invisible layer\ninside form\n"),
        ("hyphens", "an example and hyphenation here\nwell-known\n"),
        (
            "kerning",
            "Kerning works\nConsecutive strings\nspaced out words\n",
        ),
        ("ligatures", "final\noffice\nflower\n"),
        ("longtj", "long array\n"),
        ("rotation", "rotated words along\nupright again\n"),
        ("tounicode", "Hello\nABCDEF\n"),
        ("truetype", "plain café words\n"),
        ("type0", "Hello\nHel loe\n"),
        ("type3", "cats\nacts\n"),
    ];
    for (name, text) in want {
        let data = std::fs::read(format!("{dir}/{name}.pdf")).unwrap();
        let pages = run(&data, &Limits::default()).unwrap();
        let page = PageText {
            text: text.to_string(),
            ..PageText::default()
        };
        assert_eq!(pages, [page], "{name}");
    }
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), want.len());
}

#[test]
fn stamped_layer() {
    let word = |text: &str, x0: i64, y0: i64, x1: i64| PositionedWord {
        text: text.to_string(),
        bounds: Rect::new(x0, y0, x1, y0 + 12),
    };
    let tl = TextLayer {
        pages: vec![vec![
            word("Hello,", 72, 700, 112),
            word("world!", 120, 700, 160),
            word("again", 72, 680, 110),
        ]],
    };
    let cancel = AtomicBool::new(false);
    let data = stamp_text_layer(&one_page(""), &tl, None, &Limits::default(), &cancel).unwrap();
    let pages = run(&data, &Limits::default()).unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].text, "Hello, world!\nagain\n");
    assert_eq!(pages[0].unmapped, 0);
}

#[test]
fn a_damaged_page_is_skipped() {
    let content = "BT /F1 12 Tf 72 700 Td (body) Tj ET (abc";
    let pages = run(&one_page(content), &Limits::default()).unwrap();
    let page = PageText {
        skipped: true,
        ..PageText::default()
    };
    assert_eq!(pages, [page]);
}

/// The three pages are one that reads, one whose only content stream does not decode, and a blank
/// one: the second does not fail the call, and is not taken for the third.
#[test]
fn a_page_that_cannot_be_decoded_is_not_a_blank_page() {
    let page = |contents: &str| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] {contents} \
             /Resources << /Font << /F1 8 0 R >> >> >>"
        )
    };
    let data = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".to_string(),
        page("/Contents 6 0 R"),
        page("/Contents 7 0 R"),
        page(""),
        stream("BT /F1 12 Tf 72 700 Td (body) Tj ET"),
        CORRUPT.to_string(),
        HELVETICA.to_string(),
    ]);
    let want = [("body\n", false), ("", true), ("", false)].map(|(text, skipped)| PageText {
        text: text.to_string(),
        unmapped: 0,
        skipped,
    });
    assert_eq!(run(&data, &Limits::default()).unwrap(), want);
}

#[test]
fn dropped_operands_fail_the_call() {
    let data = one_page("BT /F1 12 Tf 72 700 Td [(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)] TJ ET");
    let limits = Limits {
        max_operands: 8,
        ..Limits::default()
    };
    assert!(matches!(
        run(&data, &limits),
        Err(Error::Limit {
            name: "operands",
            ..
        })
    ));
}

#[test]
fn max_text_shows_does_not_cut_text() {
    let data = one_page("BT /F1 12 Tf 72 700 Td (one) Tj ( two) Tj ( three) Tj ET");
    let limits = Limits {
        max_text_shows: 1,
        ..Limits::default()
    };
    assert_eq!(run(&data, &limits).unwrap()[0].text, "one two three\n");
}

#[test]
fn cancel() {
    let data = one_page("");
    let got = extract_text(&data, &Limits::default(), &AtomicBool::new(true));
    assert_eq!(got, Err(Error::Cancelled));
}

#[test]
fn type3_em_follows_the_font_matrix() {
    let widths = "40 ".repeat(95);
    for bbox in ["0 0 40 50", "0 0 0 0"] {
        let font = format!(
            "<< /Type /Font /Subtype /Type3 /FontBBox [{bbox}] /FontMatrix [1 0 0 1 0 0] \
             /CharProcs << >> /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 126 \
             /Widths [{widths}] >>"
        );
        // One-pixel kerns and a one-pixel baseline step, then a 30-pixel gap.
        let content = "q 0.12 0 0 0.12 72 700 cm BT /F1 1 Tf [(T) -1000 (h) 1000 (e)] TJ \
                       150 -1 Td [(T) 1000 (h) -1000 (e)] TJ ET Q";
        let data = document("/Contents 4 0 R", content, &font, &[]);
        let pages = run(&data, &Limits::default()).unwrap();
        assert_eq!(pages[0].text, "The The\n", "{bbox}");
    }
}

#[test]
fn superscripts_stay_on_the_line() {
    for (content, want) in [
        (
            "(21) Tj /F1 7 Tf 4.13 Ts (st) Tj 0 Ts /F1 10 Tf ( May) Tj",
            "21st May\n",
        ),
        ("(21) Tj /F1 7 Tf 11.12 4.13 Td (st) Tj", "21st\n"),
    ] {
        let content = format!("BT /F1 10 Tf 72 700 Td {content} ET");
        let pages = run(&one_page(&content), &Limits::default()).unwrap();
        assert_eq!(pages[0].text, want);
    }
}

#[test]
fn unreadable_streams_are_counted() {
    let body = "BT /F1 12 Tf 72 700 Td (body) Tj ET";
    let annot = "<< /Type /Annot /Subtype /Widget /Rect [10 10 100 100] /AP << /N 7 0 R >> >>";
    let cases = [
        // A corrupt element of /Contents.
        ("/Contents [4 0 R 6 0 R]", vec![CORRUPT.to_string()]),
        // A corrupt annotation appearance.
        (
            "/Contents 4 0 R /Annots [6 0 R]",
            vec![annot.to_string(), CORRUPT.to_string()],
        ),
    ];
    for (page, extra) in cases {
        let data = document(page, body, HELVETICA, &extra);
        let pages = run(&data, &Limits::default()).unwrap();
        let want = PageText {
            text: "body\n".to_string(),
            unmapped: 1,
            skipped: false,
        };
        assert_eq!(pages, [want], "{page}");
    }
}

/// A form that draws `content` with its own Helvetica, object 6 of [`document`].
fn appearance(content: &str) -> String {
    format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 90 90] \
         /Resources << /Font << /F1 5 0 R >> >> /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

#[test]
fn damage_in_one_appearance_keeps_the_others() {
    let annot = |rect: &str, form: u32| {
        format!("<< /Type /Annot /Subtype /Widget /Rect [{rect}] /AP << /N {form} 0 R >> >>")
    };
    let body = "BT /F1 12 Tf 72 700 Td (body) Tj ET";
    let typed = "BT /F1 12 Tf 10 40 Td (typed) Tj ET";
    let extra = [
        annot("10 10 100 100", 8),
        annot("200 200 290 290", 9),
        appearance("BT /F1 12 Tf (abc"),
        appearance(typed),
    ];
    let data = document(
        "/Contents 4 0 R /Annots [6 0 R 7 0 R]",
        body,
        HELVETICA,
        &extra,
    );
    let want = PageText {
        text: "body\ntyped\n".to_string(),
        unmapped: 1,
        skipped: false,
    };
    assert_eq!(run(&data, &Limits::default()).unwrap(), [want]);
}

#[test]
fn an_appearance_with_no_area_draws_nothing() {
    let extra = [
        "<< /Type /Annot /Subtype /Widget /Rect [0 0 0 0] /AP << /N 7 0 R >> >>".to_string(),
        appearance("BT /F1 12 Tf 10 40 Td (unseen) Tj ET"),
    ];
    let body = "BT /F1 12 Tf 72 700 Td (body) Tj ET";
    let data = document("/Contents 4 0 R /Annots [6 0 R]", body, HELVETICA, &extra);
    assert_eq!(run(&data, &Limits::default()).unwrap()[0].text, "body\n");
}
