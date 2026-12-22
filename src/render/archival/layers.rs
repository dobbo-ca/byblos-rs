//! Optional content (ISO 32000-1 8.11): which layers can be seen.
//!
//! They are as a viewer shows them on a screen when it opens the document: by the default
//! configuration, `/OCProperties /D`. How that is read, and the policies of a membership
//! dictionary, are ported from hayro-interpret (see NOTICE). Here what is not settled refuses, and
//! it reads visibility expressions too.
//!
//! A configuration can also have the state of a group follow from its `/Usage` (`/AS`). Not every
//! viewer does that, so a group for which it changes something is not settled.

use super::text::defer;
use super::*;
use pdf::object::Ref;
use std::collections::HashSet;

const WHAT: &str = "optional-content";

/// What a group in a list is charged for: its reference, its entry in the map of states, and the
/// growth of that.
const GROUP_BYTES: u64 = 128;

/// How deep the arrays of a visibility expression nest.
const EXPRESSION_DEPTH: usize = 16;

/// The states of the optional content groups.
pub(super) struct Layers {
    /// Whether each group is on, by object number; `None` when that is not settled.
    states: HashMap<i64, Option<bool>>,
    /// The same for a group that is not in `states`.
    other: Option<bool>,
    /// Without `/OCProperties` all of it is ignored, and everything is seen (8.11.4.2).
    ignored: bool,
    held: Held,
}

impl Layers {
    fn state(&self, group: i64) -> Option<bool> {
        self.states.get(&group).copied().unwrap_or(self.other)
    }
}

impl Raster<'_> {
    /// Whether the marked content that starts with the operands `ops` is in a layer that is off.
    pub(super) fn hides(&mut self, ops: &[Token<'_>], scope: i64) -> Flow<bool> {
        let [tag, properties @ ..] = ops else {
            return refuse("operand");
        };
        if name(std::slice::from_ref(tag))? != b"OC" {
            return Ok(false);
        }
        // A group is known by its number, so it cannot be written in the content.
        match properties {
            [p] if p.kind == Kind::Name => {
                let layer = self.resource(scope, b"Properties", &p.text)?;
                Ok(!self.shown(&layer)?)
            }
            _ => refuse(WHAT),
        }
    }

    /// Whether the layer that `dict`, of an XObject or an annotation, is in can be seen. It can be
    /// in none.
    pub(super) fn in_view(&mut self, dict: &Dict) -> Flow<bool> {
        match dict.find(b"OC") {
            None | Some(Object::Null) => Ok(true),
            Some(layer) => self.shown(layer),
        }
    }

    /// Whether what is in the group or the membership dictionary `raw` can be seen.
    fn shown(&mut self, raw: &Object) -> Flow<bool> {
        if self.layers()?.ignored {
            return Ok(true);
        }
        let (Object::Dict(dict), _held) = self.resolve(raw)? else {
            return refuse(WHAT);
        };
        match self.d.strict_name(&dict, b"Type")?.as_deref() {
            Some(b"OCMD") => self.members_show(&dict),
            _ => self.group_is_on(raw),
        }
    }

    /// The state of the group that `raw` refers to.
    fn group_is_on(&mut self, raw: &Object) -> Flow<bool> {
        let (&Object::Ref(group), (Object::Dict(dict), _held)) = (raw, self.resolve(raw)?) else {
            return refuse(WHAT);
        };
        let kind = self.d.strict_name(&dict, b"Type")?;
        // A group for another purpose than viewing has no part in what is seen, but not every
        // viewer knows.
        if kind.as_deref() != Some(&b"OCG"[..]) || !self.has_intent(&dict, &[b"View"])? {
            return refuse(WHAT);
        }
        match self.layers()?.state(group.num) {
            Some(on) => Ok(on),
            None => refuse(WHAT),
        }
    }

    /// Whether the membership dictionary `dict` lets its content be seen (ISO 32000-1 8.11.2.2).
    fn members_show(&mut self, dict: &Dict) -> Flow<bool> {
        // It counts instead of the others.
        if let Some(expression) = dict.find(b"VE").filter(|o| !o.is_null()) {
            return self.expression(expression, EXPRESSION_DEPTH);
        }
        // Whether one group is enough, and the state that it, or all, must have.
        let (one, on) = match self.d.strict_name(dict, b"P")?.as_deref() {
            None | Some(b"AnyOn") => (true, true),
            Some(b"AllOn") => (false, true),
            Some(b"AnyOff") => (true, false),
            Some(b"AllOff") => (false, false),
            Some(_) => return refuse(WHAT),
        };
        let Some(raw) = dict.find(b"OCGs").filter(|o| !o.is_null()) else {
            return Ok(true);
        };
        let (groups, _held) = self.resolve(raw)?;
        let groups = match &groups {
            Object::Array(groups) => groups.as_slice(),
            _ => std::slice::from_ref(raw),
        };
        let mut none = true;
        for group in groups.iter().filter(|o| !o.is_null()) {
            if (self.group_is_on(group)? == on) == one {
                return Ok(one);
            }
            none = false;
        }
        // Without a group it hides nothing.
        Ok(none || !one)
    }

    /// The value of the visibility expression `raw`: a group, or an array of an operator and
    /// expressions.
    fn expression(&mut self, raw: &Object, depth: usize) -> Flow<bool> {
        self.meter.charge(1)?;
        let (Object::Array(array), _held) = self.resolve(raw)? else {
            return self.group_is_on(raw);
        };
        let [Object::Name(operator), operands @ ..] = array.as_slice() else {
            return refuse(WHAT);
        };
        let Some(depth) = depth.checked_sub(1) else {
            return refuse(WHAT);
        };
        let any = match (operator.as_slice(), operands) {
            (b"Not", [one]) => return Ok(!self.expression(one, depth)?),
            (b"Or", [_, ..]) => true,
            (b"And", [_, ..]) => false,
            _ => return refuse(WHAT),
        };
        for operand in operands {
            if self.expression(operand, depth)? == any {
                return Ok(any);
            }
        }
        Ok(!any)
    }

    /// Whether `/Intent` of a group or a configuration, a name or an array of them, has one of
    /// `names`. Without one it is `/View`.
    fn has_intent(&mut self, dict: &Dict, names: &[&[u8]]) -> Flow<bool> {
        let Some((intent, _held)) = self.entry(dict, b"Intent")? else {
            return Ok(true);
        };
        let intents = match &intent {
            Object::Array(a) => a.as_slice(),
            one => std::slice::from_ref(one),
        };
        let known = |o: &Object| matches!(o, Object::Name(n) if names.contains(&n.as_slice()));
        Ok(intents.iter().any(known))
    }

    /// The states of the groups, read the first time.
    fn layers(&mut self) -> Flow<Rc<Layers>> {
        if let Some(layers) = &self.layers {
            return Ok(Rc::clone(layers));
        }
        let layers = Rc::new(self.read_layers()?);
        self.layers = Some(Rc::clone(&layers));
        Ok(layers)
    }

    fn read_layers(&mut self) -> Flow<Layers> {
        let mut layers = Layers {
            states: HashMap::new(),
            other: Some(true),
            ignored: false,
            held: self.mem.hold(),
        };
        let Some((raw, _raw_held)) = self.d.strict_catalog(b"OCProperties")? else {
            layers.ignored = true;
            return Ok(layers);
        };
        let (Object::Dict(properties), _properties_held) = self.resolve(&raw)? else {
            return refuse(WHAT);
        };
        let Some((Object::Dict(config), _config_held)) = self.entry(&properties, b"D")? else {
            return refuse(WHAT);
        };
        if !self.has_intent(&config, &[b"View", b"All"])? {
            return refuse(WHAT);
        }
        // Of a group that the document does not list and that is off, viewers do not agree.
        let listed = self.groups(&properties, b"OCGs", &mut layers.held)?;
        let listed: HashSet<i64> = listed.iter().map(|group| group.num).collect();
        match self.d.strict_name(&config, b"BaseState")?.as_deref() {
            None | Some(b"ON") => {}
            Some(b"OFF") => {
                layers.other = None;
                let off = listed.iter().map(|&group| (group, Some(false)));
                layers.states.extend(off);
            }
            Some(_) => return refuse(WHAT),
        }
        for group in self.groups(&config, b"ON", &mut layers.held)? {
            layers.states.insert(group.num, Some(true));
        }
        // A group in both is off.
        for group in self.groups(&config, b"OFF", &mut layers.held)? {
            let state = listed.contains(&group.num).then_some(false);
            layers.states.insert(group.num, state);
        }
        self.unsettle(&config, &mut layers)?;
        Ok(layers)
    }

    /// The groups in the array `dict[key]`, charged to `held`.
    fn groups(&mut self, dict: &Dict, key: &[u8], held: &mut Held) -> Flow<Vec<Ref>> {
        let mut groups = Vec::new();
        let Some((array, _held)) = self.entry(dict, key)? else {
            return Ok(groups);
        };
        let Object::Array(array) = array else {
            return refuse(WHAT);
        };
        held.grow_by(GROUP_BYTES.saturating_mul(array.len() as u64))?;
        groups.try_reserve_exact(array.len())?;
        for group in &array {
            match group {
                Object::Ref(r) => groups.push(*r),
                Object::Null => {}
                _ => return refuse(WHAT),
            }
        }
        Ok(groups)
    }

    /// Takes the state from each group to which `/AS` of `config` gives another one on a screen
    /// (ISO 32000-1 8.11.4.4).
    fn unsettle(&mut self, config: &Dict, layers: &mut Layers) -> Flow<()> {
        let Some((usages, _held)) = self.entry(config, b"AS")? else {
            return Ok(());
        };
        let Object::Array(usages) = usages else {
            return refuse(WHAT);
        };
        for usage in &usages {
            let (Object::Dict(usage), _usage_held) = self.resolve(usage)? else {
                return refuse(WHAT);
            };
            match self.d.strict_name(&usage, b"Event")?.as_deref() {
                Some(b"View") => {}
                // Not on a screen.
                Some(b"Print" | b"Export") => continue,
                _ => return refuse(WHAT),
            }
            let Some((categories, _categories_held)) = self.entry(&usage, b"Category")? else {
                continue;
            };
            let Object::Array(categories) = categories else {
                return refuse(WHAT);
            };
            for group in self.groups(&usage, b"OCGs", &mut layers.held)? {
                let state = layers.state(group.num);
                // A group that cannot be read counts only when something is in it.
                let same = defer(self.usage_agrees(group, &categories, state))?;
                // The cap on work is not one to put off.
                self.meter.charge(0)?;
                if same != Ok(true) {
                    layers.states.insert(group.num, None);
                }
            }
        }
        Ok(())
    }

    /// Whether `/Usage` of `group` leaves it in `state` for each of `categories`.
    fn usage_agrees(
        &mut self,
        group: Ref,
        categories: &[Object],
        state: Option<bool>,
    ) -> Flow<bool> {
        let (Object::Dict(group), _held) = self.resolve(&Object::Ref(group))? else {
            return refuse(WHAT);
        };
        let Some((usage, _usage_held)) = self.entry(&group, b"Usage")? else {
            return Ok(true);
        };
        let Object::Dict(usage) = usage else {
            return refuse(WHAT);
        };
        for category in categories {
            let Object::Name(category) = category else {
                return refuse(WHAT);
            };
            // A category is work also when the usage has no key to search.
            self.meter.charge(1)?;
            self.meter.search(&usage)?;
            let Some((entry, _entry_held)) = self.entry(&usage, category)? else {
                continue;
            };
            let Object::Dict(entry) = entry else {
                return refuse(WHAT);
            };
            // The others depend on the zoom, the language or the user.
            if category != b"View" {
                return Ok(false);
            }
            let wanted = match self.d.strict_name(&entry, b"ViewState")?.as_deref() {
                None => continue,
                Some(name) => name == b"ON",
            };
            if state != Some(wanted) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
