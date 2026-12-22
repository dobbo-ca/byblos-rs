//! Shadings by `sh` and as patterns. Most go from red at 0 to blue at 1.

use super::*;

/// `/S` is object 5, `/P` and `/E` are patterns of it, and `/F` is object 6.
const PAGE: &str = "/Resources << /Shading << /S 5 0 R >> \
                    /Pattern << /P << /PatternType 2 /Shading 5 0 R >> \
                    /M << /PatternType 2 /Shading 5 0 R /Matrix [1 0 0 1 100 0] >> \
                    /E << /PatternType 2 /Shading 5 0 R /ExtGState << /ca 0.5 >> >> \
                    /N << /PatternType 2 /Shading 5 0 R /ExtGState << /SA true /ca 1 >> >> >> \
                    /ExtGState << /H << /ca 0.5 >> /OVER << /OP true >> >> >>";

const RGB: &str = "/ColorSpace /DeviceRGB";
const MIX: &str = "/Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >>";
const FILL: &str = "0 0 200 100 re f";
const GREEN: [u8; 3] = [0, 255, 0];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

fn dict(entries: &str) -> Vec<u8> {
    format!("<< {entries} >>").into_bytes()
}

fn page(content: &str, extra: &[Vec<u8>]) -> Flat {
    try_flat(PAGE, content, extra).unwrap_or_else(|e| panic!("{content}: {e}"))
}

/// The colour at the part `t` of the way from red to blue.
fn mixed(t: f64) -> [f64; 3] {
    [255.0 * (1.0 - t), 0.0, 255.0 * t]
}

/// Asserts that the pixel is `want` within `most`, for what is rounded on the way.
fn assert_near(f: &Flat, (x, y): (i64, i64), want: [f64; 3], most: f64, name: &str) {
    let got = rgb(f, x, y);
    let near = |c: usize| (f64::from(got[c]) - want[c]).abs() <= most;
    assert!((0..3).all(near), "{name}: {x},{y}: {got:?} {want:?}");
}

/// The centre of a pixel in user space.
fn centre(x: i64, y: i64) -> (f64, f64) {
    (x as f64 + 0.5, 99.5 - y as f64)
}

fn pixels() -> impl Iterator<Item = (i64, i64)> {
    (0..200).flat_map(|x| (0..100).map(move |y| (x, y)))
}

#[test]
fn an_axial_shading_follows_its_axis() {
    let axial = |entries: &str| dict(&format!("/ShadingType 2 {RGB} {MIX} {entries}"));
    let short = "/Coords [50 0 150 0]";
    let across = |x: i64| (x as f64 + 0.5 - 50.0) / 100.0;
    // Outside its ends it is the page, a green background, or the colour of the end.
    let cases = [
        ("/S sh", "", [Some(WHITE), Some(WHITE)]),
        ("/S sh", "/Background [0 1 0]", [Some(WHITE), Some(WHITE)]),
        ("/S sh", "/Extend [true false]", [None, Some(WHITE)]),
        ("/S sh", "/Extend [false true]", [Some(WHITE), None]),
        ("/S sh", "/Extend [true true]", [None, None]),
        (
            "/Pattern cs /P scn 0 0 200 100 re f",
            "/Background [0 1 0]",
            [Some(GREEN), Some(GREEN)],
        ),
        (
            "/Pattern CS /P SCN 200 w 0 50 m 200 50 l S",
            "/Extend [true true] /AntiAlias true",
            [None, None],
        ),
        // It changes nothing.
        ("/Pattern cs /N scn 0 0 200 100 re f", "", [Some(WHITE); 2]),
    ];
    for (content, entries, ends) in cases {
        let f = page(content, &[axial(&format!("{short} {entries}"))]);
        for (x, y) in pixels() {
            let end = if x < 50 {
                ends[0]
            } else if x >= 150 {
                ends[1]
            } else {
                None
            };
            let want = end.map(|c| c.map(f64::from));
            let want = want.unwrap_or(mixed(across(x).clamp(0.0, 1.0)));
            assert_near(&f, (x, y), want, 1.0, &format!("{content} {entries}"));
        }
    }

    // Upward, on a page that is scaled, and half way down its domain.
    let up = axial("/Coords [0 0 0 50] /Domain [1 0.5]");
    let f = page("2 0 0 2 0 0 cm /S sh", &[up]);
    for (x, y) in pixels() {
        let (_, up) = centre(x, y);
        assert_near(&f, (x, y), mixed(1.0 - up / 200.0), 1.0, "up");
    }
    // The matrix of a pattern is from its space to that of the page, whatever the page does.
    let f = page(
        "3 0 0 3 7 7 cm /Pattern cs /M scn -9 -9 99 99 re f",
        &[axial("/Coords [-100 0 100 0]")],
    );
    for (x, y) in pixels() {
        assert_near(&f, (x, y), mixed((x as f64 + 0.5) / 200.0), 1.0, "matrix");
    }
    // A band thinner than a pixel keeps its place.
    let f = page("/S sh", &[axial("/Coords [50.2 0 50.4 0]")]);
    for (x, y) in pixels() {
        assert_eq!(rgb(&f, x, y) == WHITE, x != 50, "{x},{y}");
    }
}

#[test]
fn a_shading_is_painted_through_the_clip_the_box_and_the_state() {
    let gray = "/ColorSpace /DeviceGray /Function << /FunctionType 2 /Domain [0 1] /N 1 >>";
    // All of it is black.
    let black = |entries: &str| {
        let ends = "/Coords [0 0 1 0] /Domain [0 0] /Extend [true true]";
        dict(&format!("/ShadingType 2 {gray} {ends} {entries}"))
    };
    let circle = "140 50 m 140 72.1 122.1 90 100 90 c 77.9 90 60 72.1 60 50 c \
                  60 27.9 77.9 10 100 10 c 122.1 10 140 27.9 140 50 c h";
    let solid = page(&format!("{circle} W n {FILL}"), &[]);
    let f = page(&format!("{circle} W n /S sh"), &[black("")]);
    assert_eq!(f, solid);
    let f = page("/S sh", &[black("/BBox [20 10 60.5 30]")]);
    let boxed = |x: i64, y: i64| (20..61).contains(&x) && (70..90).contains(&y);
    assert_ink(&f, "box", boxed);
    // A box that is turned: 40 along the diagonal and 20 across.
    let turned = "0.8 0.6 -0.6 0.8 60 20 cm";
    let solid = page(&format!("{turned} 0 0 40 20 re f"), &[]);
    let f = page(&format!("{turned} /S sh"), &[black("/BBox [40 0 0 20]")]);
    assert_eq!(f, solid);
    // At a half, and with nothing left to be seen.
    let f = page("/H gs /S sh", &[black("")]);
    assert_eq!([0, 199].map(|x| rgb(&f, x, 50)), [[127; 3]; 2]);
    let f = page("300 0 9 9 re W n /S sh", &[black("")]);
    assert_ink(&f, "hidden", |_, _| false);
}

#[test]
fn a_function_shading_has_a_colour_at_each_point() {
    // The mean of both inputs, which are 0 to 1 over 100 points.
    let mean = "/FunctionType 4 /Domain [0 1 0 1] /Range [0 1]";
    let mean = stream_obj(mean, b"{ add 2 div }");
    let shading = "/ShadingType 1 /ColorSpace /DeviceGray /Function 6 0 R \
                   /Matrix [100 0 0 100 50 0] /Background [0]";
    let extra = [dict(shading), mean];
    let by_sh = page("/S sh", &extra);
    let by_pattern = page(&format!("/Pattern cs /P scn {FILL}"), &extra);
    for (x, y) in pixels() {
        let (at, up) = centre(x, y);
        let gray = [255.0 * (at - 50.0 + up) / 200.0; 3];
        let inside = (50..150).contains(&x);
        let want = if inside { gray } else { [255.0; 3] };
        assert_near(&by_sh, (x, y), want, 1.0, "sh");
        let want = if inside { gray } else { [0.0; 3] };
        assert_near(&by_pattern, (x, y), want, 1.0, "pattern");
    }
}

/// The greatest `s` of 0 to 1 for which the circle `s` goes through the point, if one does.
fn last_circle(c: [f64; 6], (x, y): (f64, f64)) -> Option<f64> {
    let off = |s: f64| {
        let at = |i: usize| c[i] + s * (c[i + 3] - c[i]);
        f64::hypot(x - at(0), y - at(1)) - at(2)
    };
    let step = |i: i32| f64::from(i) / 2000.0;
    let crosses = |i: &i32| (off(step(*i)) <= 0.0) != (off(step(*i + 1)) <= 0.0);
    (0..2000).rev().find(crosses).map(step)
}

#[test]
fn a_radial_shading_shows_the_last_circle_at_each_point() {
    let radial = |entries: &str| dict(&format!("/ShadingType 3 {RGB} {MIX} {entries}"));
    let cases = [
        // A disc, a ring, circles one inside the other, and a cone of both kinds.
        [100.0, 50.0, 0.0, 100.0, 50.0, 40.0],
        [100.0, 50.0, 40.0, 100.0, 50.0, 20.0],
        [80.0, 50.0, 5.0, 100.0, 50.0, 40.0],
        [50.0, 50.0, 10.0, 150.0, 50.0, 30.0],
        [50.0, 50.0, 20.0, 150.0, 50.0, 20.0],
        // The circles touch in one point.
        [60.0, 50.0, 0.0, 90.0, 50.0, 30.0],
    ];
    for c in cases {
        let coords = format!("/Coords {c:?}").replace(',', "");
        let f = page("/S sh", &[radial(&coords)]);
        let mut painted = 0;
        for (x, y) in pixels() {
            // Next to an edge it counts what the pixel touches.
            let (px, py) = centre(x, y);
            let around = [(0, 0), (-2, 0), (2, 0), (0, -2), (0, 2)];
            let found = around.map(|(dx, dy)| {
                let (dx, dy) = (f64::from(dx), f64::from(dy));
                last_circle(c, (px + dx, py + dy))
            });
            if found.iter().all(Option::is_none) {
                assert_eq!(rgb(&f, x, y), WHITE, "{c:?}: {x},{y}");
            } else if let [Some(s), Some(_), Some(_), Some(_), Some(_)] = found {
                assert_near(&f, (x, y), mixed(s), 2.0, &format!("{c:?}"));
                painted += 1;
            }
        }
        assert!(painted > 1000, "{c:?}: {painted}");
    }

    // Past the outer circle it is blue, and in the inner one red.
    let ring = "/Coords [100 50 20 100 50 40]";
    let cases = [
        ("", WHITE, WHITE),
        ("/Extend [true false]", RED, WHITE),
        ("/Extend [false true]", WHITE, BLUE),
        ("/Extend [true true]", RED, BLUE),
    ];
    for (extend, inner, outer) in cases {
        let f = page("/S sh", &[radial(&format!("{ring} {extend}"))]);
        let got = [100, 110, 150, 0].map(|x| rgb(&f, x, 50));
        assert_eq!(got, [inner, inner, outer, outer], "{extend}");
    }
}

#[test]
fn a_cone_thinner_than_a_pixel_is_painted() {
    // The axis is a quarter of a pixel from the top of row 49.
    let cases = [
        ("[0 50.25 0 100 50.25 1]", 0..101),
        ("[0 50.25 0 100 50.25 0.1] /Extend [false true]", 0..200),
        ("[50 50.25 0 150 50.25 1]", 50..151),
    ];
    for (coords, columns) in cases {
        let shading = dict(&format!("/ShadingType 3 {RGB} {MIX} /Coords {coords}"));
        let f = page("/S sh", &[shading]);
        for x in columns {
            assert_ne!(rgb(&f, x, 49), WHITE, "{coords}: {x}");
        }
    }
}

#[test]
fn a_small_curved_patch_is_painted() {
    // A lens 3 long and 1.35 high on the centres of row 89, between two sides that are points.
    let sides: [[u8; 6]; 4] = [
        [100, 105, 100, 105, 100, 105],
        [100, 105, 107, 114, 123, 114],
        [130, 105, 130, 105, 130, 105],
        [130, 105, 123, 96, 107, 96],
    ];
    let data = [&[0][..], sides.as_flattened(), &[0, 0, 255, 255]].concat();
    let dict = format!("/ShadingType 6 {RGB} {MIX} {BYTES} /Decode [0 25.5 0 25.5 0 1]");
    let f = page("/S sh", &[stream_obj(&dict, &data)]);
    for x in 10..13 {
        assert_ne!(rgb(&f, x, 89), WHITE, "{x}");
    }
}

/// Coordinates of a byte each, which are points, and values of a byte each.
const BYTES: &str = "/BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8";
const POINTS: &str = "/Decode [0 255 0 255 0 1]";

/// A mesh of type `kind` that goes from red to blue.
fn mesh(kind: i64, entries: &str, data: &[u8]) -> Vec<u8> {
    let dict = format!("/ShadingType {kind} {RGB} {MIX} {BYTES} {POINTS} {entries}");
    stream_obj(&dict, data)
}

#[test]
fn triangles_mix_the_colours_of_their_corners() {
    // Red at 20,20, green at 120,20 and blue at 20,80. Then black at 120,80 and white at 180,20.
    let triangle: &[u8] = &[
        0, 20, 20, 255, 0, 0, //
        0, 120, 20, 0, 255, 0, //
        0, 20, 80, 0, 0, 255,
    ];
    let corners = [(20.0, 20.0), (120.0, 20.0), (20.0, 80.0)];
    let colors = [[255.0, 0.0, 0.0], [0.0, 255.0, 0.0], [0.0, 0.0, 255.0]];
    let ([_, b, c], [_, green, blue]) = (corners, colors);
    let (black, white) = ((120.0, 80.0), (180.0, 20.0));
    let format = "/ShadingType 4 /ColorSpace /DeviceRGB /Decode [0 255 0 255 0 1 0 1 0 1]";

    // Over the side from the second corner to the third, and then over the one from the first
    // corner of that triangle to its third. A line end follows.
    let next: &[u8] = &[1, 120, 80, 0, 0, 0];
    let last: &[u8] = &[2, 180, 20, 255, 255, 255, b'\r', b'\n'];
    let one = (corners, colors);
    let two = ([b, c, black], [green, blue, [0.0; 3]]);
    let three = ([b, black, white], [green, [0.0; 3], [255.0; 3]]);
    let cases = [
        (triangle.to_vec(), vec![one]),
        ([triangle, next].concat(), vec![one, two]),
        ([triangle, next, last].concat(), vec![one, two, three]),
    ];
    for (data, triangles) in cases {
        let shading = stream_obj(&format!("{format} {BYTES}"), &data);
        let f = page("/S sh", &[shading]);
        for (x, y) in pixels() {
            let (px, py) = centre(x, y);
            let mut outside = true;
            for ([a, b, c], colors) in &triangles {
                let area = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
                    (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
                };
                let (p, all) = ((px, py), area(*a, *b, *c));
                let parts = [area(*b, *c, p), area(*c, *a, p), area(*a, *b, p)];
                let parts = parts.map(|v| v / all);
                // Away from the sides, which a triangle paints a little over.
                if parts.iter().all(|v| *v > 0.03) {
                    let sum = |c: usize| (0..3).map(|i| parts[i] * colors[i][c]).sum::<f64>();
                    let want = std::array::from_fn(sum);
                    assert_near(&f, (x, y), want, 1.0, "triangle");
                }
                outside &= parts.iter().any(|v| *v < -0.03);
            }
            if outside {
                assert_eq!(rgb(&f, x, y), WHITE, "{x},{y}");
            }
        }
    }
}

/// Asserts that `f` is `want` of each point inside a rectangle of user space, and that `rest` is
/// around it.
fn assert_mesh(f: &Flat, r: [f64; 4], rest: [u8; 3], want: impl Fn(f64, f64) -> f64) {
    let [x0, y0, x1, y1] = r;
    for (x, y) in pixels() {
        let (px, py) = centre(x, y);
        if (x0..x1).contains(&px) && (y0..y1).contains(&py) {
            assert_near(f, (x, y), mixed(want(px, py)), 3.0, "inside");
        } else {
            assert_eq!(rgb(f, x, y), rest, "{x},{y}");
        }
    }
}

#[test]
fn a_lattice_is_made_of_triangles() {
    // Two rows of three, and then a third.
    let data = [
        [20, 20, 0, 60, 20, 102, 120, 20, 255],
        [20, 50, 0, 60, 50, 102, 120, 50, 255],
        [20, 80, 0, 60, 80, 102, 120, 80, 255],
    ];
    let rows = [(2, 50.0), (3, 80.0)];
    for (count, top) in rows {
        let data = data[..count].concat();
        let lattice = mesh(5, "/VerticesPerRow 3 /Background [0 1 0]", &data);
        let shape = [20.0, 20.0, 120.0, top];
        // To 0.4 at 60, and on to 1.
        let want = |x: f64, _: f64| {
            if x < 60.0 {
                (x - 20.0) / 100.0
            } else {
                0.4 + (x - 60.0) / 100.0
            }
        };
        let f = page("/S sh", std::slice::from_ref(&lattice));
        assert_mesh(&f, shape, WHITE, want);
        let f = page(&format!("/Pattern cs /P scn {FILL}"), &[lattice]);
        assert_mesh(&f, shape, GREEN, want);
    }
}

/// The boundary of a patch from 20,20 to 110,80, and the points of one more to its right.
const SIDES: [[u8; 6]; 4] = [
    [20, 20, 20, 40, 20, 60],
    [20, 80, 50, 80, 80, 80],
    [110, 80, 110, 60, 110, 40],
    [110, 20, 80, 20, 50, 20],
];
const MORE_SIDES: [[u8; 8]; 2] = [
    [140, 20, 170, 20, 200, 20, 200, 40],
    [200, 60, 200, 80, 170, 80, 140, 80],
];

#[test]
fn a_patch_mixes_its_corners_and_goes_on_over_a_side() {
    // Red on the left and blue on the right, and red again at the far side of the second.
    let (sides, more) = (SIDES.as_flattened(), MORE_SIDES.as_flattened());
    let coons = [&[0][..], sides, &[0, 0, 255, 255]].concat();
    let coons_more = [&[2][..], more, &[0, 0]].concat();
    let inner = [50, 40, 50, 60, 80, 60, 80, 40];
    let tensor = [&[0][..], sides, &inner, &[0, 0, 255, 255]].concat();
    let inner = [140, 60, 140, 40, 170, 40, 170, 60];
    let tensor_more = [&[2][..], more, &inner, &[0, 0]].concat();
    for (kind, one, more) in [(6, coons, coons_more), (7, tensor, tensor_more)] {
        let f = page("/S sh", &[mesh(kind, "", &one)]);
        assert_mesh(&f, [20.0, 20.0, 110.0, 80.0], WHITE, |x, _| {
            (x - 20.0) / 90.0
        });
        let f = page("/S sh", &[mesh(kind, "", &[one, more].concat())]);
        assert_mesh(&f, [20.0, 20.0, 200.0, 80.0], WHITE, |x, _| {
            1.0 - (x - 110.0).abs() / 90.0
        });
    }
}

#[test]
fn a_patch_that_folds_shows_its_greatest_v() {
    // As v goes from 0 to 1, y goes from 20 up to 80 and back: 20 + 240 v (1 - v).
    let sides: [[u8; 6]; 4] = [
        [20, 20, 20, 100, 20, 100],
        [20, 20, 50, 20, 80, 20],
        [110, 20, 110, 100, 110, 100],
        [110, 20, 80, 20, 50, 20],
    ];
    let data = [&[0][..], sides.as_flattened(), &[0, 255, 255, 0]].concat();
    let f = page("/S sh", &[mesh(6, "", &data)]);
    for (x, y) in pixels() {
        let (px, py) = centre(x, y);
        if (21.0..109.0).contains(&px) && (21.0..70.0).contains(&py) {
            let v = 0.5 + (0.25 - (py - 20.0) / 240.0).sqrt();
            assert_near(&f, (x, y), mixed(v), 4.0, "fold");
        }
    }
}

#[test]
fn values_of_every_width_are_read() {
    // A triangle over the page whose corners are all at a third of the way, and the flags too.
    for (bits, component, flag) in [(1, 2, 2), (2, 4, 4), (12, 12, 8), (24, 8, 2), (32, 16, 8)] {
        let most = |bits: u32| ((1u64 << bits) - 1) as u32;
        let mut data = Vec::new();
        for (x, y) in [(0, 0), (1, 0), (0, 1)] {
            let codes = [
                (0, flag),
                (x * most(bits), bits),
                (y * most(bits), bits),
                (most(component) / 3, component),
            ];
            let mut ones = Vec::new();
            for (code, width) in codes {
                ones.extend((0..width).rev().map(|i| (code >> i) & 1));
            }
            data.extend(images::pack(&ones, 1));
        }
        let format = format!(
            "/ShadingType 4 {RGB} {MIX} /Decode [0 400 0 200 0 1] /BitsPerCoordinate {bits} \
             /BitsPerComponent {component} /BitsPerFlag {flag}"
        );
        let f = page("/S sh", &[stream_obj(&format, &data)]);
        for (x, y) in [(0, 99), (100, 50), (150, 80)] {
            assert_near(&f, (x, y), mixed(1.0 / 3.0), 1.0, &format);
        }
    }
}

#[test]
fn shadings_that_cannot_be_drawn_are_refused() {
    let coords = "/Coords [0 0 9 0]";
    let circles = "/Coords [50 50 0 50 50 9]";
    let two = "/Function << /FunctionType 2 /Domain [0 1] /C0 [1 0] /C1 [0 0] /N 1 >>";
    let cases = [
        (format!("/ShadingType 2 {MIX} {coords}"), "shading"),
        (format!("/ShadingType 8 {RGB} {MIX}"), "shading"),
        (format!("{RGB} {MIX} {coords}"), "shading"),
        (format!("/ShadingType 2 {RGB} {coords}"), "shading"),
        (format!("/ShadingType 2 {RGB} {MIX}"), "shading"),
        (format!("/ShadingType 2 {RGB} {two} {coords}"), "function"),
        (
            format!("/ShadingType 2 {RGB} /Function [] {coords}"),
            "function",
        ),
        (
            format!("/ShadingType 2 /ColorSpace /Pattern {MIX} {coords}"),
            "pattern",
        ),
        (
            format!("/ShadingType 2 /ColorSpace [/Indexed /DeviceGray 0 <00>] {MIX} {coords}"),
            "color-space",
        ),
        (
            format!("/ShadingType 2 {RGB} {MIX} /Coords [9 9 9 9]"),
            "shading",
        ),
        (
            format!("/ShadingType 2 {RGB} {MIX} {coords} /Extend [true]"),
            "shading",
        ),
        (
            format!("/ShadingType 2 {RGB} {MIX} {coords} /Extend [1 0]"),
            "shading",
        ),
        (
            format!("/ShadingType 2 {RGB} {MIX} {coords} /BBox [0 0 9 0]"),
            "shading",
        ),
        // One input is not enough.
        (format!("/ShadingType 1 {RGB} {MIX}"), "function"),
        // Circles that are the same, one below 0, and a disc that is too small to be found.
        (
            format!("/ShadingType 3 {RGB} {MIX} /Coords [9 9 9 9 9 9]"),
            "shading",
        ),
        (
            format!("/ShadingType 3 {RGB} {MIX} /Coords [9 9 -1 9 9 9]"),
            "shading",
        ),
        (
            format!("/ShadingType 3 {RGB} {MIX} /Coords [9 9 0 9 9 0.5]"),
            "shading",
        ),
        // A ring that is half a pixel wide on one side.
        (
            format!("/ShadingType 3 {RGB} {MIX} /Coords [100 50 20 109.5 50 30]"),
            "shading",
        ),
        // A mesh is a stream.
        (
            format!("/ShadingType 4 {RGB} {MIX} {BYTES} {POINTS}"),
            "shading",
        ),
    ];
    for (entries, what) in cases {
        let got = try_flat(PAGE, "/S sh", &[dict(&entries)]);
        assert_eq!(got, refused(what), "{entries}");
    }

    let good = dict(&format!("/ShadingType 3 {RGB} {MIX} {circles}"));
    let bad = format!("/ShadingType 3 {RGB} {MIX} {circles} /Background [1]");
    let bad = dict(&bad);
    let cyan = "/ColorSpace /DeviceCMYK /Function << /FunctionType 2 /Domain [0 1] \
                /C0 [1 0 0 0] /C1 [0 0 0 0] /N 1 >>";
    let cyan = dict(&format!("/ShadingType 2 {cyan} {coords}"));
    let cases = [
        ("/Pattern cs /P scn", &good, ""),
        ("/Pattern cs /P scn", &bad, "shading"),
        ("/S sh", &bad, ""),
        ("/Pattern cs 1 /P scn", &good, "operand"),
        ("/Pattern cs /E scn", &good, "ext-gstate"),
        ("/OVER gs /S sh", &good, ""),
        ("/OVER gs /S sh", &cyan, "overprint"),
        (
            "/OVER gs /Pattern cs /P scn 0 0 9 9 re f",
            &cyan,
            "overprint",
        ),
        ("/None sh", &good, "resource"),
        ("sh", &good, "operand"),
    ];
    for (content, shading, what) in cases {
        let got = try_flat(PAGE, content, std::slice::from_ref(shading));
        if what.is_empty() {
            assert!(got.is_ok(), "{content}: {got:?}");
        } else {
            assert_eq!(got, refused(what), "{content}");
        }
    }
}

#[test]
fn damaged_meshes_are_refused() {
    let one: &[u8] = &[0, 20, 20, 0, 0, 90, 20, 0, 0, 20, 90, 0];
    let patch = [&[0][..], SIDES.as_flattened(), &[0, 0, 255, 255]].concat();
    let with = |change: &str, by: &str| {
        let dict = format!("/ShadingType 4 {RGB} {MIX} {BYTES} {POINTS}");
        stream_obj(&dict.replace(change, by), one)
    };
    let cases = [
        // The data: cut off, with a flag that has no meaning, or with none before the first.
        mesh(4, "", &[]),
        mesh(6, "", b"\n"),
        mesh(4, "", &one[..11]),
        mesh(4, "", &one[..8]),
        mesh(4, "", &[one, &[3, 90, 90, 0]].concat()),
        mesh(4, "", &[1, 90, 90, 0]),
        mesh(6, "", &patch[..28]),
        mesh(6, "", &[&patch[..], b"garbage"].concat()),
        mesh(6, "", &[&[1][..], &patch[1..]].concat()),
        // Half a row, one row, and rows of one.
        mesh(5, "/VerticesPerRow 2", &[20, 20, 0, 90, 20, 0, 20, 90, 0]),
        mesh(5, "/VerticesPerRow 2", &[20, 20, 0, 90, 20, 0]),
        mesh(5, "/VerticesPerRow 1", &[20, 20, 0, 90, 20, 0]),
        mesh(5, "", &[20, 20, 0, 90, 20, 0]),
        mesh(5, "/VerticesPerRow 999999999999", &[20, 20, 0]),
        // The format.
        with("/BitsPerCoordinate 8", "/BitsPerCoordinate 7"),
        with("/BitsPerCoordinate 8", ""),
        with("/BitsPerComponent 8", "/BitsPerComponent 32"),
        with("/BitsPerFlag 8", "/BitsPerFlag 1"),
        with(POINTS, ""),
        with(POINTS, "/Decode [0 255 0 255]"),
    ];
    for (i, shading) in cases.into_iter().enumerate() {
        let got = try_flat(PAGE, "/S sh", &[shading]);
        assert_eq!(got, refused("shading"), "case {i}");
    }
    // Not visible: a triangle without an area.
    let flat: &[u8] = &[0, 20, 20, 0, 0, 90, 20, 0, 0, 50, 20, 0];
    let f = page("/S sh", &[mesh(4, "", flat)]);
    assert_ink(&f, "flat", |_, _| false);
    // A patch far larger than the page costs what is seen of it, and the work is bounded.
    let huge = mesh(6, "", &patch);
    let content = "10000000 0 0 10000000 -500000000 -500000000 cm /S sh";
    let lim = Limits {
        max_raster_work: 10_000_000,
        ..Limits::default()
    };
    let data = pdf(PAGE, content, std::slice::from_ref(&huge));
    assert!(flatten_with(data, 72.0, &lim).is_ok());
    let lim = Limits {
        max_raster_work: 50_000,
        ..Limits::default()
    };
    let got = flatten_with(pdf(PAGE, "/S sh", &[huge]), 72.0, &lim);
    assert_eq!(got, refused("raster-work"));
}
