#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::data::record;

fuzz_target!(|data: &[u8]| {
    record::check(data);
});
