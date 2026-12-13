//! Print compressed size as a percent of the original for every enabled algorithm.
//!
//! `cargo run -p ufs-base --example compression_ratios -- file1 file2`

use std::env;
use std::fs;

use ufs_base::compress::{Algorithm, Level, compress_algorithm};

fn main() {
    let paths: Vec<String> = env::args().skip(1).collect();
    let inputs: Vec<(String, Vec<u8>)> = if paths.is_empty() {
        vec![(
            "sample".into(),
            b"abcabcabcabc the quick brown fox\n".repeat(200),
        )]
    } else {
        paths
            .iter()
            .map(|path| {
                (
                    path.clone(),
                    fs::read(path).unwrap_or_else(|err| panic!("{path}: {err}")),
                )
            })
            .collect()
    };
    println!(
        "{:<24} {:<10} {:>8} {:>8} {:>8}",
        "input", "algorithm", "fast", "balanced", "max"
    );
    for (name, bytes) in &inputs {
        if bytes.is_empty() {
            continue;
        }
        for algorithm in Algorithm::ALL {
            if !algorithm.is_enabled() {
                continue;
            }
            let mut cells = Vec::new();
            for level in [Level::Fast, Level::Balanced, Level::Max] {
                match compress_algorithm(bytes, algorithm, level) {
                    Ok(blob) => cells.push(format!(
                        "{:7.1}%",
                        100.0 * blob.len() as f64 / bytes.len() as f64
                    )),
                    Err(err) => cells.push(err.to_string()),
                }
            }
            println!(
                "{:<24} {:<10} {:>8} {:>8} {:>8}",
                name,
                algorithm.name(),
                cells[0],
                cells[1],
                cells[2]
            );
        }
    }
}
