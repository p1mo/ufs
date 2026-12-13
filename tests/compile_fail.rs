//! Compile-fail checks for `bind_dir!`. The assertion is a substring of rustc's
//! output, not a full stderr snapshot, so it stays stable across compilers.

use std::fs;
use std::process::Command;

fn probe(name: &str, source: &str) -> String {
    // Outside `CARGO_TARGET_DIR`. `bind_dir!` refuses a path inside it, and
    // this test's temp dir lives under that directory.
    let root = std::env::temp_dir().join(format!("ufs-probe-{}-{}", std::process::id(), name));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::write(root.join("assets/a.txt"), b"a").unwrap();
    let manifest = env!("CARGO_MANIFEST_DIR");
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\
             [dependencies]\nufs = {{ path = \"{manifest}\", default-features = false }}\n"
        ),
    )
    .unwrap();
    fs::write(root.join("src/main.rs"), source).unwrap();
    let output = Command::new(env!("CARGO"))
        .args(["check", "--offline", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(root.join("target"))
        .env("CARGO_TERM_COLOR", "never")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()
        .expect("cargo check");
    assert!(
        !output.status.success(),
        "expected a compile error in {name}"
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn archives_without_a_format_names_the_feature() {
    let stderr = probe(
        "ufs_ui_archives",
        "fn main() {\n    let _ = ufs::bind_dir!(\"assets\", archives = true);\n}\n",
    );
    assert!(
        stderr.contains("archive-zip"),
        "stderr did not name the feature:\n{stderr}"
    );
}

#[test]
fn unknown_option_is_named() {
    let stderr = probe(
        "ufs_ui_option",
        "fn main() {\n    let _ = ufs::bind_dir!(\"assets\", not_an_option = true);\n}\n",
    );
    assert!(
        stderr.contains("not_an_option"),
        "stderr did not name the option:\n{stderr}"
    );
}
