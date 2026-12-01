//! Fuzz target `format_roundtrip`: the M5 Task 1a manifest skeleton; the next commit states its property.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = data;
});
