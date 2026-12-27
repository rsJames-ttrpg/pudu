//! `build_app.cjs`, the Node script the generated `node_binary` and
//! `node_test` rules build an app directory with, run directly against a
//! pnpm-shaped tree built here.
//!
//! The app's `node_modules` is a real directory of relative links to the
//! tree's top-level entries, so the app and the tree can move together.
//!
//! Node is required. A missing `node` binary fails these tests rather than
//! skipping them, as in `tests/extractor.rs`.

#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use pudu::buck::bzl::BUILD_APP_CJS;
use serde_json::json;

/// A pnpm-shaped tree: a plain package `dep` and a scoped `@sc/pkg`, both in
/// `.pnpm` with top-level links, plus a `.bin` directory.
fn fake_tree(root: &Path) {
    let w = |rel: &str, body: &str| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    };
    let l = |rel: &str, target: &str| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        symlink(target, p).unwrap();
    };
    w(
        ".pnpm/dep@1.0.0/node_modules/dep/package.json",
        r#"{"name":"dep"}"#,
    );
    w(
        ".pnpm/dep@1.0.0/node_modules/dep/index.js",
        "module.exports = 'dep';",
    );
    w(
        ".pnpm/@sc+pkg@1.0.0/node_modules/@sc/pkg/package.json",
        r#"{"name":"@sc/pkg"}"#,
    );
    w(
        ".pnpm/@sc+pkg@1.0.0/node_modules/@sc/pkg/index.js",
        "module.exports = 'scoped';",
    );
    l("dep", ".pnpm/dep@1.0.0/node_modules/dep");
    l("@sc/pkg", "../.pnpm/@sc+pkg@1.0.0/node_modules/@sc/pkg");
    l(".bin/dep", "../.pnpm/dep@1.0.0/node_modules/dep/index.js");
}

const MAIN: &str =
    "console.log(require.resolve('dep'));\nconsole.log(require.resolve('@sc/pkg'));\n";

/// One build of an app. The content lives in `root/box` (the tree at
/// `box/tree`, the app at `box/out/app`) so a test can move it whole.
struct Build {
    output: Output,
    root: PathBuf,
    _dir: tempfile::TempDir,
}

impl Build {
    fn boxed(&self) -> PathBuf {
        self.root.join("box")
    }

    fn app(&self) -> PathBuf {
        self.boxed().join("out/app")
    }

    fn tree(&self) -> PathBuf {
        self.boxed().join("tree")
    }

    fn assert_ok(&self) -> &Self {
        assert!(
            self.output.status.success(),
            "build_app.cjs failed:\n{}",
            String::from_utf8_lossy(&self.output.stderr)
        );
        self
    }
}

/// Runs `node build_app.cjs <manifest> <app>` with the tree and a `main.js`
/// source. `fill` populates the tree.
fn build_app_with(fill: impl FnOnce(&Path)) -> Build {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let boxed = root.join("box");
    let tree = boxed.join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    fill(&tree);
    std::fs::create_dir_all(boxed.join("out")).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.js"), MAIN).unwrap();
    // The manifest's tree path is relative to the app directory itself.
    let manifest = json!({
        "copies": { "main.js": root.join("src/main.js") },
        "node_modules": "../../tree",
    });
    std::fs::write(root.join("manifest.json"), manifest.to_string()).unwrap();
    std::fs::write(root.join("build_app.cjs"), BUILD_APP_CJS).unwrap();
    let output = Command::new("node")
        .arg(root.join("build_app.cjs"))
        .arg(root.join("manifest.json"))
        .arg(boxed.join("out/app"))
        .output()
        .expect("node must be installed");
    Build {
        output,
        root,
        _dir: dir,
    }
}

fn build_app() -> Build {
    build_app_with(fake_tree)
}

fn run_main(app: &Path) -> String {
    let out = Command::new("node")
        .arg(app.join("main.js"))
        .output()
        .expect("node must be installed");
    assert!(
        out.status.success(),
        "main.js failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn is_symlink(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .unwrap()
        .file_type()
        .is_symlink()
}

fn is_real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).unwrap().file_type().is_dir()
}

#[test]
fn node_modules_is_a_directory_of_relative_links() {
    let b = build_app();
    b.assert_ok();
    let nm = b.app().join("node_modules");
    assert!(is_real_dir(&nm), "node_modules must be a real directory");
    assert!(is_real_dir(&nm.join("@sc")), "@sc must be a real directory");
    for rel in ["dep", ".bin", ".pnpm", "@sc/pkg"] {
        let p = nm.join(rel);
        assert!(is_symlink(&p), "{rel} must be a symlink");
        let target = std::fs::read_link(&p).unwrap();
        assert!(target.is_relative(), "{rel} -> {target:?} must be relative");
    }
}

#[test]
fn packages_resolve_into_the_store() {
    let b = build_app();
    b.assert_ok();
    let out = run_main(&b.app());
    assert_eq!(out.lines().count(), 2, "{out}");
    for line in out.lines() {
        assert!(line.contains("/tree/.pnpm/"), "{line}");
    }
}

#[test]
fn a_new_top_level_entry_stays_out_of_the_tree() {
    let b = build_app();
    b.assert_ok();
    let cache = b.app().join("node_modules/.cache/x");
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    std::fs::write(cache, "x").unwrap();
    assert!(!b.tree().join(".cache").exists());
}

#[test]
fn the_app_moves_with_its_tree() {
    let b = build_app();
    b.assert_ok();
    let moved = b.root.join("moved");
    std::fs::rename(b.boxed(), &moved).unwrap();
    let out = run_main(&moved.join("out/app"));
    assert_eq!(out.lines().count(), 2, "{out}");
    for line in out.lines() {
        assert!(line.contains("/moved/tree/.pnpm/"), "{line}");
    }
}

#[test]
fn an_empty_tree_gives_an_empty_node_modules() {
    let b = build_app_with(|_| {});
    b.assert_ok();
    let nm = b.app().join("node_modules");
    assert!(is_real_dir(&nm));
    assert_eq!(std::fs::read_dir(&nm).unwrap().count(), 0);
}

#[test]
fn sources_are_copied_not_linked() {
    let b = build_app();
    b.assert_ok();
    let main = b.app().join("main.js");
    assert!(!is_symlink(&main));
    assert!(std::fs::metadata(&main).unwrap().is_file());
    assert_eq!(std::fs::read_to_string(&main).unwrap(), MAIN);
}
