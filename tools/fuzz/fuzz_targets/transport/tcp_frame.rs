#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::transport::tcp_frame;

fuzz_target!(|data: &[u8]| {
    tcp_frame::check(data);
});
