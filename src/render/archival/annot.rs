//! Annotations: the normal appearance of each (ISO 32000-1 12.5.5), over the page and in the order
//! of `/Annots`.
//!
//! One without an appearance that a viewer would draw from the rest of its dictionary is refused,
//! and so is any that is not known to paint nothing.

use super::*;
use crate::pdfdoc::StrictAnnot;

/// Annotation flags (ISO 32000-1 table 165).
const HIDDEN: i64 = 1 << 1;
const PRINT: i64 = 1 << 2;
const NO_ROTATE: i64 = 1 << 4;
const NO_VIEW: i64 = 1 << 5;

/// No resource scope: what an appearance stream lacks is not looked for in the page.
const NO_SCOPE: i64 = -1;

impl Raster<'_> {
    /// Draws the annotation `a`. `base` is the state that the page starts with, `turned` tells
    /// whether the page is, and `anew` whether a viewer makes the appearances of form fields anew.
    pub(super) fn annotation(
        &mut self,
        a: &StrictAnnot,
        base: &State,
        turned: bool,
        anew: bool,
    ) -> Flow<()> {
        self.meter.search(&a.dict)?;
        // Not visible: a hidden annotation, and one that is neither viewed nor printed.
        if a.flags & HIDDEN != 0 || a.flags & (NO_VIEW | PRINT) == NO_VIEW {
            return Ok(());
        }
        // On paper only.
        if a.flags & NO_VIEW != 0 {
            return refuse("annotation-print-only");
        }
        let Some(subtype) = self.d.strict_name(&a.dict, b"Subtype")? else {
            return refuse("annotation");
        };
        // Not visible: the window for the text of another annotation (12.5.6.14).
        if subtype == b"Popup" {
            return Ok(());
        }
        let widget = subtype == b"Widget";
        let size = a.rect.map(|r| (r.urx - r.llx, r.ury - r.lly));
        // Not visible: a signature field that is not to be seen is a point (12.7.4.5), and an
        // appearance that is fitted to a point has no size.
        if size == Some((0.0, 0.0)) && (widget || a.appearance.is_some()) {
            return Ok(());
        }
        // Not visible: its layer is off.
        if !self.in_view(&a.dict)? {
            return Ok(());
        }
        if widget && anew {
            return refuse("need-appearances");
        }
        let Some(form) = &a.appearance else {
            return self.no_appearance(&a.dict, &subtype);
        };

        // It stays upright on a turned page.
        if turned && a.flags & NO_ROTATE != 0 {
            return refuse("annotation-no-rotate");
        }
        // The `/FixedPrint` of a watermark moves it from /Rect (12.5.6.22).
        let fixed = a.dict.find(b"FixedPrint").is_some_and(|o| !o.is_null());
        if subtype == b"Watermark" && fixed {
            return refuse("annotation-fixed-print");
        }
        self.meter.search(&form.dict)?;
        // Nor is this.
        if !self.in_view(&form.dict)? {
            return Ok(());
        }
        let normal: &[&[u8]] = &[b"Normal", b"Compatible"];
        self.only_names(&a.dict, b"BM", normal, "blend-mode")?;
        // Writers leave it out: only a form can be here.
        self.only_names(&form.dict, b"Subtype", &[b"Form"], "annotation")?;

        // The box of the appearance, turned by its matrix, is moved and scaled onto /Rect.
        let (matrix, [x0, y0, x1, y1]) = self.form_box(&form.dict)?;
        let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| matrix.apply(x, y));
        let (left, right) = ends(corners.map(|c| c.0));
        let (bottom, top) = ends(corners.map(|c| c.1));
        let (Some(rect), Some((width, height))) = (a.rect, size) else {
            return refuse("annotation");
        };
        // Without a width or a height there is no scale.
        if [width, height, right - left, top - bottom].contains(&0.0) {
            return refuse("annotation");
        }
        let (sx, sy) = (width / (right - left), height / (top - bottom));
        let (dx, dy) = (rect.llx - left * sx, rect.lly - bottom * sy);
        let fit = Matrix([sx, 0.0, 0.0, sy, dx, dy]);
        let mut gs = base.clone();
        gs.ctm = finite(fit.mul(&gs.ctm))?;
        self.form(form, a.appearance_id, &gs, NO_SCOPE, 0)
    }

    /// Refuses the annotation `dict`, which has no appearance stream, unless it paints nothing.
    fn no_appearance(&mut self, dict: &Dict, subtype: &[u8]) -> Flow<()> {
        if let Some((Object::Dict(ap), _held)) = self.entry(dict, b"AP")?
            && ap.find(b"N").is_some_and(|n| !n.is_null())
        {
            // There are appearances, but none for /AS. Not visible: the off state of a button,
            // which needs none (12.7.4.2.3).
            let state = self.d.strict_name(dict, b"AS")?;
            return match state.as_deref() {
                Some(b"Off") if subtype == b"Widget" => Ok(()),
                _ => refuse("annotation"),
            };
        }
        let seen = match subtype {
            b"Link" => self.link_border(dict)?,
            b"Widget" => self.field_shows(dict)?,
            // Notes, shapes, marked text, stamps and icons, and what is not known.
            _ => true,
        };
        if seen {
            return refuse("annotation-appearance");
        }
        // Not visible: a link without a border, and an empty field.
        Ok(())
    }

    /// Whether the border of a link can be seen. It is one point wide unless the link says
    /// otherwise (ISO 32000-1 12.5.4 and table 164).
    fn link_border(&mut self, link: &Dict) -> Flow<bool> {
        // A colour without components is transparent.
        if let Some((Object::Array(color), _held)) = self.entry(link, b"C")?
            && color.is_empty()
        {
            return Ok(false);
        }
        // /BS overrides /Border.
        if let Some((style, _held)) = self.entry(link, b"BS")? {
            let Object::Dict(style) = style else {
                return refuse("annotation");
            };
            return Ok(self.d.strict_number(&style, b"W")? != Some(0.0));
        }
        match self.entry(link, b"Border")? {
            None => Ok(true),
            Some((Object::Array(border), _held)) => match border.as_slice() {
                [_, _, width, ..] => Ok(self.number(width)? != 0.0),
                _ => refuse("annotation"),
            },
            Some(_) => refuse("annotation"),
        }
    }

    /// Whether a viewer would draw something for the field of `widget`: a value, the options of a
    /// list, or a border, background, caption or icon.
    fn field_shows(&mut self, widget: &Dict) -> Flow<bool> {
        if let Some((look, _held)) = self.entry(widget, b"MK")? {
            let Object::Dict(look) = look else {
                return refuse("annotation");
            };
            // How the widget is turned, and where a caption goes.
            let blank = |key: &Vec<u8>| matches!(key.as_slice(), b"R" | b"TP");
            if !look.0.keys().all(blank) {
                return Ok(true);
            }
        }
        let meter = &mut self.meter;
        let keys: &[&[u8]] = &[b"V", b"Opt"];
        Ok(self.d.strict_field_has(widget, keys, |d| meter.search(d))?)
    }
}

/// The least and the greatest of `v`.
fn ends(v: [f64; 4]) -> (f64, f64) {
    let least = v.into_iter().fold(f64::INFINITY, f64::min);
    (least, v.into_iter().fold(f64::NEG_INFINITY, f64::max))
}
