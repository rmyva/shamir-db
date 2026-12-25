#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::transport::http_head;

fuzz_target!(|data: &[u8]| {
    http_head::check(data);
});
