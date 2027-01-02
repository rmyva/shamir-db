#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::transport::jack_request;

fuzz_target!(|data: &[u8]| {
    jack_request::check(data);
});
