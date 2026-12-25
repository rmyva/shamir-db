#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::decode::grant;

fuzz_target!(|data: &[u8]| {
    grant::check(data);
});
