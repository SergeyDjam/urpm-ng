//! Safe RPM metadata reader for rpm3, rpm4, rpm5, and rpm6.
//!
//! The crate reads the RPM lead, signature header, and main header using
//! declared sizes and tag numbers. It never guesses fields from raw bytes and
//! never maps files with `unsafe`.

pub mod rpm;

pub use rpm::{
    detect::{detect_format, detect_format_with_hint, Confidence, Detection, RpmFormat},
    model::RpmInfo,
    universal::{read_bytes, read_file, read_header_blob},
    RpmReader, RpmReaderRegistry,
};
