#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::data::numbers;

fuzz_target!(|data: &[u8]| {
    numbers::check(data);
});
