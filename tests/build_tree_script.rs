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

/// `workspace_package`'s output is a `copied_dir`: a directory of plain
/// files, nested ones included, rather than an extracted archive. The tree
/// builder places it the same way.
#[test]
fn a_copied_directory_source_is_copied_like_an_archive() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let script = root.join("build_tree.cjs");
    std::fs::write(&script, BUILD_TREE_CJS).unwrap();

    let pkg = root.join("lib_pkg");
    std::fs::create_dir_all(pkg.join("src/util")).unwrap();
    std::fs::write(pkg.join("package.json"), "{\"name\": \"lib\"}\n").unwrap();
    std::fs::write(pkg.join("src/util/index.js"), "module.exports = 1;\n").unwrap();

    let dest = ".pnpm/lib@file+packages+lib/node_modules/lib";
    let manifest = root.join("manifest.json");
    std::fs::write(
        &manifest,
        json!({"copies": {dest: pkg.to_str().unwrap()}, "links": {"lib": dest}}).to_string(),
    )
    .unwrap();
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

    let placed = out.join(dest);
    let nested = placed.join("src/util/index.js");
    assert!(
        std::fs::symlink_metadata(&placed).unwrap().is_dir(),
        "{} must be a real directory",
        placed.display()
    );
    assert!(
        std::fs::symlink_metadata(&nested).unwrap().is_file(),
        "{} must be a regular file",
        nested.display()
    );
    assert_eq!(
        std::fs::read_to_string(&nested).unwrap(),
        "module.exports = 1;\n"
    );
    assert_eq!(
        std::fs::read_to_string(out.join("lib/package.json")).unwrap(),
        "{\"name\": \"lib\"}\n"
    );
}
