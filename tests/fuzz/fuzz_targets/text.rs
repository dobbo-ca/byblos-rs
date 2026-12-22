#![no_main]
#[path = "../common.rs"]
mod common;
use byblos::text::extract_text;
use libfuzzer_sys::fuzz_target;

// Text extraction: the gate, the walk with advances, the fonts, annotation appearances and word
// assembly.
fuzz_target!(|data: &[u8]| {
    match extract_text(data, &common::limits(), &common::NEVER) {
        Ok(pages) => {
            let bytes: usize = pages.iter().map(|p| p.text.len()).sum();
            assert!(bytes <= 32 << 20, "{bytes} bytes of text");
        }
        Err(e) => common::report(&e),
    }
});
