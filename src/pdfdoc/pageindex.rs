//! Port of `internal/pdfdoc/pageindex.go`: page lookup that costs the depth of the tree, not
//! its page count.
//!
//! pdf-rs finds page `n` by walking the page tree from the root and skipping `/Kids` by their
//! `/Count`, which on the flat tree scanners write (one `/Pages` node, every page its kid) is a
//! scan of the whole `/Kids` array for every page: O(pages) a page. [`PageIndex`] walks the tree
//! once and maps page `n` to its leaf and ancestors, so a lookup reads the path to the page.
//!
//! # Differences from Go
//!
//! * Go's `PageTreeSteps` counter is a `cfg(test)` thread-local ([`PAGE_TREE_STEPS`]): cargo runs
//!   tests in parallel.
//! * The index is charged to the document's ledger (one [`Held`], grown as the walk goes). A
//!   ledger that refuses is a tree the index does not understand: [`Doc::page_dict`] answers
//!   from pdf-rs, which reports whatever it has to.
//! * The walk is bounded by the tree it reads: a node is entered at most once (`seen`), so it
//!   makes at most as many nodes as the document has objects, and a depth past
//!   [`MAX_INDEX_DEPTH`] is not indexed.
//! * `/Rotate` is taken from an `Integer` only; pdf-rs rounds a `Float` in relaxed mode, so a
//!   float is left to it.

use super::doc::{Doc, NEVER};
use pdf::Held;
use pdf::model::{InheritedPageAttrs, XRefTable};
use pdf::object::{Dict, Object, Rect, Ref};
use std::collections::BTreeSet;

#[cfg(test)]
thread_local! {
    /// `PageTreeSteps`: the page-tree nodes read to find pages, for tests that pin the cost per
    /// page.
    pub(crate) static PAGE_TREE_STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts one page-tree node read ([`PAGE_TREE_STEPS`]).
fn step() {
    #[cfg(test)]
    PAGE_TREE_STEPS.with(|s| s.set(s.get() + 1));
}

/// `maxIndexDepth` bounds the walk below; a deeper tree takes pdf-rs's own path.
const MAX_INDEX_DEPTH: usize = 32;

/// What one node of the index holds on the ledger: its entry in `nodes` and `leaves`, and its
/// entry in the walk's `seen` set.
const NODE_BYTES: u64 = 64;

/// What one kid of a `/Pages` node holds on the ledger while the walk reads it.
const KID_BYTES: u64 = size_of::<Ref>() as u64;

/// `pageIndex` maps page `n` to its leaf and ancestors.
#[derive(Debug)]
pub(crate) struct PageIndex {
    /// Each node's reference and its parent's index here (`None` for the root).
    nodes: Vec<(Ref, Option<usize>)>,
    /// The `nodes` index of page `n + 1`.
    leaves: Vec<usize>,
    _held: Held,
}

/// The state of [`Doc::build_page_index`]'s walk.
struct Builder<'a> {
    xt: &'a mut XRefTable,
    nodes: Vec<(Ref, Option<usize>)>,
    leaves: Vec<usize>,
    seen: BTreeSet<i64>,
    held: Held,
}

impl Builder<'_> {
    /// The leaves under `r` if the subtree is one the index understands, else `None`.
    fn walk(&mut self, r: Ref, parent: Option<usize>, depth: usize) -> Option<i64> {
        if depth > MAX_INDEX_DEPTH || !self.seen.insert(r.num) {
            return None;
        }
        step();
        self.held.grow_by(NODE_BYTES).ok()?;
        // Only what the checks below read, so the walk never copies a `/Kids` array of objects:
        // `/Type` and `/Count` in a small dictionary of their own, and the kids as references.
        let (small, kids) = {
            let d = self.xt.dereference_dict_ref(r).ok()??;
            let mut small = Dict::default();
            for key in [b"Type".as_slice(), b"Count".as_slice()] {
                if let Some(o) = d.find(key) {
                    small.set(key, o.clone());
                }
            }
            let kids = match d.find(b"Kids") {
                None => None,
                // Direct: `normalize_page_tree` made it so.
                Some(Object::Array(a)) => {
                    self.held
                        .grow_by(KID_BYTES.saturating_mul(a.len() as u64))
                        .ok()?;
                    let mut refs = Vec::new();
                    refs.try_reserve_exact(a.len()).ok()?;
                    for k in a {
                        let Object::Ref(kr) = k else { return None };
                        refs.push(*kr);
                    }
                    Some(refs)
                }
                Some(_) => return None,
            };
            (small, kids)
        };
        let (ty, _) = self.xt.dereference_name_entry(&small, b"Type").ok()?;
        let ty = ty?;
        let me = self.nodes.len();
        self.nodes.try_reserve(1).ok()?;
        self.nodes.push((r, parent));
        let Some(kids) = kids else {
            if ty != b"Page" || small.find(b"Count").is_some() {
                // pdf-rs reads a leaf's `/Count` too.
                return None;
            }
            self.leaves.try_reserve(1).ok()?;
            self.leaves.push(me);
            return Some(1);
        };
        if ty != b"Pages" {
            return None;
        }
        let mut sum: i64 = 0;
        for kr in kids {
            sum = sum.checked_add(self.walk(kr, Some(me), depth + 1)?)?;
        }
        match self.xt.dereference_integer_entry(&small, b"Count") {
            Ok((Some(c), _)) if c == sum => Some(sum),
            _ => None,
        }
    }
}

impl Doc {
    /// `buildPageIndex` walks the tree once. It returns `None` for any tree it does not fully
    /// understand (untyped or odd nodes, a leaf with a `/Count`, a `/Pages` node with no `/Count`
    /// or one that disagrees with the leaves, a cycle, too deep, or a different page count than
    /// open's), and when the ledger will not hold the index: lookups then use pdf-rs's own
    /// `page_dict`, so such files behave as before.
    pub(super) fn build_page_index(&mut self) -> Option<PageIndex> {
        let page_count = self.ctx.xref.page_count;
        let held = self.ctx.xref.mem().charge(0).ok()?;
        let root = self.ctx.xref.pages().ok()?;
        let mut b = Builder {
            xt: &mut self.ctx.xref,
            nodes: Vec::new(),
            leaves: Vec::new(),
            seen: BTreeSet::new(),
            held,
        };
        let n = b.walk(root, None, 0)?;
        if n != page_count {
            return None;
        }
        Some(PageIndex {
            nodes: b.nodes,
            leaves: b.leaves,
            _held: b.held,
        })
    }

    /// `pageDict` is `page_dict(n, consolidateRes=false)` without the scan from the root: the
    /// same dictionary and inherited attributes, read down the page's own path. Anything it
    /// cannot answer exactly (an error, an odd attribute) is answered by pdf-rs, which also
    /// produces the error.
    ///
    /// Unlike pdf-rs's, it does not return the reference of the page or
    /// [`InheritedPageAttrs::resources_owner`]: the read paths that call it do not use them
    /// (the write path in `text.rs` calls pdf-rs directly).
    ///
    /// # Errors
    /// As pdf-rs's `page_dict`.
    pub(crate) fn page_dict(&mut self, n: i64) -> Result<(Dict, InheritedPageAttrs), pdf::Error> {
        if !self.page_indexed {
            self.page_indexed = true;
            self.pidx = self.build_page_index();
        }
        if self.pidx.is_some()
            && let Some(found) = self.indexed_page_dict(n)
        {
            return Ok(found);
        }
        let (pd, _, inh) = self.ctx.xref.page_dict(n, &NEVER)?;
        Ok((pd, inh))
    }

    /// The nodes from page `n` (1-based) up the `/Kids` path to the root, after a
    /// [`Doc::page_dict`] call; `None` for a tree the index does not understand.
    pub(super) fn page_path(&self, n: usize) -> Option<Vec<Ref>> {
        let idx = self.pidx.as_ref()?;
        let mut at = Some(*idx.leaves.get(n.checked_sub(1)?)?);
        // At most the root and `MAX_INDEX_DEPTH` levels below.
        let mut path = Vec::new();
        while let Some(i) = at {
            let &(r, parent) = idx.nodes.get(i)?;
            path.push(r);
            at = parent;
        }
        Some(path)
    }

    fn indexed_page_dict(&mut self, n: i64) -> Option<(Dict, InheritedPageAttrs)> {
        let idx = self.pidx.as_ref()?;
        let leaf = *idx.leaves.get(usize::try_from(n.checked_sub(1)?).ok()?)?;
        // The page's ancestors, leaf first: at most the root and `MAX_INDEX_DEPTH` levels below.
        let mut path = [idx.nodes.get(leaf)?.0; MAX_INDEX_DEPTH + 1];
        let mut len = 0;
        let mut at = Some(leaf);
        while let Some(i) = at {
            let &(r, parent) = idx.nodes.get(i)?;
            *path.get_mut(len)? = r;
            len += 1;
            at = parent;
        }
        let xt = &mut self.ctx.xref;
        let mut inh = InheritedPageAttrs::default();
        // Root first, the page last, as pdf-rs applies them.
        for &r in path.get(..len)?.iter().rev() {
            step();
            let d = xt.dereference_dict_ref(r).ok()??;
            let mb = d.find(b"MediaBox").cloned();
            let cb = d.find(b"CropBox").cloned();
            let rot = d.find(b"Rotate").cloned();
            let res = d.find(b"Resources").cloned();
            if let Some(o) = mb {
                inh.media_box = Some(indexed_rect(xt, &o)?);
            }
            if let Some(o) = cb {
                inh.crop_box = Some(indexed_rect(xt, &o)?);
            }
            if let Some(o) = rot {
                // A float or a mistake: pdf-rs's rules.
                let Ok(Object::Integer(v)) = xt.dereference(&o) else {
                    return None;
                };
                inh.rotate = *v;
            }
            if let Some(o) = res {
                inh.resources = xt.dereference_dict(&o).ok()?.cloned();
            }
        }
        let last = *path.first()?;
        let dd = xt.dereference_dict_ref(last).ok()??.clone();
        Some((dd, inh))
    }
}

/// `indexedRect`: the rectangle of the first four numbers of the array `o` is or refers to, or
/// `None` for anything pdf-rs would not turn into one without an error.
fn indexed_rect(xt: &mut XRefTable, o: &Object) -> Option<Rect> {
    let a: Vec<Object> = xt
        .dereference_array(o)
        .ok()??
        .iter()
        .take(4)
        .cloned()
        .collect();
    if a.len() < 4 {
        return None;
    }
    let mut v = [0.0; 4];
    for (n, e) in v.iter_mut().zip(&a) {
        *n = xt.dereference_number(e).ok()?;
    }
    Some(Rect::new(v[0], v[1], v[2], v[3]))
}

#[cfg(test)]
mod tests {
    use super::super::annots::build_pdf;
    use super::*;
    use crate::Limits;
    use std::sync::atomic::AtomicBool;

    fn open(data: &[u8]) -> Doc {
        Doc::open_limits(data, &Limits::default(), &AtomicBool::new(false)).unwrap()
    }

    fn bodies(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    /// `flatPDF`: the tree scanners write, one `/Pages` node and `n` leaf pages.
    fn flat_pdf(n: usize) -> Vec<u8> {
        let kids: String = (0..n).map(|i| format!("{} 0 R ", i + 3)).collect();
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Kids [{kids}] /Count {n} /MediaBox [0 0 100 200] >>"),
        ];
        objs.extend((0..n).map(|_| "<< /Type /Page /Parent 2 0 R >>".to_string()));
        build_pdf(&objs)
    }

    fn steps() -> u64 {
        PAGE_TREE_STEPS.with(std::cell::Cell::get)
    }

    type Found = Result<(Dict, InheritedPageAttrs), pdf::Error>;

    /// What pdf-rs answers for page `n`, to compare an indexed answer to.
    fn pdf_rs(d: &mut Doc, n: i64) -> Found {
        let (pd, _, inh) = d.ctx.xref.page_dict(n, &NEVER)?;
        Ok((pd, inh))
    }

    /// `InheritedPageAttrs` has no `PartialEq`: the facts `Doc::page` reads off it.
    fn attrs(a: &InheritedPageAttrs) -> String {
        format!(
            "{:?} {:?} {} {:?}",
            a.media_box, a.crop_box, a.rotate, a.resources
        )
    }

    fn same(got: Found, want: Found) -> bool {
        match (got, want) {
            (Ok((gd, gi)), Ok((wd, wi))) => {
                format!("{gd:?}") == format!("{wd:?}") && attrs(&gi) == attrs(&wi)
            }
            (Err(_), Err(_)) => true,
            _ => false,
        }
    }

    #[test]
    fn page_lookup_cost_is_flat_per_page() {
        let mut per = [0.0; 2];
        for (i, n) in [24usize, 48].into_iter().enumerate() {
            let mut d = open(&flat_pdf(n));
            let before = steps();
            for p in 1..=n {
                d.page(p).unwrap();
            }
            per[i] = (steps() - before) as f64 / n as f64;
        }
        // One walk to index plus the path to each page: about 3 steps a page at any size. A
        // scan from the root grows with the page count instead.
        assert!(
            per[0] != 0.0 && per[0] <= 4.0 && per[1] <= 4.0,
            "page-tree steps per page = {:.1} at 24 pages, {:.1} at 48; want a small constant",
            per[0],
            per[1]
        );
    }

    /// The indexed lookup must return what pdf-rs's `page_dict` returns, inheritance included.
    #[test]
    fn indexed_page_dict_matches_pdf_rs() {
        let data = build_pdf(&bodies(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R 8 0 R] /Count 5 /MediaBox [0 0 100 200] /Rotate 90 >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 6 0 R 7 0 R] /Count 3 /Rotate 180 /Resources << /ProcSet [/PDF] >> >>",
            "<< /Type /Page /Parent 4 0 R >>",
            "<< /Type /Page /Parent 4 0 R /CropBox [10 10 50 50] /MediaBox [0 0 300 400] >>",
            "<< /Type /Page /Parent 4 0 R /Rotate 0 >>",
            "<< /Type /Page /Parent 2 0 R /Resources << >> >>",
        ]));
        let mut d = open(&data);
        assert!(d.build_page_index().is_some(), "tree was not indexed");
        for n in 1..=5 {
            let (got, want) = (d.page_dict(n), pdf_rs(&mut d, n));
            assert!(got.is_ok() && same(got, want), "page {n}");
        }
    }

    /// A `/Pages` node without `/Count` is a tree the index does not understand: pdf-rs enters
    /// it and its attributes leak into later pages, so lookups must stay on pdf-rs's path and
    /// return the same values.
    #[test]
    fn page_index_falls_back_without_count() {
        let data = build_pdf(&bodies(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 /MediaBox [0 0 100 200] >>",
            "<< /Type /Pages /Parent 2 0 R /Kids [4 0 R] /Rotate 90 /MediaBox [0 0 1 1] >>",
            "<< /Type /Page /Parent 3 0 R >>",
            "<< /Type /Page /Parent 2 0 R >>",
        ]));
        let mut d = open(&data);
        assert!(
            d.build_page_index().is_none(),
            "tree with a /Pages node lacking /Count was indexed"
        );
        let (got, want) = (d.page_dict(2), pdf_rs(&mut d, 2));
        assert!(got.is_ok() && same(got, want));
    }

    /// pdf-rs reads a leaf's `/Count` too (a malformed one errors, a non-positive one skips the
    /// leaf), so a leaf carrying `/Count` stays on pdf-rs's path.
    #[test]
    fn page_index_falls_back_with_leaf_count() {
        for leaf in ["/Count /X", "/Count -1 /MediaBox [0 0 100 200]"] {
            let data = build_pdf(&[
                "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
                "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 400] >>"
                    .to_string(),
                format!("<< /Type /Page /Parent 2 0 R {leaf} >>"),
                "<< /Type /Page /Parent 2 0 R /Rotate 90 >>".to_string(),
            ]);
            let mut d = open(&data);
            assert!(
                d.build_page_index().is_none(),
                "{leaf:?}: tree with a leaf /Count was indexed"
            );
            let got = d.page_dict(1);
            assert!(same(got, pdf_rs(&mut d, 1)), "{leaf:?}");
        }
    }

    /// A float `/Rotate` is pdf-rs's to round, and a node it does not index is its to answer.
    #[test]
    fn page_dict_leaves_a_float_rotate_to_pdf_rs() {
        let data = build_pdf(&bodies(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 200] /Rotate 89.6 >>",
            "<< /Type /Page /Parent 2 0 R >>",
        ]));
        let mut d = open(&data);
        assert!(d.build_page_index().is_some());
        assert!(d.indexed_page_dict(1).is_none());
        let (_, inh) = d.page_dict(1).unwrap();
        assert_eq!(inh.rotate, 90);
    }
}
