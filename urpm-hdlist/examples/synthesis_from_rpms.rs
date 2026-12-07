//! Build a synthesis listing from RPM files.
//!
//! Usage: cargo run -p urpm-hdlist --example synthesis_from_rpms -- pkg.rpm...

use std::path::Path;

use urpm_hdlist::write_synthesis;
use urpm_rpm_header::read_file;

fn main() -> anyhow::Result<()> {
    let mut packages = Vec::new();
    for argument in std::env::args_os().skip(1) {
        packages.push(read_file(Path::new(&argument))?);
    }
    write_synthesis(&mut std::io::stdout(), &packages, None)?;
    Ok(())
}
