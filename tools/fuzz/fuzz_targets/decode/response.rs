#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::decode::response;

fuzz_target!(|data: &[u8]| {
    response::check(data);
});
