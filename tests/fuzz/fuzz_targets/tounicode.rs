#![no_main]
#[path = "../common.rs"]
mod common;
use byblos::text::cmap::CMap;
use libfuzzer_sys::fuzz_target;

// The /ToUnicode CMap parser, then lookups and code lengths taken from the input.
fuzz_target!(|data: &[u8]| {
    let map = match CMap::parse(data, &common::limits(), &common::NEVER) {
        Ok(m) => m,
        Err(e) => return common::report(&e),
    };
    let mut out = String::new();
    for w in data.windows(4).take(4096) {
        let code = w.iter().fold(0u32, |v, &b| (v << 8) | u32::from(b));
        for c in [code, code >> 16, code >> 24] {
            out.clear();
            let _ = map.lookup(c, &mut out);
        }
        let _ = map.code_len(w);
    }
});
