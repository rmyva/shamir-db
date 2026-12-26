#![no_main]

use libfuzzer_sys::fuzz_target;
use shamir_fuzz_checks::decode::subscription_data;

fuzz_target!(|data: &[u8]| {
    subscription_data::check(data);
});
