//! Reading and writing of urpmi metadata formats.
//!
//! * `synthesis` — textual package lists produced by `Pkg_build_info()`.
//! * `packdrakeng` — binary `hdlist.cz` archives (MDV::Packdrakeng 1.14).

pub mod filelist;
pub mod packdrakeng;
pub mod synthesis;

pub use filelist::{find_filelists, scan_filelist};
pub use packdrakeng::write_archive;
pub use synthesis::{
    parse_synthesis, read_synthesis, read_synthesis_bytes, read_synthesis_dir, write_synthesis,
    SynthesisPackage,
};
