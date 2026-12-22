//! Annotations. Object 5 is an appearance stream that paints all of its box.

use super::*;
use crate::pdfdoc::tests::pdf_of_bytes;

const ALL: &[u8] = b"-99 -99 999 999 re f";

/// An annotation with object 5 as its appearance, on the pixels 20..60 by 70..90.
const STAMP: &str = "/Subtype /Stamp /Rect [20 10 60 30] /AP << /N 5 0 R >>";

fn form() -> Vec<u8> {
    stream_obj("/Subtype /Form /BBox [0 0 10 10]", ALL)
}

/// The page with one annotation; `extra` are the objects from 5.
fn try_annot(annot: &str, extra: &[Vec<u8>]) -> Result<Flat> {
    try_flat(&format!("/Annots [<< {annot} >>]"), "", extra)
}

/// Asserts what the page with one annotation is: `""` for blank, `"ink"` for the pixels of
/// [`STAMP`] in black, and the reason of a refusal.
fn assert_annot(annot: &str, extra: &[Vec<u8>], want: &str) {
    match (try_annot(annot, extra), want) {
        (Ok(f), "" | "ink") => assert_ink(&f, annot, |x, y| {
            want == "ink" && (20..60).contains(&x) && (70..90).contains(&y)
        }),
        (Err(Error::Unrenderable { page: 1, what }), _) => assert_eq!(what, want, "{annot}"),
        (got, _) => panic!("{annot}: {got:?}, not {want}"),
    }
}

#[test]
fn an_appearance_is_fitted_to_its_rectangle() {
    let boxes = [
        "/Subtype /Form /BBox [0 0 10 10]",
        "/BBox [15 15 5 5]",
        "/Subtype /Form /BBox [0 0 10 10] /Matrix [2 0 0 2 7 7]",
        "/Subtype /Form /BBox [0 0 10 20] /Matrix [0 1 -1 0 0 0]",
        "/Subtype /Form /BBox [0 0 10 10] /Matrix [-1 0 0 -1 0 0]",
    ];
    for dict in boxes {
        assert_annot(STAMP, &[stream_obj(dict, ALL)], "ink");
    }
    let reversed = "/Subtype /Stamp /Rect [60 30 20 10] /AP << /N 5 0 R >>";
    assert_annot(reversed, &[form()], "ink");

    // A quarter turn puts the left half of the box at the bottom.
    let turned = "/Subtype /Form /BBox [0 0 10 20] /Matrix [0 1 -1 0 0 0]";
    let f = try_annot(STAMP, &[stream_obj(turned, b"0 0 5 20 re f")]);
    assert_ink(&f.unwrap(), "quarter turn", |x, y| {
        (20..60).contains(&x) && (80..90).contains(&y)
    });
    // An eighth makes a diamond that touches the sides of the rectangle.
    let turned = "/Subtype /Form /BBox [0 0 10 10] /Matrix [1 1 -1 1 0 0]";
    let whole = "/Subtype /Stamp /Rect [50 0 150 100] /AP << /N 5 0 R >>";
    let f = try_annot(whole, &[stream_obj(turned, ALL)]).unwrap();
    for (x, y) in [(100, 50), (52, 50), (147, 50), (100, 2), (100, 97)] {
        assert_eq!(rgb(&f, x, y), BLACK, "{x},{y}");
    }
    for (x, y) in [(55, 5), (145, 5), (55, 95), (145, 95), (49, 50)] {
        assert_eq!(rgb(&f, x, y), WHITE, "{x},{y}");
    }
}

#[test]
fn an_appearance_starts_afresh_over_the_page() {
    let page = format!("/Annots [<< {STAMP} >> << {STAMP} >>]");
    let content = "1 0 0 rg 1 0 0 1 50 0 cm 0 0 1 1 re W n";
    let f = try_flat(&page, content, &[form()]).unwrap();
    assert_ink(&f, "state", |x, y| {
        (20..60).contains(&x) && (70..90).contains(&y)
    });
    let white = stream_obj("/BBox [0 0 1 1]", b"1 g 0 0 1 1 re f");
    let f = try_flat(&page, "0 0 200 100 re f", &[white]).unwrap();
    assert_ink(&f, "over", |x, y| {
        !((20..60).contains(&x) && (70..90).contains(&y))
    });

    // Its resources are its own.
    let gs = "/Resources << /ExtGState << /G << /LW 1 >> >> >>";
    let page = format!("{gs} /Annots [<< {STAMP} >>]");
    let used = stream_obj("/BBox [0 0 1 1]", b"/G gs");
    let got = try_flat(&page, "/G gs", &[used]);
    assert_eq!(got, refused("resource"));
    let used = stream_obj(&format!("/BBox [0 0 1 1] {gs}"), b"/G gs");
    assert!(try_flat(&page, "/G gs", &[used]).is_ok());
}

#[test]
fn the_flags_choose_what_is_drawn() {
    let cases = [
        (0, "ink"),
        // Invisible is for kinds that are not known, then Print, NoZoom, NoRotate, ReadOnly,
        // Locked and LockedContents.
        (1, "ink"),
        (4, "ink"),
        (8, "ink"),
        (16, "ink"),
        (64, "ink"),
        (128, "ink"),
        (512, "ink"),
        // Hidden, with and without others.
        (2, ""),
        (6, ""),
        (38, ""),
        // Not viewed, and then printed.
        (32, ""),
        (36, "annotation-print-only"),
    ];
    for (flags, want) in cases {
        assert_annot(&format!("{STAMP} /F {flags}"), &[form()], want);
    }
    let page = format!("/Rotate 90 /Annots [<< {STAMP} /F 16 >>]");
    let got = try_flat(&page, "", &[form()]);
    assert_eq!(got, refused("annotation-no-rotate"));
    let page = format!("/Rotate 90 /Annots [<< {STAMP} >>]");
    let f = try_flat(&page, "", &[form()]).unwrap();
    assert_ink(&f, "turned", |x, y| {
        (10..30).contains(&x) && (20..60).contains(&y)
    });
}

#[test]
fn the_state_chooses_the_appearance() {
    let blank = stream_obj("/BBox [0 0 1 1]", b"");
    let extra = [form(), blank, b"<< /On 5 0 R >>".to_vec()];
    let both = "<< /On 5 0 R /Off 6 0 R >>";
    let cases = [
        (both, "/AS /On", "ink"),
        (both, "/AS /Off", ""),
        ("<< /On 6 0 R /Off 5 0 R >>", "/AS /Off", "ink"),
        ("<< /On 5 0 R >>", "/AS /On", "ink"),
        ("7 0 R", "/AS /On", "ink"),
        // The off state needs none.
        ("<< /On 5 0 R >>", "/AS /Off", ""),
        ("7 0 R", "/AS /Off /V /Off", ""),
        ("7 0 R", "/AS /Yes", "annotation"),
        ("7 0 R", "", "annotation"),
        ("<< /On 9 0 R >>", "/AS /On", "annotation"),
        ("9 0 R", "/AS /On", "annotation"),
        ("[5 0 R]", "/AS /On", "annotation"),
    ];
    for (normal, state, want) in cases {
        let rect = "/Subtype /Widget /Rect [20 10 60 30]";
        let annot = format!("{rect} {state} /AP << /N {normal} >>");
        assert_annot(&annot, &extra, want);
    }
    // Only a button has an off state: a viewer makes up a stamp.
    let stamp = "/Subtype /Stamp /Rect [20 10 60 30] /AS /Off /AP << /N << /On 5 0 R >> >>";
    assert_annot(stamp, &extra, "annotation");
}

#[test]
fn a_fixed_print_watermark_is_refused() {
    let mark = "/Subtype /Watermark /Rect [20 10 60 30] /AP << /N 5 0 R >>";
    let fixed = format!("{mark} /FixedPrint << /Type /FixedPrint /V 1 >>");
    assert_annot(&fixed, &[form()], "annotation-fixed-print");
    assert_annot(&format!("{mark} /FixedPrint null"), &[form()], "ink");
}

#[test]
fn searching_a_large_field_or_group_is_work() {
    let junk: String = (0..20_000).map(|i| format!("/J{i} 0 ")).collect();
    let junk = format!("<< {junk}>>").into_bytes();
    let widget = "/Annots [<< /Subtype /Widget /Rect [20 10 60 30] /Parent 5 0 R >>]";
    let group = stream_obj("/BBox [0 0 9 9] /Group 6 0 R", b"");
    let drawn = "/Annots [<< /Subtype /Stamp /Rect [20 10 60 30] /AP << /N 5 0 R >> >>]";
    let lim = Limits {
        max_raster_work: 100_000,
        ..Limits::default()
    };
    for data in [
        pdf(widget, "", std::slice::from_ref(&junk)),
        pdf(drawn, "", &[group, junk.clone()]),
    ] {
        assert!(flatten_with(data.clone(), 72.0, &Limits::default()).is_ok());
        assert_eq!(flatten_with(data, 72.0, &lim), refused("raster-work"));
    }
}

#[test]
fn a_link_without_a_visible_border_paints_nothing() {
    const SEEN: &str = "annotation-appearance";
    let cases = [
        ("/Border [0 0 0]", ""),
        ("/Border [0 0 0 [3 2]]", ""),
        ("/Border 6 0 R", ""),
        ("/BS << /W 0 >>", ""),
        ("/BS << /W 0 >> /Border [0 0 1]", ""),
        ("/C []", ""),
        ("/Border [0 0 0] /AP << /D 5 0 R >>", ""),
        ("/AP << /N 5 0 R >>", "ink"),
        // The border is there unless the link says otherwise.
        ("", SEEN),
        ("/C [1 0 0]", SEEN),
        ("/Border [0 0 1]", SEEN),
        ("/Border null", SEEN),
        ("/BS << /S /U >>", SEEN),
        ("/BS << /W 2 >> /Border [0 0 0]", SEEN),
        ("/Border [0 0]", "annotation"),
        ("/Border 7", "annotation"),
        ("/Border [0 0 (x)]", "object"),
        ("/BS 7", "annotation"),
    ];
    let extra = [form(), b"[0 0 0]".to_vec()];
    for (entries, want) in cases {
        let link = format!("/Subtype /Link /Rect [20 10 60 30] {entries}");
        assert_annot(&link, &extra, want);
    }
    assert_annot("/Subtype /Link /Border [0 0 0]", &[], "");
}

#[test]
fn a_field_without_an_appearance_must_be_empty() {
    const SEEN: &str = "annotation-appearance";
    let cases = [
        ("", ""),
        ("/FT /Sig", ""),
        ("/MK << /R 90 >>", ""),
        ("/Parent 5 0 R", ""),
        ("/V null", ""),
        ("/V (x)", SEEN),
        ("/V /Off", SEEN),
        ("/Opt [(a)]", SEEN),
        ("/MK << /BC [0] >>", SEEN),
        ("/MK << /CA (x) >>", SEEN),
        // The value is that of the field above it.
        ("/Parent 6 0 R", SEEN),
        ("/Parent 7 0 R", SEEN),
        // A loop.
        ("/Parent 8 0 R", "object"),
        ("/Parent 9 0 R", "object"),
        ("/MK 7", "annotation"),
    ];
    let extra = [
        "<< /T (a) >>",
        "<< /T (b) /V (x) >>",
        "<< /T (c) /Parent 6 0 R >>",
        "<< /T (d) /Parent 8 0 R >>",
    ];
    let extra = extra.map(|o| o.as_bytes().to_vec());
    for (entries, want) in cases {
        let widget = format!("/Subtype /Widget /Rect [20 10 60 30] {entries}");
        assert_annot(&widget, &extra, want);
    }
    // A signature that is not to be seen.
    let point = "/Subtype /Widget /Rect [9 9 9 9] /V << >>";
    assert_annot(point, &[], "");
}

#[test]
fn a_document_can_ask_for_new_appearances() {
    let flat = |form: &str, annot: &str| {
        let objs = [
            format!("<< /Type /Catalog /Pages 2 0 R /AcroForm {form} >>").into_bytes(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 100] >>".to_vec(),
            format!("<< /Type /Page /Parent 2 0 R /Annots [<< {annot} >>] >>").into_bytes(),
            b"null".to_vec(),
            self::form(),
            b"<< /NeedAppearances 7 0 R >>".to_vec(),
            b"true".to_vec(),
        ];
        flatten_with(pdf_of_bytes(&objs), 72.0, &Limits::default())
    };
    let widget = "/Subtype /Widget /Rect [20 10 60 30] /AP << /N 5 0 R >>";
    let anew = "<< /NeedAppearances true >>";
    for form in [anew, "6 0 R"] {
        assert_eq!(flat(form, widget), refused("need-appearances"), "{form}");
    }
    for form in ["null", "<< >>", "<< /NeedAppearances false >>"] {
        assert_eq!(rgb(&flat(form, widget).unwrap(), 30, 80), BLACK, "{form}");
    }
    // What is not a field, or not visible, stays as it is.
    assert_eq!(rgb(&flat(anew, STAMP).unwrap(), 30, 80), BLACK);
    let hidden = format!("{widget} /F 2");
    assert_eq!(rgb(&flat(anew, &hidden).unwrap(), 30, 80), WHITE);
    assert_eq!(flat("7 0 R", widget), refused("object"));
}

#[test]
fn what_a_viewer_draws_by_itself_is_refused() {
    let kinds = "Text FreeText Line Square Circle Polygon PolyLine Highlight Underline Squiggly \
                 StrikeOut Stamp Caret Ink FileAttachment Sound Movie Screen Redact Watermark New";
    for kind in kinds.split_whitespace() {
        let annot = format!("/Subtype /{kind} /Rect [20 10 60 30]");
        assert_annot(&annot, &[], "annotation-appearance");
        let drawn = format!("{annot} /AP << /N 5 0 R >>");
        assert_annot(&drawn, &[form()], "ink");
    }
    // The window of a note, and what is fitted to a point.
    let popup = "/Subtype /Popup /Rect [20 10 60 30]";
    assert_annot(popup, &[], "");
    let popup = format!("{popup} /AP << /N 5 0 R >>");
    assert_annot(&popup, &[form()], "");
    let point = "/Subtype /Stamp /Rect [9 9 9 9] /AP << /N 5 0 R >>";
    assert_annot(point, &[form()], "");
}

#[test]
fn appearances_that_cannot_be_drawn_are_refused() {
    let ap = "/AP << /N 5 0 R >>";
    let cases = [
        ("/Rect [20 10 60 30]", "/OC << >>", "optional-content"),
        ("/Rect [20 10 60 30]", "/BM /Multiply", "blend-mode"),
        ("/Rect [20 10 60 30]", "/BM /Normal", "ink"),
        ("", "", "annotation"),
        ("/Rect [20 10 60]", "", "annotation"),
        // No scale takes the box onto a line.
        ("/Rect [20 10 60 10]", "", "annotation"),
        ("/Rect [20 10 20 30]", "", "annotation"),
    ];
    for (rect, entries, want) in cases {
        let annot = format!("/Subtype /Stamp {rect} {entries} {ap}");
        assert_annot(&annot, &[form()], want);
    }
    let cases = [
        ("/BBox [0 0 9 9] /OC << >>", "", "optional-content"),
        ("/BBox [0 0 9 9] /Subtype /Image", "", "annotation"),
        ("/BBox [0 0 0 9]", "", "annotation"),
        ("/BBox [0 0 9 9] /Matrix [1 0 0 0 0 0]", "", "annotation"),
        ("", "", "form"),
        ("/BBox [0 0 9 9]", "/S sh", "resource"),
        ("/BBox [0 0 9 9]", "0 0 9", "content-end"),
        ("/BBox [0 0 9 9] /Filter /DCTDecode", "", "form"),
    ];
    for (dict, content, want) in cases {
        let form = stream_obj(dict, content.as_bytes());
        assert_annot(STAMP, &[form], want);
    }

    let page = format!("/Annots [<< {STAMP} >> << {STAMP} >>]");
    let lim = Limits {
        max_form_invocations: 1,
        ..Limits::default()
    };
    let got = flatten_with(pdf(&page, "", &[form()]), 72.0, &lim);
    assert_eq!(got, refused("form-invocations"));
}
