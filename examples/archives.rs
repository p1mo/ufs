//! Walk a directory, open the archives in it, and keep the walk inside explicit limits.
//!
//! Run with: `cargo run --example archives`

use ufs::{Limits, Statics};

fn main() -> Result<(), ufs::Error> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/archives");

    // Defaults: archives are opened up to 8 levels deep, at most 100 000 files,
    // 64 MiB per member and 256 MiB in total.
    let files = Statics::new(dir)
        .archives(true)
        .archive_entry(false)
        .files()?;
    println!("default limits: {} files", files.len());
    for entry in &files {
        println!("  {:<40} {:>6} bytes", entry.path().display(), entry.size());
    }

    // Tighter limits turn a hostile or oversized archive into an error, not a crash.
    // The archive limits apply to each archive; `hello.txt` inside them is 9 bytes.
    let mut strict = Limits::default();
    strict.max_member = 8;
    match Statics::new(dir).archives(true).limits(strict).files() {
        Ok(files) => println!("strict limits: {} files", files.len()),
        Err(err) => println!("strict limits refused the walk: {err}"),
    }

    // The walk itself has separate limits for the number of files and the depth.
    match Statics::new(dir).max_files(3).files() {
        Ok(files) => println!("max_files(3): {} files", files.len()),
        Err(err) => println!("max_files(3) refused the walk: {err}"),
    }

    // The same limits work on bytes that are already in memory.
    let zip = include_bytes!("archives/pack.zip");
    match ufs::expand_with(zip, "pack.zip", false, &Limits::default()) {
        Ok(nodes) => println!("pack.zip holds {} member(s)", nodes.len()),
        Err(err) => println!("pack.zip: {err}"),
    }
    Ok(())
}
