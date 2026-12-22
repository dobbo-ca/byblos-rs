#![no_main]
#[path = "../common.rs"]
mod common;
use libfuzzer_sys::fuzz_target;
use std::sync::Arc;

/// The pages walked per input. What this target adds over `inspect` and `extract` is the state a
/// document keeps from page to page (the page index, the cumulative caps, the dropped page
/// records), which a few pages reach; libFuzzer's -timeout bounds the rest.
const PAGES: usize = 32;

fuzz_target!(|data: &[u8]| {
    let lim = common::limits();
    match byblos::opendoc::open_document(Arc::new(data.to_vec()), &lim, &common::NEVER) {
        Err(e) => common::report(&e),
        Ok(mut doc) => {
            if let Err(e) = doc.info(&common::NEVER) {
                common::report(&e);
            }
            for page in 1..=doc.page_count().min(PAGES) {
                if let Err(e) = doc.page_raster(page, &common::NEVER) {
                    common::report(&e);
                }
            }
        }
    }
});
