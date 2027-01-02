#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::named::reply;

fuzz_target!(|data: &[u8]| {
    reply::check(data);
});
