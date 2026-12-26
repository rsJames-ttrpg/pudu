//! `build_tree.cjs`, the Node script the generated `node_modules_tree` rule
//! builds a tree with, run as the rule runs it: `node build_tree.cjs
//! <manifest> <outPath>`, the manifest holding `copies` and `links`.
//!
//! Node is required. A missing `node` binary fails these tests rather than
//! skipping them, as in `tests/extractor.rs`.

#![cfg(unix)]

use pudu::buck::bzl::BUILD_TREE_CJS;
use serde_json::json;

#[test]
fn an_empty_manifest_still_creates_the_output_directory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let script = root.join("build_tree.cjs");
    std::fs::write(&script, BUILD_TREE_CJS).unwrap();
    let manifest = root.join("manifest.json");
    std::fs::write(&manifest, json!({"copies": {}, "links": {}}).to_string()).unwrap();
    let out = root.join("out").join("node_modules");

    let output = std::process::Command::new("node")
        .arg(&script)
        .arg(&manifest)
        .arg(&out)
        .output()
        .expect("node must be installed to run the build_tree.cjs tests");

    assert!(
        output.status.success(),
        "build_tree.cjs failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(out.is_dir(), "{} should be a directory", out.display());
    assert_eq!(
        std::fs::read_dir(&out).unwrap().count(),
        0,
        "{} should be empty",
        out.display()
    );
}
