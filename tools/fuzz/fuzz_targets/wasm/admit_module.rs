#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::wasm::admit;

fuzz_target!(|data: &[u8]| {
    admit::check(data);
});
