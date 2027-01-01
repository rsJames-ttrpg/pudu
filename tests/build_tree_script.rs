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

/// A dependency named like the package itself is linked inside the package's
/// own copy, at `<copy>/node_modules/<name>` (TD-S5.5-16). The copy's files
/// are hardlinks to the extraction output but its directories are real, so
/// the link lands in the tree and not in the source package directory.
#[test]
fn a_link_inside_a_copied_package_is_created() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let script = root.join("build_tree.cjs");
    std::fs::write(&script, BUILD_TREE_CJS).unwrap();

    let a2 = root.join("a2_pkg");
    std::fs::create_dir_all(&a2).unwrap();
    std::fs::write(
        a2.join("package.json"),
        "{\"name\": \"a\", \"version\": \"2.0.0\"}\n",
    )
    .unwrap();
    std::fs::write(
        a2.join("index.js"),
        "module.exports = require(\"a/package.json\").version;\n",
    )
    .unwrap();
    let a1 = root.join("a1_pkg");
    std::fs::create_dir_all(&a1).unwrap();
    std::fs::write(
        a1.join("package.json"),
        "{\"name\": \"a\", \"version\": \"1.0.0\"}\n",
    )
    .unwrap();

    let copy2 = ".pnpm/a@2.0.0/node_modules/a";
    let copy1 = ".pnpm/a@1.0.0/node_modules/a";
    let inner = ".pnpm/a@2.0.0/node_modules/a/node_modules/a";
    let manifest = root.join("manifest.json");
    std::fs::write(
        &manifest,
        json!({
            "copies": {copy2: a2.to_str().unwrap(), copy1: a1.to_str().unwrap()},
            "links": {inner: "../../../../a@1.0.0/node_modules/a"},
        })
        .to_string(),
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

    assert!(
        std::fs::symlink_metadata(out.join(copy2)).unwrap().is_dir(),
        "a@2.0.0's copy must be a real directory"
    );
    assert!(
        std::fs::symlink_metadata(out.join(inner))
            .unwrap()
            .file_type()
            .is_symlink(),
        "{inner} must be a symlink"
    );
    assert!(
        !a2.join("node_modules").exists(),
        "the inner link was written through into the source package directory"
    );
    assert_eq!(
        std::fs::read_dir(&a2).unwrap().count(),
        2,
        "the source package directory gained an entry"
    );

    // Resolve from inside a@2.0.0 the way Node does.
    let entry = out.join(copy2).join("index.js");
    let resolved = std::process::Command::new("node")
        .arg("-e")
        .arg("process.stdout.write(require(process.argv[1]))")
        .arg(&entry)
        .output()
        .expect("node must be installed to run the build_tree.cjs tests");
    assert!(
        resolved.status.success(),
        "require failed:\n{}",
        String::from_utf8_lossy(&resolved.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&resolved.stdout), "1.0.0");
}

/// A package's dependencies' bins are linked at `<copy>/node_modules/.bin/`.
/// A package can ship files there itself: a link replaces the file of its
/// name, as pnpm's does, and the rest stay. The copy's files are hardlinks,
/// so the package the tree was built from must come through unchanged.
#[test]
fn a_bin_link_replaces_a_shipped_file_and_leaves_the_source_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let script = root.join("build_tree.cjs");
    std::fs::write(&script, BUILD_TREE_CJS).unwrap();

    let pkg = root.join("a_pkg");
    let shipped = pkg.join("node_modules/.bin");
    std::fs::create_dir_all(&shipped).unwrap();
    std::fs::write(shipped.join("tool"), "shipped tool\n").unwrap();
    std::fs::write(shipped.join("other"), "shipped other\n").unwrap();
    let tool = root.join("tool_pkg");
    std::fs::create_dir_all(&tool).unwrap();
    std::fs::write(tool.join("cli.js"), "the dependency\n").unwrap();

    let copy = ".pnpm/@s+a@1.0.0/node_modules/@s/a";
    let manifest = root.join("manifest.json");
    std::fs::write(
        &manifest,
        json!({
            "copies": {
                copy: pkg.to_str().unwrap(),
                ".pnpm/tool@1.0.0/node_modules/tool": tool.to_str().unwrap(),
            },
            "links": {
                format!("{copy}/node_modules/.bin/tool"):
                    "../../../../../../tool@1.0.0/node_modules/tool/cli.js",
                format!("{copy}/node_modules/.bin/tool2"):
                    "../../../../../../tool@1.0.0/node_modules/tool/cli.js",
            },
        })
        .to_string(),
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

    let bin = out.join(copy).join("node_modules/.bin");
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).unwrap();
    assert_eq!(read(bin.join("tool")), "the dependency\n");
    assert_eq!(read(bin.join("tool2")), "the dependency\n");
    assert_eq!(read(bin.join("other")), "shipped other\n");

    assert_eq!(read(shipped.join("tool")), "shipped tool\n");
    assert_eq!(read(shipped.join("other")), "shipped other\n");
    assert_eq!(
        std::fs::read_dir(&shipped).unwrap().count(),
        2,
        "the source package directory gained an entry"
    );
}

/// Two links at one destination are a bug in the manifest. Only a file the
/// package ships gives way to a link; a symlink already there is an error.
#[test]
fn a_link_does_not_replace_another_link() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let script = root.join("build_tree.cjs");
    std::fs::write(&script, BUILD_TREE_CJS).unwrap();
    let manifest = root.join("manifest.json");
    std::fs::write(
        &manifest,
        json!({"copies": {}, "links": {".bin/tool": "../second"}}).to_string(),
    )
    .unwrap();
    let out = root.join("out").join("node_modules");
    std::fs::create_dir_all(out.join(".bin")).unwrap();
    std::fs::write(out.join("first"), "first\n").unwrap();
    std::os::unix::fs::symlink("../first", out.join(".bin/tool")).unwrap();

    let output = std::process::Command::new("node")
        .arg(&script)
        .arg(&manifest)
        .arg(&out)
        .output()
        .expect("node must be installed to run the build_tree.cjs tests");

    let err = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "the collision was not reported");
    assert!(err.contains("EEXIST"), "{err}");
    assert_eq!(
        std::fs::read_link(out.join(".bin/tool")).unwrap(),
        std::path::Path::new("../first")
    );
}
