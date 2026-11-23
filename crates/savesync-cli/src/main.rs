//! `savesync` command line interface.

fn main() -> anyhow::Result<()> {
    println!("savesync {}", env!("CARGO_PKG_VERSION"));
    Ok(())
}
