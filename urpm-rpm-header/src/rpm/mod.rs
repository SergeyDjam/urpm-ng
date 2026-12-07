//! Pluggable RPM readers.
//!
//! A new on-disk format only needs a module implementing [`RpmReader`] and one
//! `register` call in [`RpmReaderRegistry::default`].

pub mod detect;
pub mod header;
pub mod model;
pub mod rpm3;
pub mod rpm4;
pub mod rpm5;
pub mod rpm6;
pub mod universal;

pub use detect::{detect_format, detect_format_with_hint, Confidence, Detection, RpmFormat};
pub use model::RpmInfo;

use anyhow::{anyhow, Result};
use std::path::Path;

/// Reads metadata and the raw RPM header for one supported format.
pub trait RpmReader {
    fn format(&self) -> RpmFormat;
    fn read(&self, path: &Path) -> Result<RpmInfo>;
}

/// Registry of format readers, keyed by detected format.
pub struct RpmReaderRegistry {
    readers: Vec<Box<dyn RpmReader + Send + Sync>>,
}

impl RpmReaderRegistry {
    pub fn new() -> Self {
        Self {
            readers: Vec::new(),
        }
    }

    pub fn register<R>(&mut self, reader: R)
    where
        R: RpmReader + Send + Sync + 'static,
    {
        self.readers.push(Box::new(reader));
    }

    pub fn reader_for(&self, format: RpmFormat) -> Option<&(dyn RpmReader + Send + Sync)> {
        self.readers
            .iter()
            .map(|reader| reader.as_ref())
            .find(|reader| reader.format() == format)
    }

    /// Detects the format and dispatches to the matching reader.
    pub fn read(&self, path: &Path) -> Result<RpmInfo> {
        let detection = detect_format(path)?;
        let reader = self.reader_for(detection.format).ok_or_else(|| {
            anyhow!(
                "no reader registered for {} ({:?})",
                detection.format.as_str(),
                detection.confidence
            )
        })?;
        reader.read(path)
    }

    /// Dispatches with an explicit format hint for ambiguous packages.
    pub fn read_with_hint(&self, path: &Path, hint: RpmFormat) -> Result<RpmInfo> {
        let reader = self
            .reader_for(hint)
            .ok_or_else(|| anyhow!("no reader registered for {}", hint.as_str()))?;
        reader.read(path)
    }
}

impl Default for RpmReaderRegistry {
    fn default() -> Self {
        let mut registry = Self::new();
        registry.register(rpm3::Rpm3Reader);
        registry.register(rpm4::Rpm4Reader);
        registry.register(rpm5::Rpm5Reader);
        registry.register(rpm6::Rpm6Reader);
        registry
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_registry_covers_all_formats() {
        let registry = RpmReaderRegistry::default();
        for format in [
            RpmFormat::Rpm3,
            RpmFormat::Rpm4,
            RpmFormat::Rpm5,
            RpmFormat::Rpm6,
        ] {
            assert!(
                registry.reader_for(format).is_some(),
                "missing reader for {}",
                format.as_str()
            );
        }
    }

    #[test]
    fn reads_rpm5_fixture() {
        let registry = RpmReaderRegistry::default();
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/zstd-1.5.6-1-R11.x86_64.rpm");
        let info = registry.read(&path).expect("read fixture");
        assert_eq!(info.name, "zstd");
        assert_eq!(info.version, "1.5.6");
        assert_eq!(info.release, "1");
        assert!(!info.raw_header.is_empty());
    }
}
