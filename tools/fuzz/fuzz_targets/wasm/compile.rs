#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::wasm::compile;

fuzz_target!(|data: &[u8]| {
    compile::check(data);
});
