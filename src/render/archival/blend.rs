//! Blend modes (ISO 32000-1 11.3.5), and the arithmetic of alphas and colours as parts of 255.
//!
//! Colours are blended as RGB, whatever blending colour space a group names.

/// A blend mode.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Blend {
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl Blend {
    /// The mode that `name` stands for in a PDF file.
    pub(super) fn named(name: &[u8]) -> Option<Blend> {
        Some(match name {
            b"Normal" | b"Compatible" => Blend::Normal,
            b"Multiply" => Blend::Multiply,
            b"Screen" => Blend::Screen,
            b"Overlay" => Blend::Overlay,
            b"Darken" => Blend::Darken,
            b"Lighten" => Blend::Lighten,
            b"ColorDodge" => Blend::ColorDodge,
            b"ColorBurn" => Blend::ColorBurn,
            b"HardLight" => Blend::HardLight,
            b"SoftLight" => Blend::SoftLight,
            b"Difference" => Blend::Difference,
            b"Exclusion" => Blend::Exclusion,
            b"Hue" => Blend::Hue,
            b"Saturation" => Blend::Saturation,
            b"Color" => Blend::Color,
            b"Luminosity" => Blend::Luminosity,
            _ => return None,
        })
    }

    /// The blend function of the mode (tables 136 and 137).
    pub(super) fn apply(self, backdrop: [u8; 3], source: [u8; 3]) -> [u8; 3] {
        let b = backdrop.map(|v| f64::from(v) / 255.0);
        let s = source.map(|v| f64::from(v) / 255.0);
        let each = |f: fn(f64, f64) -> f64| std::array::from_fn(|c| f(b[c], s[c]));
        let out: [f64; 3] = match self {
            Blend::Normal => s,
            Blend::Multiply => each(|b, s| b * s),
            Blend::Screen => each(screen),
            Blend::Overlay => each(|b, s| hard_light(s, b)),
            Blend::Darken => each(f64::min),
            Blend::Lighten => each(f64::max),
            Blend::ColorDodge => each(color_dodge),
            Blend::ColorBurn => each(color_burn),
            Blend::HardLight => each(hard_light),
            Blend::SoftLight => each(soft_light),
            Blend::Difference => each(|b, s| (b - s).abs()),
            Blend::Exclusion => each(|b, s| b + s - 2.0 * b * s),
            Blend::Hue => set_lum(set_sat(s, sat(b)), lum(b)),
            Blend::Saturation => set_lum(set_sat(b, sat(s)), lum(b)),
            Blend::Color => set_lum(s, lum(b)),
            Blend::Luminosity => set_lum(b, lum(s)),
        };
        out.map(|v| (v * 255.0).round() as u8)
    }
}

fn screen(b: f64, s: f64) -> f64 {
    b + s - b * s
}

fn hard_light(b: f64, s: f64) -> f64 {
    if s <= 0.5 {
        b * 2.0 * s
    } else {
        screen(b, 2.0 * s - 1.0)
    }
}

fn color_dodge(b: f64, s: f64) -> f64 {
    if s < 1.0 {
        (b / (1.0 - s)).min(1.0)
    } else {
        1.0
    }
}

fn color_burn(b: f64, s: f64) -> f64 {
    if s > 0.0 {
        1.0 - ((1.0 - b) / s).min(1.0)
    } else {
        0.0
    }
}

fn soft_light(b: f64, s: f64) -> f64 {
    if s <= 0.5 {
        return b - (1.0 - 2.0 * s) * b * (1.0 - b);
    }
    let d = if b <= 0.25 {
        ((16.0 * b - 12.0) * b + 4.0) * b
    } else {
        b.sqrt()
    };
    b + (2.0 * s - 1.0) * (d - b)
}

/// The luminosity of a colour, on the scale of its components.
pub(super) fn lum([r, g, b]: [f64; 3]) -> f64 {
    0.3 * r + 0.59 * g + 0.11 * b
}

/// The least and the greatest component.
fn ends([r, g, b]: [f64; 3]) -> (f64, f64) {
    (r.min(g).min(b), r.max(g).max(b))
}

fn sat(c: [f64; 3]) -> f64 {
    let (low, high) = ends(c);
    high - low
}

/// `c` with the luminosity `l`, brought back into range.
fn set_lum(c: [f64; 3], l: f64) -> [f64; 3] {
    let d = l - lum(c);
    let c = c.map(|v| v + d);
    let (low, high) = ends(c);
    // The components are at most 1 apart, so not both are out of range.
    let part = if low < 0.0 {
        l / (l - low)
    } else if high > 1.0 {
        (1.0 - l) / (high - l)
    } else {
        return c;
    };
    c.map(|v| l + (v - l) * part)
}

/// `c` with the saturation `s`.
fn set_sat(c: [f64; 3], s: f64) -> [f64; 3] {
    let (low, high) = ends(c);
    if high > low {
        c.map(|v| (v - low) * s / (high - low))
    } else {
        [0.0; 3]
    }
}

/// The product of two parts of 255.
pub(super) fn times(a: u8, b: u8) -> u8 {
    ((u32::from(a) * u32::from(b) + 127) / 255) as u8
}

/// The alpha of two paints on top of each other.
pub(super) fn both(a: u8, b: u8) -> u8 {
    255 - times(255 - a, 255 - b)
}

/// Paints `color` over the colour `p` at `alpha` in the Normal blend mode (ISO 32000-1 11.3.6).
pub(super) fn mix(p: &mut [u8], color: [u8; 3], alpha: u8) {
    let alpha = u32::from(alpha);
    for (d, s) in p.iter_mut().zip(color) {
        let mixed = u32::from(s) * alpha + u32::from(*d) * (255 - alpha);
        *d = ((mixed + 127) / 255) as u8;
    }
}

/// The colour that [`mix`] painted over `below` at `alpha`, which is not 0, to give `over`.
pub(super) fn unmix(over: [u8; 3], below: [u8; 3], alpha: u8) -> [u8; 3] {
    std::array::from_fn(|c| {
        let (over, below) = (f64::from(over[c]), f64::from(below[c]));
        let color = below + (over - below) * 255.0 / f64::from(alpha);
        // Out of range where `over` was rounded.
        color.round() as u8
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The backdrop is 0.2, 0.6, 0.8 and the source 0.4, 0.8, 0.2.
    #[test]
    fn every_mode_has_its_function() {
        let cases: [(&[u8], [u8; 3]); 17] = [
            (b"Normal", [102, 204, 51]),
            (b"Compatible", [102, 204, 51]),
            // 0.08, 0.48, 0.16.
            (b"Multiply", [20, 122, 41]),
            // 0.52, 0.92, 0.84.
            (b"Screen", [133, 235, 214]),
            // 2 * 0.2 * 0.4, then the screens of 0.2 with 0.8 and of 0.6 with 0.2.
            (b"Overlay", [41, 214, 173]),
            (b"Darken", [51, 153, 51]),
            (b"Lighten", [102, 204, 204]),
            // 0.2 / 0.6, over 1, 0.8 / 0.8.
            (b"ColorDodge", [85, 255, 255]),
            // Below 0, 1 - 0.4 / 0.8, 1 - 0.2 / 0.2.
            (b"ColorBurn", [0, 128, 0]),
            // 2 * 0.2 * 0.4, the screen of 0.6 with 0.6, 2 * 0.8 * 0.2.
            (b"HardLight", [41, 214, 82]),
            // 0.2 - 0.2 * 0.16, 0.6 + 0.6 * (sqrt(0.6) - 0.6), 0.8 - 0.6 * 0.16.
            (b"SoftLight", [43, 180, 180]),
            (b"Difference", [51, 51, 153]),
            // 0.44, 0.44, 0.68.
            (b"Exclusion", [112, 112, 173]),
            // The luminosity of the backdrop is 0.502 and its saturation 0.6; the source has 0.614
            // and 0.6. The source less 0.112.
            (b"Hue", [73, 175, 22]),
            (b"Saturation", [51, 153, 204]),
            (b"Color", [73, 175, 22]),
            // The backdrop and 0.112.
            (b"Luminosity", [80, 182, 233]),
        ];
        for (name, want) in cases {
            let got = Blend::named(name).map(|m| m.apply([51, 153, 204], [102, 204, 51]));
            assert_eq!(got, Some(want), "{}", String::from_utf8_lossy(name));
        }
        assert!(Blend::named(b"normal").is_none());
    }

    #[test]
    fn the_ends_of_the_modes() {
        let (black, white, gray) = ([0; 3], [255; 3], [128; 3]);
        let (red, blue) = ([255, 0, 0], [0, 0, 255]);
        let cases = [
            (Blend::ColorDodge, gray, white, white),
            (Blend::ColorDodge, black, gray, black),
            (Blend::ColorBurn, gray, black, black),
            (Blend::ColorBurn, white, gray, white),
            // Without a saturation or a hue.
            (Blend::Saturation, gray, red, gray),
            (Blend::Saturation, blue, gray, [28; 3]),
            (Blend::Hue, gray, red, gray),
            // Red at the luminosity of white, and white at that of blue.
            (Blend::Color, white, red, white),
            (Blend::Color, blue, white, [28; 3]),
            // Red at 0.5 would be 1.2 and 0.2.
            (Blend::Luminosity, red, gray, [255, 74, 74]),
            (Blend::Luminosity, red, black, black),
            (Blend::Luminosity, red, white, white),
        ];
        for (i, (mode, backdrop, source, want)) in cases.into_iter().enumerate() {
            assert_eq!(mode.apply(backdrop, source), want, "case {i}");
        }
    }

    /// What `Row::put` writes for an opaque paint without its sums.
    #[test]
    fn an_opaque_paint_replaces_what_was_there() {
        for d in 0..=255 {
            assert_eq!(both(d, u8::MAX), u8::MAX);
            for s in 0..=255 {
                let mut p = [d; 3];
                mix(&mut p, [s; 3], u8::MAX);
                assert_eq!(p, [s; 3]);
            }
        }
    }

    #[test]
    fn alphas_and_what_was_mixed() {
        assert_eq!((times(255, 77), times(128, 128), times(0, 9)), (77, 64, 0));
        assert_eq!((both(0, 77), both(128, 128), both(255, 9)), (77, 192, 255));
        for alpha in 1..=255 {
            for color in [0, 1, 100, 254, 255] {
                let mut p = [200; 3];
                mix(&mut p, [color; 3], alpha);
                let mixed = p;
                let [again, ..] = unmix(mixed, [200; 3], alpha);
                // A step of the mixed colour is 255 / alpha of the other.
                let most = 127.5 / f64::from(alpha) + 0.5;
                assert!(f64::from(again.abs_diff(color)) <= most, "{color} {alpha}");
                mix(&mut p, [0; 3], 0);
                assert_eq!(p, mixed);
            }
        }
    }
}
