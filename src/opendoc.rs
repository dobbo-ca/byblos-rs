//! Port of byblos `opendoc.go`: a PDF parsed once, which [`Document::info`] and
//! [`Document::page_raster`] read from. [`inspect`](crate::inspect::inspect) and
//! [`extract_page_raster`](crate::extract::extract_page_raster) parse per call, so N pages cost
//! N+1 parses; a [`Document`] costs one.
//!
//! # Memory
//!
//! `max_alloc` is one ledger, created at [`open_document`] and shared by everything the
//! document does. It holds the parse until the document is dropped, and the page in progress
//! until it is done. The parse holds no image bytes: the read leaves them in the input and a
//! page reads the ones it draws (`pdfdoc::doc::open_lazy`), so what an open document
//! keeps does not grow with the file's image data. Per-page state (decoded forms, the page's
//! image records) is dropped when the page is done. Go has no such ledger: its pool is
//! process-wide and an open document reserves nothing (docs/go-differences.md).
//!
//! # Differences from Go
//!
//! * The input is an `Arc<Vec<u8>>`, not an `io.ReadSeeker`: the document keeps a clone of it
//!   to read images from, so the bytes live until the document is dropped whatever the caller
//!   does with its own `Arc`. They are not charged to the ledger, as no input is.
//! * `Close` is `Drop`, and the ledger charge goes with it.
//! * Each call takes the cancel flag where Go takes a `context`. As in Go, the open itself
//!   ignores it; it is checked before and after.
//! * The methods take `&mut self`: a document is not safe for concurrent use, and the borrow
//!   checker says so.

use crate::error::{Error, Result};
use crate::extract::{PageRaster, extract_page};
use crate::inspect::{DocumentInfo, inspect_doc};
use crate::limits::{Limits, check_cancel};
use crate::pdfdoc::doc::{NEVER, open_lazy};
use crate::pdfdoc::{Doc, is_wrong_password};
use crate::render::archival::{Flat, flatten};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

#[cfg(test)]
mod tests;

/// `Document` is a PDF parsed once. [`Document::info`] and [`Document::page_raster`] read from
/// that one parse. A returned raster is the caller's, so a page's memory is released once the
/// caller drops it.
#[derive(Debug)]
pub struct Document {
    d: Doc,
}

/// `OpenDocument` parses `data` under `lim`, checked before anything is allocated. The parse is
/// not interruptible; a `cancel` set before or during it is noticed after.
///
/// # Errors
/// [`Error::Password`] when the document needs a user password; [`Error::Limit`],
/// [`Error::Alloc`] and [`Error::OutOfMemory`] for a breached cap or budget;
/// [`Error::Cancelled`]; otherwise what [`crate::pdfdoc::open`] returns.
pub fn open_document(data: Arc<Vec<u8>>, lim: &Limits, cancel: &AtomicBool) -> Result<Document> {
    check_cancel(cancel)?;
    // Not `cancel`, as in the one-shot path.
    let d = match open_lazy(data, lim, &NEVER) {
        Ok(d) => d,
        Err(e) => {
            // A caller that cancels mid-open must see a cancellation, not a read failure.
            check_cancel(cancel)?;
            return Err(if is_wrong_password(&e) {
                Error::Password
            } else {
                e
            });
        }
    };
    check_cancel(cancel)?;
    Ok(Document { d })
}

impl Document {
    /// `PageCount` is the number of pages.
    pub fn page_count(&self) -> usize {
        self.d.page_count()
    }

    /// `PageRaster` is [`extract_page_raster`](crate::extract::extract_page_raster) for one page
    /// of the open document: the same extraction, the same caps, no parse. `page` counts from 1.
    /// The one-shot call can fail where this succeeds (its eager open charges every image
    /// stream's bytes to `max_alloc`), never the reverse.
    ///
    /// # Errors
    /// As `extract_page_raster`, less the open.
    pub fn page_raster(&mut self, page: usize, cancel: &AtomicBool) -> Result<PageRaster> {
        check_cancel(cancel)?;
        let r = extract_page(&mut self.d, page, cancel).0;
        self.d.end_page();
        r
    }

    /// Draws all of page `page` (from 1) at `dpi`, for an image that can replace the page: the
    /// crop box, upright, on white, without anti-aliasing. A pixel is marked when its square
    /// overlaps the shape, so thin rules are kept. It has no Go counterpart;
    /// [`render_page`](crate::render_page::render_page) is the thumbnail renderer, which skips
    /// what it cannot draw.
    ///
    /// # Errors
    /// [`Error::Unrenderable`] when the page has anything that is damaged or not supported
    /// (`render::archival` has the list), or goes over a cap on the page (`max_raster_side`,
    /// `max_raster_pixels`, `max_raster_work`, `max_path_points`, `max_form_depth`, ...): keep the
    /// page as it is. [`Error::Alloc`], [`Error::OutOfMemory`], [`Error::Cancelled`] and a cap on
    /// the document say nothing about the page. [`Error::Malformed`] for a page out of range and
    /// a `dpi` that is not positive and finite.
    pub fn flatten_page(&mut self, page: usize, dpi: f64, cancel: &AtomicBool) -> Result<Flat> {
        check_cancel(cancel)?;
        let r = flatten(&mut self.d, page, dpi, cancel);
        self.d.end_page();
        r
    }

    /// `Info` is [`inspect`](crate::inspect::inspect) over the document [`open_document`]
    /// parsed: the same loop, without a second parse.
    ///
    /// The cumulative caps (decode bytes, parsed bytes) and the first cap breach a lookup had
    /// to swallow span every call on the document, as in Go: once set, the breach is reported
    /// by every later call that reaches a page.
    ///
    /// # Errors
    /// As `inspect`, less the open.
    pub fn info(&mut self, cancel: &AtomicBool) -> Result<DocumentInfo> {
        check_cancel(cancel)?;
        inspect_doc(&mut self.d, cancel)
    }
}
