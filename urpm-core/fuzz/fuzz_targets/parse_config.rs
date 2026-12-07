#![no_main]
use libfuzzer_sys::fuzz_target;
use urpm_core::config::UrpmiConfig;

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = UrpmiConfig::parse(s);
    }
});