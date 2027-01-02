#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::named::request;

fuzz_target!(|data: &[u8]| {
    request::check(data);
});
