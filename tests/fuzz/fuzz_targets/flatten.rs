#![no_main]
#[path = "../common.rs"]
mod common;
use libfuzzer_sys::fuzz_target;
use std::sync::Arc;

fuzz_target!(|data: &[u8]| {
    let lim = common::limits();
    match byblos::opendoc::open_document(Arc::new(data.to_vec()), &lim, &common::NEVER) {
        Err(e) => common::report(&e),
        Ok(mut doc) => {
            let (r, _, peak) = common::measure(|| doc.flatten_page(1, 36.0, &common::NEVER));
            if let Err(e) = r {
                common::report(&e);
            }
            // The 64 MiB is slack for what the ledger does not count (docs/limits.md).
            assert!(
                peak <= lim.max_alloc + (64 << 20),
                "peak {peak} bytes over max_alloc"
            );
        }
    }
});
