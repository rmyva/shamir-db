#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::decode::push;

fuzz_target!(|data: &[u8]| {
    push::check(data);
});
