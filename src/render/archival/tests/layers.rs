//! Optional content. Objects 5 and 6 are the groups `/A` and `/B`, 7 is `/M` and 8 is `/X`.

use super::*;
use crate::pdfdoc::tests::pdf_of_bytes;

const GROUP: &str = "<< /Type /OCG /Name (x) >>";

/// The default configuration of most tests: `/A` is on and `/B` is off.
const B_OFF: &str = "/OFF [6 0 R]";

/// The whole page.
const ALL: &str = "0 0 200 100 re f";

/// The left half of the page in `/A`, and the right half in `/B`.
const HALVES: &str = "/OC /A BDC 0 0 100 100 re f EMC /OC /B BDC 100 0 100 100 re f EMC";

/// A document with the entries `catalog` in its catalog, `page` in its page, and `extra` from
/// object 5.
fn document(catalog: &str, page: &str, content: &str, extra: &[Vec<u8>]) -> Vec<u8> {
    let resources = "/Properties << /A 5 0 R /B 6 0 R /M 7 0 R >> /XObject << /X 8 0 R >> \
                     /Font << /F << /Subtype /Type1 /BaseFont /Helvetica >> >> \
                     /ExtGState << /S << /SMask << /S /Luminosity /G 8 0 R >> >> >>";
    let mut objs = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 100] >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << {resources} >> {page} >>"
        )
        .into_bytes(),
        stream_obj("", content.as_bytes()),
    ];
    objs.extend_from_slice(extra);
    pdf_of_bytes(&objs)
}

/// The page of [`document`], flattened.
fn try_doc(catalog: &str, page: &str, content: &str, extra: &[Vec<u8>]) -> Result<Flat> {
    let data = document(catalog, page, content, extra);
    flatten_with(data, 72.0, &Limits::default())
}

/// The catalog entry for the default configuration `config`.
fn properties(config: &str) -> String {
    format!("/OCProperties << /OCGs [5 0 R 6 0 R] /D << {config} >> >>")
}

/// `content` in a document where `/B` is off, with `/M` and `/X`.
fn try_layers(content: &str, m: &str, x: Vec<u8>) -> Result<Flat> {
    let extra = [GROUP.into(), GROUP.into(), m.into(), x];
    try_doc(&properties(B_OFF), "", content, &extra)
}

/// Asserts that `got` is black left and right as `left` and `right` say, and white elsewhere.
fn assert_halves(got: Result<Flat>, name: &str, left: bool, right: bool) {
    let f = got.unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_ink(&f, name, |x, _| if x < 100 { left } else { right });
}

#[test]
fn the_default_configuration_says_which_groups_are_on() {
    let groups = [GROUP.into(), GROUP.into()];
    // Without one nothing turns a group off.
    for catalog in ["", "/OCProperties null"] {
        let got = try_doc(catalog, "", HALVES, &groups);
        assert_halves(got, catalog, true, true);
    }
    let cases = [
        ("", true, true),
        (B_OFF, true, false),
        ("/BaseState /ON /OFF [5 0 R 6 0 R]", false, false),
        ("/BaseState /OFF", false, false),
        ("/BaseState /OFF /ON [6 0 R]", false, true),
        ("/ON [5 0 R] /OFF [5 0 R]", false, true),
        // A reference to nothing is no group.
        ("/OFF [null 5 0 R 99 0 R]", false, true),
        ("/Intent /All /OFF [5 0 R]", false, true),
        ("/Intent [/Design /View]", true, true),
        // Keys for the list of layers that a viewer shows, and other configurations.
        ("/Name (x) /Order [5 0 R] /Locked [5 0 R]", true, true),
    ];
    for (config, left, right) in cases {
        let got = try_doc(&properties(config), "", HALVES, &groups);
        assert_halves(got, config, left, right);
    }

    let configs = [
        "/BaseState /Unchanged",
        "/BaseState /Other",
        "/Intent /Design",
        "/OFF 7",
        "/OFF [<< /Type /OCG >>]",
        "/AS 7",
        "/AS [<< >>]",
        "/AS [<< /Event /View /Category /View >>]",
    ];
    let whole = [
        "/OCProperties 7",
        "/OCProperties << >>",
        "/OCProperties << /D 7 >>",
        // The document does not list the group.
        "/OCProperties << /OCGs [6 0 R] /D << /BaseState /OFF >> >>",
    ];
    let whole = whole.map(String::from).into_iter();
    for catalog in configs.map(properties).into_iter().chain(whole) {
        let got = try_doc(&catalog, "", HALVES, &groups);
        assert_eq!(got, refused("optional-content"), "{catalog}");
        // It counts only when something is in a layer.
        assert_halves(try_doc(&catalog, "", ALL, &groups), &catalog, true, true);
    }
}

#[test]
fn without_optional_content_properties_everything_is_seen() {
    let form = "/Subtype /Form /BBox [0 0 200 100]";
    let stamp = "/Subtype /Stamp /F 4 /Rect [0 0 200 100] /AP << /N 8 0 R >>";
    let annot = format!("/Annots [<< {stamp} /OC 7 0 R >>]");
    for m in [
        "/P /AllOff /OCGs [5 0 R]",
        "/P /AnyOff /OCGs [5 0 R]",
        "/VE [/Not 5 0 R]",
    ] {
        let show = |page: &str, content: &str, layer: &str| {
            let m = format!("<< /Type /OCMD {m} >>");
            let x = stream_obj(&format!("{form} {layer}"), ALL.as_bytes());
            let extra = [GROUP.into(), GROUP.into(), m.into(), x];
            try_doc("", page, content, &extra)
        };
        let marked = format!("/OC /M BDC {ALL} EMC");
        assert_halves(show("", &marked, ""), m, true, true);
        assert_halves(show("", "/X Do", "/OC 7 0 R"), m, true, true);
        assert_halves(show(&annot, "", ""), m, true, true);
    }
}

#[test]
fn a_group_that_is_off_and_not_listed_is_not_settled() {
    let groups = [GROUP.into(), GROUP.into()];
    let a = "/OC /A BDC 0 0 100 100 re f EMC";
    let b = "/OC /B BDC 100 0 100 100 re f EMC";
    let catalogs = [
        "/OCProperties << /OCGs [5 0 R] /D << /OFF [6 0 R] >> >>",
        "/OCProperties << /D << /OFF [6 0 R] >> >>",
        "/OCProperties << /OCGs [5 0 R] /D << /BaseState /OFF /ON [5 0 R] /OFF [6 0 R] >> >>",
    ];
    for catalog in catalogs {
        let got = try_doc(catalog, "", b, &groups);
        assert_eq!(got, refused("optional-content"), "{catalog}");
        assert_halves(try_doc(catalog, "", a, &groups), catalog, true, false);
    }
    let got = try_doc("/OCProperties << /OCGs 7 /D << >> >>", "", a, &groups);
    assert_eq!(got, refused("optional-content"));
}

#[test]
fn looking_for_the_categories_of_a_usage_is_work() {
    let categories = "/Z ".repeat(2000);
    let config = format!("/AS [<< /Event /View /Category [{categories}] /OCGs [5 0 R] >>]");
    let keys: String = (0..2000).map(|i| format!("/K{i} 0 ")).collect();
    let group = format!("<< /Type /OCG /Name (x) /Usage << {keys} >> >>");
    let groups = [group.into(), GROUP.into()];
    let data = document(&properties(&config), "", HALVES, &groups);
    let lim = Limits {
        max_raster_work: 5_000_000,
        ..Limits::default()
    };
    assert_eq!(flatten_with(data, 72.0, &lim), refused("raster-work"));
}

#[test]
fn a_category_of_an_empty_usage_is_work() {
    let categories = "/Z ".repeat(3000);
    let groups = "5 0 R ".repeat(3000);
    let config = format!("/AS [<< /Event /View /Category [{categories}] /OCGs [{groups}] >>]");
    let group = "<< /Type /OCG /Name (x) /Usage << >> >>";
    let groups = [group.into(), GROUP.into()];
    let data = document(&properties(&config), "", HALVES, &groups);
    let lim = Limits {
        max_raster_work: 5_000_000,
        ..Limits::default()
    };
    assert_eq!(flatten_with(data, 72.0, &lim), refused("raster-work"));
}

#[test]
fn a_usage_that_changes_a_group_is_not_settled() {
    let auto = |event: &str, categories: &str| {
        format!("/AS [<< /Event /{event} /Category [{categories}] /OCGs [5 0 R 6 0 R] >>]")
    };
    let view = auto("View", "/View");
    let off = format!("/OFF [5 0 R] {view}");
    let cases = [
        // What the usage says, and whether `/A` is on: `None` when that is not settled.
        ("", &view, Some(true)),
        ("/View << /ViewState /ON >>", &view, Some(true)),
        ("/View << /ViewState /OFF >>", &view, None),
        ("/View << /ViewState /OFF >>", &off, Some(false)),
        ("/View << /ViewState /ON >>", &off, None),
        ("/View << >>", &view, Some(true)),
        // Nothing follows the zoom until a category says so.
        ("/Zoom << /min 2 >>", &view, Some(true)),
        ("/Zoom << /min 2 >>", &auto("View", "/View /Zoom"), None),
        // Not on a screen.
        (
            "/Print << /PrintState /OFF >>",
            &auto("Print", "/Print"),
            Some(true),
        ),
        ("/View 7", &view, None),
    ];
    for (usage, config, on) in cases {
        let group = format!("<< /Type /OCG /Name (x) /Usage << {usage} >> >>");
        let groups = [group.into(), GROUP.into()];
        let catalog = properties(config);
        let got = try_doc(&catalog, "", HALVES, &groups);
        match on {
            Some(on) => assert_halves(got, usage, on, true),
            None => assert_eq!(got, refused("optional-content"), "{usage} {config}"),
        }
        // The other group is as it was.
        let content = "/OC /B BDC 100 0 100 100 re f EMC";
        let got = try_doc(&catalog, "", content, &groups);
        assert_halves(got, usage, false, true);
    }
}

#[test]
fn a_membership_follows_its_policy_or_its_expression() {
    let content = format!("/OC /M BDC {ALL} EMC");
    // The object after /X.
    let show = |m: &str| {
        let m = format!("<< /Type /OCMD {m} >>");
        let endless = b"[/Not 9 0 R]".to_vec();
        let extra = [
            GROUP.into(),
            GROUP.into(),
            m.into(),
            b"null".to_vec(),
            endless,
        ];
        try_doc(&properties(B_OFF), "", &content, &extra)
    };
    let cases = [
        ("/OCGs 5 0 R", true),
        ("/OCGs 6 0 R", false),
        ("/OCGs [5 0 R 6 0 R]", true),
        ("/OCGs [6 0 R 6 0 R]", false),
        ("/P /AnyOn /OCGs [6 0 R 5 0 R]", true),
        ("/P /AllOn /OCGs [5 0 R 6 0 R]", false),
        ("/P /AllOn /OCGs [5 0 R 5 0 R]", true),
        ("/P /AnyOff /OCGs [5 0 R 6 0 R]", true),
        ("/P /AnyOff /OCGs [5 0 R]", false),
        ("/P /AllOff /OCGs [6 0 R 5 0 R]", false),
        ("/P /AllOff /OCGs [6 0 R]", true),
        // Without a group it has no effect.
        ("", true),
        ("/P /AnyOff /OCGs null", true),
        ("/P /AnyOn /OCGs []", true),
        ("/P /AllOn /OCGs [null]", true),
        ("/OCGs [null 6 0 R]", false),
        // The expression goes first.
        ("/VE [/Not 5 0 R] /OCGs 5 0 R", false),
        ("/VE [/Not 6 0 R]", true),
        ("/VE [/And 5 0 R 6 0 R]", false),
        ("/VE [/And 5 0 R]", true),
        ("/VE [/Or 6 0 R 5 0 R]", true),
        ("/VE [/Or 6 0 R [/Not 5 0 R]]", false),
        ("/VE [/And 5 0 R [/Not [/Or 6 0 R 6 0 R]]]", true),
    ];
    for (m, on) in cases {
        assert_halves(show(m), m, on, on);
    }
    let cases = [
        "/P /Some /OCGs 5 0 R",
        "/OCGs 7 0 R",
        "/OCGs 4 0 R",
        "/OCGs [<< /Type /OCG >>]",
        "/VE []",
        "/VE [5 0 R]",
        "/VE [/And]",
        "/VE [/Not 5 0 R 6 0 R]",
        "/VE [/Xor 5 0 R 6 0 R]",
        // Without an end.
        "/VE 9 0 R",
    ];
    for m in cases {
        assert_eq!(show(m), refused("optional-content"), "{m}");
    }
}

#[test]
fn what_is_in_a_layer_that_is_off_is_not_painted() {
    let show = |content: &str| try_layers(content, "null", b"null".to_vec());
    let cases = [
        // The layers nest, and other marks between them change nothing.
        ("/OC /B BDC /OC /A BDC # EMC # EMC", false),
        ("/OC /A BDC /OC /B BDC EMC # EMC", true),
        ("/OC /B BDC /P BMC EMC # EMC", false),
        ("/P BMC /OC /B BDC EMC # EMC", true),
        ("/OC /B BDC EMC EMC #", true),
        ("/OC /A BDC #", true),
        // A point has no content, and the tag of a layer is only /OC.
        ("/OC /B DP #", true),
        ("/P /B BDC # EMC", true),
        // Nothing in it is looked for.
        ("/OC /B BDC /No Do /No sh EMC", false),
        ("/OC /B BDC BI /W 1 /H 1 /CS /No ID x EI EMC", false),
        ("/OC /B BDC 200 w 0 50 m 200 50 l S # EMC", false),
        ("/OC /B BDC BT /F 200 Tf 1 Tr (H) Tj ET EMC", false),
    ];
    for (content, on) in cases {
        let content = content.replace('#', ALL);
        assert_halves(show(&content), &content, on, on);
    }

    // The graphics state goes on as if it was on.
    let pairs = [
        ("/OC /B BDC 0 0 50 100 re W f EMC #", "0 0 50 100 re f"),
        ("/OC /B BDC 1 0 0 1 50 0 cm EMC #", "50 0 150 100 re f"),
        ("/OC /B BDC 1 0 0 rg EMC #", "1 0 0 rg #"),
        (
            "BT /F 20 Tf 10 20 Td /OC /B BDC (HH) Tj EMC (H) Tj ET",
            "BT /F 20 Tf 10 20 Td 3 Tr (HH) Tj 0 Tr (H) Tj ET",
        ),
        (
            "/OC /B BDC BT /F 90 Tf 7 Tr (H) Tj ET EMC #",
            "BT /F 90 Tf (H) Tj ET",
        ),
    ];
    for (content, same) in pairs {
        let content = content.replace('#', ALL);
        let want = show(&same.replace('#', ALL)).unwrap();
        assert_eq!(show(&content), Ok(want), "{content}");
    }

    let cases = [
        ("/OC /B BDC", "content-end"),
        ("/OC BMC EMC", "optional-content"),
        ("/OC << /Type /OCG >> BDC EMC", "optional-content"),
        ("/OC /No BDC EMC", "resource"),
        ("BDC EMC", "operand"),
        ("/OC /B BDC 0 0 9 re f EMC", "operand"),
    ];
    for (content, what) in cases {
        assert_eq!(show(content), refused(what), "{content}");
    }
    // Neither says that it is a group for viewing.
    for group in ["<< /Name (x) >>", "<< /Type /OCG /Intent /Design >>"] {
        let extra = [group.into(), GROUP.into()];
        let got = try_doc(&properties(B_OFF), "", HALVES, &extra);
        assert_eq!(got, refused("optional-content"), "{group}");
    }
}

#[test]
fn xobjects_and_annotations_can_be_in_a_layer() {
    let form = "/Subtype /Form /BBox [0 0 200 100]";
    let image = "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray";
    let either = "<< /Type /OCMD /OCGs [5 0 R 6 0 R] >>";
    let page = |dict: &str| {
        let stamp = "/Subtype /Stamp /F 4 /Rect [0 0 200 100] /AP << /N 8 0 R >>";
        format!("/Annots [<< {stamp} {dict} >>]")
    };
    let cases = [
        ("", true),
        ("/OC null", true),
        ("/OC 5 0 R", true),
        ("/OC 6 0 R", false),
        ("/OC 7 0 R", true),
    ];
    for (layer, on) in cases {
        let x = |dict: &str, data: &[u8]| stream_obj(&format!("{dict} {layer}"), data);
        let got = try_layers("/X Do", either, x(form, ALL.as_bytes()));
        assert_halves(got, layer, on, on);
        let got = try_layers("200 0 0 100 0 0 cm /X Do", either, x(image, &[0]));
        assert_halves(got, layer, on, on);

        // On the appearance of an annotation, and on the annotation.
        let show = |page: &str, x: Vec<u8>| {
            let extra = [GROUP.into(), GROUP.into(), either.into(), x];
            try_doc(&properties(B_OFF), page, "", &extra)
        };
        let got = show(&page(""), x(form, ALL.as_bytes()));
        assert_halves(got, layer, on, on);
        let got = show(&page(layer), stream_obj(form, ALL.as_bytes()));
        assert_halves(got, layer, on, on);
    }

    // One that is off is not read.
    let off = stream_obj(&format!("{form} /OC 6 0 R"), b"what");
    assert_halves(try_layers("/X Do", "null", off), "off", false, false);
    // What a mask without its group lets through is not settled.
    let mask = "/Group << /S /Transparency /CS /DeviceGray >>";
    for (layer, what) in [("5 0 R", None), ("6 0 R", Some("optional-content"))] {
        let dict = format!("{form} {mask} /OC {layer}");
        let content = format!("/S gs {ALL}");
        let white = format!("1 g {ALL}");
        let got = try_layers(&content, "null", stream_obj(&dict, white.as_bytes()));
        match what {
            None => assert_halves(got, layer, true, true),
            Some(what) => assert_eq!(got, refused(what)),
        }
    }
}

#[test]
fn a_hidden_image_with_alternates_is_refused() {
    let image = "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray \
                 /OC 6 0 R /Alternates [<< /Image 8 0 R >>]";
    let x = stream_obj(image, &[0]);
    let got = try_layers("200 0 0 100 0 0 cm /X Do", GROUP, x);
    assert_eq!(got, refused("optional-content"));
}
