//! Colour spaces (ISO 32000-1 8.6) and the colours in them, as sRGB.
//!
//! CalGray, CalRGB and Lab are converted by their formulas, adapted from their white point to that
//! of sRGB. An ICC profile is not read: it is taken for the device space with as many components,
//! or for Lab when its dictionary says that it is one. Separation and DeviceN are painted by their
//! alternate space, as on any device without the colorant.

use super::function::{Function, MAX_VALUES};
use super::image::TRAILING_BYTES;
use super::pattern::Pattern;
use super::*;
use crate::render::page::{cmyk_color, gray_color, rgb_color};
use pdf::Bytes;
use pdf::object::string::{hex_decode, unescape};

/// What a colour space in [`Raster::spaces`] is charged for besides what it holds.
const SPACE_BYTES: u64 = 64;

/// What a CalRGB or Lab space takes.
const CIE_BYTES: u64 = 160;

/// Row by row.
type Matrix3 = [[f64; 3]; 3];

/// From XYZ to the responses of the eye, and back (Bradford).
const BRADFORD: Matrix3 = [
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
];
const BRADFORD_INVERSE: Matrix3 = [
    [0.9869929, -0.1470543, 0.1599627],
    [0.4323053, 0.5183603, 0.0492912],
    [-0.0085287, 0.0400428, 0.9684867],
];

/// The white of sRGB, and from XYZ to its linear components (IEC 61966-2-1).
const D65: [f64; 3] = [0.95047, 1.0, 1.08883];
const XYZ_TO_RGB: Matrix3 = [
    [3.2404542, -1.5371385, -0.4985314],
    [-0.9692660, 1.8760108, 0.0415560],
    [0.0556434, -0.2040259, 1.0572252],
];

/// A colour space that is drawn. A copy is cheap.
#[derive(Clone)]
pub(super) enum Space {
    Gray,
    Rgb,
    Cmyk,
    /// An ICC profile of four components: DeviceCMYK, but it starts without ink.
    CmykProfile,
    /// With its gamma. The white point has no part in it: a gray is as far from every white.
    CalGray(f64),
    CalRgb(Rc<CalRgb>),
    Lab(Rc<Lab>),
    Indexed(Rc<Palette>),
    /// Separation or DeviceN.
    Tint(Rc<Tint>),
    /// With the space of the colours of its uncoloured patterns.
    Pattern(Option<Rc<Space>>),
}

pub(super) struct CalRgb {
    gamma: [f64; 3],
    /// To linear sRGB.
    matrix: Matrix3,
    _held: Held,
}

pub(super) struct Lab {
    /// Of a* and b*.
    range: [f64; 4],
    /// From XYZ as parts of the white point to linear sRGB.
    matrix: Matrix3,
    _held: Held,
}

pub(super) struct Palette {
    /// At least one.
    colors: Vec<[u8; 3]>,
    base: Space,
    _held: Held,
}

pub(super) struct Tint {
    alternate: Space,
    /// From the tints to the components of `alternate`.
    transform: Function,
    _held: Held,
}

pub(super) fn device_space(name: &[u8]) -> Option<Space> {
    match name {
        b"DeviceGray" => Some(Space::Gray),
        b"DeviceRGB" => Some(Space::Rgb),
        b"DeviceCMYK" => Some(Space::Cmyk),
        _ => None,
    }
}

impl Space {
    pub(super) fn components(&self) -> usize {
        match self {
            Space::Gray | Space::CalGray(_) | Space::Indexed(_) => 1,
            Space::Rgb | Space::CalRgb(_) | Space::Lab(_) => 3,
            Space::Cmyk | Space::CmykProfile => 4,
            Space::Tint(t) => t.transform.inputs(),
            Space::Pattern(_) => 0,
        }
    }

    /// What the least and the greatest sample stand for as component `c`, unless /Decode says
    /// otherwise. An index stands for itself.
    pub(super) fn bounds(&self, c: usize) -> (f64, f64) {
        match (self, c) {
            (Space::Lab(_), 0) => (0.0, 100.0),
            (Space::Lab(s), 1) => (s.range[0], s.range[1]),
            (Space::Lab(s), _) => (s.range[2], s.range[3]),
            _ => (0.0, 1.0),
        }
    }

    /// Whether it names colorants. Overprint keeps what the others painted, whatever is painted.
    pub(super) fn is_spot(&self) -> bool {
        match self {
            Space::Tint(_) => true,
            Space::Indexed(p) => p.base.is_spot(),
            _ => false,
        }
    }

    /// Whether overprint keeps something below a paint in it, which an RGB canvas has lost.
    pub(super) fn overprints(&self) -> bool {
        match self {
            Space::Cmyk | Space::CmykProfile | Space::Tint(_) => true,
            Space::Indexed(p) => p.base.overprints(),
            _ => false,
        }
    }

    /// The colour of the components `v`, one for each.
    pub(super) fn color(&self, v: &[f64], meter: &mut Meter<'_>) -> Flow<[u8; 3]> {
        let [r, g, b, _] = match self {
            Space::Gray => gray_color(v),
            Space::Rgb => rgb_color(v),
            Space::Cmyk | Space::CmykProfile => cmyk_color(v),
            Space::CalGray(gamma) => return Ok([encode(v[0].clamp(0.0, 1.0).powf(*gamma)); 3]),
            Space::CalRgb(s) => {
                let linear = |c: usize| v[c].clamp(0.0, 1.0).powf(s.gamma[c]);
                let linear = std::array::from_fn(linear);
                return Ok(apply(&s.matrix, linear).map(encode));
            }
            Space::Lab(s) => return Ok(s.color(v)),
            Space::Indexed(p) => {
                // To the nearest index there is.
                let i = v[0].round().max(0.0) as usize;
                return Ok(p.colors[i.min(p.colors.len() - 1)]);
            }
            Space::Tint(t) => {
                let mut out = [0.0; MAX_VALUES];
                let out = &mut out[..t.transform.outputs()];
                t.transform.eval(v, out, meter)?;
                return t.alternate.color(out, meter);
            }
            Space::Pattern(_) => return refuse("pattern"),
        };
        Ok([r, g, b])
    }
}

impl Lab {
    /// ISO 32000-1 8.6.5.4.
    fn color(&self, v: &[f64]) -> [u8; 3] {
        let [a0, a1, b0, b1] = self.range;
        let l = (v[0].clamp(0.0, 100.0) + 16.0) / 116.0;
        let (a, b) = (v[1].max(a0).min(a1), v[2].max(b0).min(b1));
        let part = |x: f64| {
            if x >= 6.0 / 29.0 {
                x * x * x
            } else {
                108.0 / 841.0 * (x - 4.0 / 29.0)
            }
        };
        let xyz = [l + a / 500.0, l, l - b / 200.0].map(part);
        apply(&self.matrix, xyz).map(encode)
    }
}

/// A linear component of sRGB as it is stored.
fn encode(v: f64) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let v = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (v * 255.0).round() as u8
}

fn apply(m: &Matrix3, v: [f64; 3]) -> [f64; 3] {
    m.map(|[x, y, z]| x * v[0] + y * v[1] + z * v[2])
}

fn times(a: &Matrix3, b: &Matrix3) -> Matrix3 {
    let [p, q, r] = b;
    a.map(|[x, y, z]| {
        let sum = |c: usize| x * p[c] + y * q[c] + z * r[c];
        std::array::from_fn(sum)
    })
}

/// From XYZ under the white point `white` to linear sRGB, after `first`. Not finite when `white`
/// is no light that can be seen.
fn to_rgb(white: [f64; 3], first: &Matrix3) -> Matrix3 {
    let (from, to) = (apply(&BRADFORD, white), apply(&BRADFORD, D65));
    let mut adapt = BRADFORD;
    for (i, row) in adapt.iter_mut().enumerate() {
        *row = row.map(|v| v * to[i] / from[i]);
    }
    let adapt = times(&BRADFORD_INVERSE, &adapt);
    let mut m = times(&XYZ_TO_RGB, &times(&adapt, first));
    // The constants are rounded, and so are those of a file. White is to come out white, and a
    // gray without a tinge.
    for row in &mut m {
        let sum: f64 = row.iter().sum();
        if (sum - 1.0).abs() < 0.01 {
            *row = row.map(|v| v / sum);
        }
    }
    m
}

/// A current colour.
#[derive(Clone)]
pub(super) struct Ink {
    pub(super) space: Space,
    pub(super) rgba: [u8; 4],
    /// The pattern, in a Pattern space.
    pub(super) pattern: Option<Rc<Pattern>>,
}

impl Ink {
    /// The colour that a page starts with.
    pub(super) fn black() -> Ink {
        Ink {
            space: Space::Gray,
            rgba: [0, 0, 0, 255],
            pattern: None,
        }
    }

    /// The initial colour of `space` (ISO 32000-1 8.6.8).
    pub(super) fn initial(space: Space, meter: &mut Meter<'_>) -> Flow<Ink> {
        let mut v = [0.0; MAX_VALUES];
        if let Space::Pattern(_) = space {
            return Ok(Ink {
                space,
                ..Ink::black()
            });
        }
        match space {
            Space::Cmyk => v[3] = 1.0,
            Space::Tint(_) => v.fill(1.0),
            _ => {}
        }
        Ink::new(space, &v, meter)
    }

    /// The colour the operands of a colour operator name in `space`.
    pub(super) fn of(space: Space, ops: &[Token<'_>], meter: &mut Meter<'_>) -> Flow<Ink> {
        if ops.len() != space.components() || !ops.iter().all(is_number) {
            return refuse("operand");
        }
        let mut v = [0.0; MAX_VALUES];
        for (v, t) in v.iter_mut().zip(ops) {
            *v = t.num;
        }
        Ink::new(space, &v, meter)
    }

    fn new(space: Space, v: &[f64; MAX_VALUES], meter: &mut Meter<'_>) -> Flow<Ink> {
        let [r, g, b] = space.color(&v[..space.components()], meter)?;
        Ok(Ink {
            space,
            rgba: [r, g, b, 255],
            pattern: None,
        })
    }

    /// The colour at `alpha`.
    pub(super) fn under(&self, alpha: u8) -> [u8; 4] {
        let [r, g, b, _] = self.rgba;
        [r, g, b, alpha]
    }

    /// The pattern, `None` in every other space. What a Pattern space starts with paints nothing
    /// (ISO 32000-1 8.6.8), which not every viewer knows.
    pub(super) fn pattern(&self) -> Flow<Option<&Rc<Pattern>>> {
        match (&self.space, &self.pattern) {
            (Space::Pattern(_), None) => refuse("pattern"),
            (_, pattern) => Ok(pattern.as_ref()),
        }
    }

    /// Whether a paint in `other` looks the same.
    pub(super) fn same(&self, other: &Ink) -> bool {
        let pattern = |ink: &Ink| ink.pattern.as_ref().map(Rc::as_ptr);
        self.rgba == other.rgba && pattern(self) == pattern(other)
    }

    /// Whether overprint keeps something below a paint in it, as [`Space::overprints`].
    pub(super) fn overprints(&self) -> bool {
        match &self.pattern {
            Some(pattern) => pattern.overprints(),
            None => self.space.overprints(),
        }
    }
}

/// Where a colour space is: not every one can be in every other (ISO 32000-1 8.6.6).
#[derive(Clone, Copy, PartialEq)]
enum Within {
    Nothing,
    Indexed,
    /// The alternate space of a Separation or DeviceN space.
    Tint,
    /// The space of the colours of uncoloured patterns.
    Pattern,
}

impl Raster<'_> {
    /// Refuses a scope that gives another meaning to a device colour space (ISO 32000-1 8.6.5.6).
    /// A profile with as many components gives none: it is taken for the device space.
    pub(super) fn default_spaces(&mut self, scope: i64) -> Flow<()> {
        for key in [&b"DefaultGray"[..], b"DefaultRGB", b"DefaultCMYK"] {
            let Some(raw) = self.lookup(scope, b"ColorSpace", key)? else {
                continue;
            };
            let same = match self.space(&raw)? {
                Space::Gray => key == b"DefaultGray",
                Space::Rgb => key == b"DefaultRGB",
                Space::Cmyk | Space::CmykProfile => key == b"DefaultCMYK",
                _ => false,
            };
            if !same {
                return refuse("default-color-space");
            }
        }
        Ok(())
    }

    /// The colour space the operand of `cs` or `CS` names.
    pub(super) fn named_space(&mut self, name: &[u8], scope: i64) -> Flow<Space> {
        if let Some(s) = device_space(name) {
            return Ok(s);
        }
        if name == b"Pattern" {
            return Ok(Space::Pattern(None));
        }
        let raw = self.resource(scope, b"ColorSpace", name)?;
        self.any_space(&raw)
    }

    /// The colour space that `raw` is or refers to. Pattern, which only a current colour can have,
    /// is refused.
    pub(super) fn space(&mut self, raw: &Object) -> Flow<Space> {
        match self.any_space(raw)? {
            Space::Pattern(_) => refuse("pattern"),
            space => Ok(space),
        }
    }

    /// The colour space that `raw` is or refers to.
    fn any_space(&mut self, raw: &Object) -> Flow<Space> {
        let id = self.d.identify(raw);
        if let Some(space) = self.spaces.get(&id) {
            return Ok(space.clone());
        }
        let space = self.read_space(raw, Within::Nothing)?;
        // One that is written into the resources has no number, and is read again at each use.
        if id >= 0 {
            self.spaces_held.grow_by(SPACE_BYTES)?;
            self.spaces.insert(id, space.clone());
        }
        Ok(space)
    }

    /// No space is in one of its own kind, so this goes four deep.
    fn read_space(&mut self, raw: &Object, within: Within) -> Flow<Space> {
        let (o, _held) = self.resolve(raw)?;
        // A device space is a name, alone or as the only element of an array.
        let (family, rest): (&[u8], &[Object]) = match &o {
            Object::Name(n) => (n, &[]),
            Object::Array(a) => match a.as_slice() {
                [Object::Name(n), rest @ ..] => (n, rest),
                _ => return refuse("color-space"),
            },
            _ => return refuse("color-space"),
        };
        match (family, rest) {
            (b"Pattern", []) if within == Within::Nothing => Ok(Space::Pattern(None)),
            (b"Pattern", [base]) if within == Within::Nothing => {
                let base = self.read_space(base, Within::Pattern)?;
                Ok(Space::Pattern(Some(Rc::new(base))))
            }
            (b"Pattern", _) => refuse("pattern"),
            (b"ICCBased", [profile]) => self.profile_space(profile),
            (b"CalGray" | b"CalRGB" | b"Lab", [dict]) => self.cie_space(family, dict, None),
            (b"Indexed", [base, last, table])
                if matches!(within, Within::Nothing | Within::Pattern) =>
            {
                self.palette(base, last, table)
            }
            (b"Separation", [name, alternate, transform]) if within != Within::Tint => {
                self.tint(std::slice::from_ref(name), alternate, transform)
            }
            // The attributes tell how to do without the alternate space, which needs none of them.
            (b"DeviceN", [names, alternate, transform] | [names, alternate, transform, _])
                if within != Within::Tint =>
            {
                let (Object::Array(names), _held) = self.resolve(names)? else {
                    return refuse("color-space");
                };
                self.tint(&names, alternate, transform)
            }
            (name, []) => device_space(name).map_or_else(|| refuse("color-space"), Ok),
            _ => refuse("color-space"),
        }
    }

    /// An ICC profile: the device space with as many components. `/Alternate` is only asked
    /// whether it is Lab, which has three components too.
    fn profile_space(&mut self, profile: &Object) -> Flow<Space> {
        let (Object::Stream(sd), _held) = self.resolve(profile)? else {
            return refuse("color-space");
        };
        let space = match self.d.strict_int(&sd.dict, b"N")? {
            Some(1) => Space::Gray,
            Some(3) => Space::Rgb,
            Some(4) => Space::CmykProfile,
            _ => return refuse("color-space"),
        };
        let mut held = self.mem.hold();
        let range = self.list(&sd.dict, b"Range", &mut held)?;
        let range = range.as_deref();
        let alternate = self.entry(&sd.dict, b"Alternate")?;
        let lab = match &alternate {
            Some((Object::Array(a), _held)) => match a.as_slice() {
                [Object::Name(n), dict] if n == b"Lab" => Some(dict),
                [Object::Name(n), ..] if n == b"Lab" => return refuse("color-space"),
                _ => None,
            },
            _ => None,
        };
        match (lab, range) {
            (None, None) => Ok(space),
            (None, Some(r)) if r.len() == 2 * space.components() => {
                if r.as_chunks::<2>().0.iter().any(|r| *r != [0.0, 1.0]) {
                    return refuse("color-space");
                }
                Ok(space)
            }
            // The values are those of the profile, so its range counts. Without one they would be
            // from 0 to 1, which is no Lab.
            (Some(dict), Some(&[0.0, 100.0, a0, a1, b0, b1])) if space.components() == 3 => {
                self.cie_space(b"Lab", dict, Some([a0, a1, b0, b1]))
            }
            _ => refuse("color-space"),
        }
    }

    /// CalGray, CalRGB or Lab with the entries of the dictionary `dict`. `range` replaces that of
    /// Lab. `/BlackPoint` is not in the formulas.
    fn cie_space(&mut self, family: &[u8], dict: &Object, range: Option<[f64; 4]>) -> Flow<Space> {
        const WHAT: &str = "color-space";
        let (Object::Dict(dict), _held) = self.resolve(dict)? else {
            return refuse(WHAT);
        };
        let white = self.entry_numbers::<3>(&dict, b"WhitePoint", WHAT)?;
        let Some(white) = white.filter(|w| w[0] > 0.0 && w[1] == 1.0 && w[2] > 0.0) else {
            return refuse(WHAT);
        };
        if family == b"CalGray" {
            let gamma = self.d.strict_number(&dict, b"Gamma")?.unwrap_or(1.0);
            if gamma <= 0.0 {
                return refuse(WHAT);
            }
            return Ok(Space::CalGray(gamma));
        }

        let held = self.mem.charge(CIE_BYTES)?;
        let (space, matrix) = if family == b"Lab" {
            let own = self.entry_numbers::<4>(&dict, b"Range", WHAT)?;
            let range = range.or(own).unwrap_or([-100.0, 100.0, -100.0, 100.0]);
            if range[0] > range[1] || range[2] > range[3] {
                return refuse(WHAT);
            }
            let [x, y, z] = white;
            let parts = [[x, 0.0, 0.0], [0.0, y, 0.0], [0.0, 0.0, z]];
            let matrix = to_rgb(white, &parts);
            let lab = Lab {
                range,
                matrix,
                _held: held,
            };
            (Space::Lab(Rc::new(lab)), matrix)
        } else {
            let gamma = self.entry_numbers::<3>(&dict, b"Gamma", WHAT)?;
            let gamma = gamma.unwrap_or([1.0; 3]);
            if gamma.iter().any(|g| *g <= 0.0) {
                return refuse(WHAT);
            }
            let columns = self.entry_numbers::<9>(&dict, b"Matrix", WHAT)?;
            let columns = columns.unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
            let to_xyz = std::array::from_fn(|r| [columns[r], columns[r + 3], columns[r + 6]]);
            let matrix = to_rgb(white, &to_xyz);
            let rgb = CalRgb {
                gamma,
                matrix,
                _held: held,
            };
            (Space::CalRgb(Rc::new(rgb)), matrix)
        };
        if !matrix.iter().flatten().all(|v| v.is_finite()) {
            return refuse(WHAT);
        }
        Ok(space)
    }

    /// An Indexed space.
    fn palette(&mut self, base: &Object, last: &Object, table: &Object) -> Flow<Space> {
        const WHAT: &str = "color-space";
        let base = self.read_space(base, Within::Indexed)?;
        let last = self.number(last)?;
        if !(0.0..=255.0).contains(&last) || last.fract() != 0.0 {
            return refuse(WHAT);
        }
        let (table, held) = self.resolve(table)?;
        let _copy = self.mem.charge(held.bytes())?;
        let table = match table {
            Object::String(s) => Bytes::new(unescape(&s), 0, None),
            Object::Hex(s) => Bytes::new(hex_decode(&s)?, 0, None),
            Object::Stream(mut sd) => match self.data(&mut sd, TRAILING_BYTES as i64, WHAT)? {
                (data, None) => data,
                _ => return refuse(WHAT),
            },
            _ => return refuse(WHAT),
        };
        let count = last as usize + 1;
        let colors_held = self.mem.charge((count * 3) as u64 + SPACE_BYTES)?;
        let mut colors = Vec::new();
        colors.try_reserve_exact(count)?;
        let n = base.components();
        for entry in table.chunks_exact(n).take(count) {
            let mut v = [0.0; MAX_VALUES];
            for (c, (v, byte)) in v.iter_mut().zip(entry).enumerate() {
                let (lo, hi) = base.bounds(c);
                *v = lo + f64::from(*byte) * (hi - lo) / 255.0;
            }
            colors.push(base.color(&v[..n], &mut self.meter)?);
        }
        if colors.len() != count {
            return refuse(WHAT);
        }
        Ok(Space::Indexed(Rc::new(Palette {
            colors,
            base,
            _held: colors_held,
        })))
    }

    /// A space of the colorants `names`.
    fn tint(&mut self, names: &[Object], alternate: &Object, transform: &Object) -> Flow<Space> {
        if names.len() > MAX_VALUES {
            return refuse("color-space");
        }
        let mut paints = false;
        for name in names {
            let (Object::Name(name), _held) = self.resolve(name)? else {
                return refuse("color-space");
            };
            paints |= name != b"None";
        }
        // Without another colorant than None a paint is not visible, but some readers show the
        // alternate colour, and so may the reader the page was made with.
        if !paints {
            return refuse("color-space");
        }
        let alternate = self.read_space(alternate, Within::Tint)?;
        let transform = self.function(transform)?;
        if transform.inputs() != names.len() || transform.outputs() != alternate.components() {
            return refuse("function");
        }
        let held = self.mem.charge(size_of::<Tint>() as u64)?;
        Ok(Space::Tint(Rc::new(Tint {
            alternate,
            transform,
            _held: held,
        })))
    }
}
