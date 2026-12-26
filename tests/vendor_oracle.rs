//! Differential test against the live npm registry.
//!
//! `#[ignore]`d: it downloads a few hundred tarballs. CI runs it in its own
//! job (`vendor-oracle`); locally, `cargo test --test vendor_oracle --
//! --ignored`.
//!
//! The expectation comes from `oracle/manifests.json`, computed by
//! `capture-manifests.mjs` from the registry's own manifests using a
//! JavaScript port of pnpm's rules. Where the tarball and the manifest
//! disagree, the tarball wins and the disagreement is the finding — the
//! oracle is a cross-check, not the truth.
//!
//! One disagreement is known, verified, and permanently excluded rather than
//! chased: `fsevents@2.3.3`'s registry manifest reports `scripts.install`
//! (and `gypfile: true`), but its published tarball — hash-verified against
//! `dist.integrity` — contains neither an `install` script nor a
//! `binding.gyp`; it ships a prebuilt `fsevents.node` instead. Real pnpm's
//! `pkgRequiresBuild` reads the manifest and file index back from the
//! extracted tarball (see `pnpm11/worker/src/start.ts`), never the registry
//! API, so it would agree with pudu's tarball-derived `false`, not with this
//! oracle. The registry's packument is simply stale for this one field on
//! this one version. See the header of `capture-manifests.mjs` for the full
//! trail.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use pudu::buck::bzl::EXTRACT_CJS;
use pudu::cache::Cache;
use pudu::tarball::{archive_files, file_list};

#[derive(serde::Deserialize)]
struct OracleEntry {
    key: String,
    url: String,
    /// `null` where the manifest cannot answer — a `directories.bin`
    /// package. None exist in this fixture; the field exists so one would be
    /// skipped rather than silently mis-asserted.
    bin: Option<BTreeMap<String, String>>,
    has_install_script: bool,
}

#[derive(serde::Deserialize)]
struct TableEntry {
    url: String,
    sha512: String,
    root: String,
    #[serde(default)]
    bin: BTreeMap<String, String>,
    #[serde(default)]
    has_install_script: bool,
}

#[derive(serde::Deserialize)]
struct Table {
    #[allow(dead_code)]
    version: u32,
    #[serde(flatten)]
    entries: BTreeMap<String, TableEntry>,
}

const CONFIG: &str = r#"
lockfile_path   = "pnpm-lock.yaml"
third_party_dir = "third-party/js"

[platforms.linux-x64-gnu]
os   = "linux"
cpu  = "x64"
libc = "glibc"

[platforms.darwin-arm64]
os  = "darwin"
cpu = "arm64"
"#;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lock/real")
}

/// `pudu vendor` over the real fixture, into a fresh cache: the project
/// directory, the cache it filled, and the package table it wrote.
fn vendor_the_real_fixture() -> (tempfile::TempDir, tempfile::TempDir, Table) {
    let fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture.join("pnpm-lock.yaml"),
        dir.path().join("pnpm-lock.yaml"),
    )
    .unwrap();
    std::fs::write(dir.path().join("pudu.toml"), CONFIG).unwrap();
    let cache = tempfile::tempdir().unwrap();

    let out = common::pudu(dir.path())
        .env("PUDU_CACHE_DIR", cache.path())
        .arg("vendor")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "vendor failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let text = std::fs::read_to_string(dir.path().join("third-party/js/packages.toml")).unwrap();
    let table: Table = toml::from_str(&text).unwrap();
    (dir, cache, table)
}

#[test]
#[ignore = "downloads several hundred tarballs from registry.npmjs.org"]
fn the_vendor_pass_agrees_with_the_registry_on_every_package() {
    let oracle: Vec<OracleEntry> = serde_json::from_str(
        &std::fs::read_to_string(fixture().join("oracle/manifests.json")).unwrap(),
    )
    .unwrap();
    let oracle: BTreeMap<String, OracleEntry> =
        oracle.into_iter().map(|e| (e.key.clone(), e)).collect();

    let (_dir, _cache, table) = vendor_the_real_fixture();

    assert!(
        !table.entries.is_empty(),
        "the vendor pass recorded nothing"
    );

    let mut mismatches: Vec<String> = Vec::new();
    for (key, got) in &table.entries {
        if got.root.is_empty() {
            mismatches.push(format!("{key}: recorded no archive root"));
        }
        let Some(want) = oracle.get(key) else {
            mismatches.push(format!("{key}: vendored but absent from the oracle"));
            continue;
        };
        if got.url != want.url {
            mismatches.push(format!("{key}: url {} != {}", got.url, want.url));
        }
        if let Some(want_bin) = &want.bin
            && &got.bin != want_bin
        {
            mismatches.push(format!("{key}: bin {:?} != {:?}", got.bin, want_bin));
        }
        if got.has_install_script != want.has_install_script && key != "fsevents@2.3.3" {
            // fsevents@2.3.3 is the one known, verified exception: the
            // registry manifest disagrees with its own published tarball.
            // See the module doc comment above.
            mismatches.push(format!(
                "{key}: has_install_script {} != {}",
                got.has_install_script, want.has_install_script
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} disagreement(s) with the registry:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );

    // The vendored set must be the *union* across platforms, not one
    // platform's view and not everything in the lockfile. Three named
    // packages pin all three directions:
    let vendored: BTreeSet<&String> = table.entries.keys().collect();
    assert!(
        vendored.contains(&"fsevents@2.3.3".to_string()),
        "fsevents is darwin-only; vendoring it proves the set is a union, not one platform's view"
    );
    assert!(
        vendored.contains(&"@esbuild/linux-x64@0.25.12".to_string()),
        "the linux platform's own optional dep must be in the union too"
    );
    assert!(
        !vendored.contains(&"@esbuild/win32-x64@0.25.12".to_string()),
        "a win32-only package survives no configured platform and must not be downloaded"
    );

    // Not `Some(true)`: fsevents@2.3.3's published tarball (hash-verified
    // against the lockfile's integrity) contains neither an `install` script
    // nor a `binding.gyp`, unlike its registry manifest — see the module doc
    // comment. pudu reads the tarball, which is the ground truth pnpm itself
    // would build from.
    assert_eq!(
        table
            .entries
            .get("fsevents@2.3.3")
            .map(|e| e.has_install_script),
        Some(false),
        "fsevents ships a prebuilt binary in its tarball; no install script or binding.gyp is actually present, despite the registry manifest claiming otherwise"
    );
    // `@types/*` tarballs are published by DefinitelyTyped's types-publisher
    // and nest under the package's display name, not `package/`. The table
    // must record what the archive actually says, since it is the only input
    // a later build-rule pass has.
    assert_eq!(
        table.entries.get("@types/estree@1.0.9").map(|e| &e.root),
        Some(&"estree".to_string()),
        "a non-`package` root must be recorded verbatim"
    );
    assert_eq!(
        table
            .entries
            .get("@babel/parser@7.29.8")
            .map(|e| e.bin.clone()),
        Some(BTreeMap::from([(
            "parser".to_string(),
            "bin/babel-parser.js".to_string()
        )])),
        "a string bin on a scoped package is named after the package minus its scope"
    );
}

/// Every regular file under `root`, relative and `/`-separated.
fn files_under(root: &Path) -> BTreeSet<String> {
    fn walk(root: &Path, dir: &Path, acc: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if std::fs::symlink_metadata(&path).unwrap().is_dir() {
                walk(root, &path, acc);
            } else {
                let rel = path.strip_prefix(root).unwrap();
                acc.insert(rel.to_string_lossy().into_owned());
            }
        }
    }
    let mut acc = BTreeSet::new();
    walk(root, root, &mut acc);
    acc
}

/// Spec §3.4. `extract.cjs` unpacks every package Buck builds; `pudu vendor`
/// reads the same archives through the `tar` crate. Two readers of one
/// format can disagree, and the real fixture's few hundred tarballs are the
/// widest sample of what publishers actually emit.
///
/// Three lists must agree: what the extractor writes, `file_list` (its rules
/// over the `tar` crate), and `archive_files` (the list vendor's bin and
/// install-script rules read). And every bin vendor recorded must be a file
/// the extractor wrote.
#[test]
#[ignore = "downloads several hundred tarballs from registry.npmjs.org"]
fn the_node_extractor_and_the_rust_reader_agree_on_every_tarball() {
    let (_dir, cache, table) = vendor_the_real_fixture();
    assert!(
        !table.entries.is_empty(),
        "the vendor pass recorded nothing"
    );
    let cache = Cache::with_root(cache.path().to_path_buf());

    let work = tempfile::tempdir().unwrap();
    let scripts = work.path().join("scripts");
    std::fs::create_dir(&scripts).unwrap();
    let script = scripts.join("extract.cjs");
    std::fs::write(&script, EXTRACT_CJS).unwrap();

    let mut disagreements: Vec<String> = Vec::new();
    let mut bins_checked = 0;
    for (i, (key, entry)) in table.entries.iter().enumerate() {
        let archive = cache.path_for(key, &entry.sha512).unwrap();
        let bytes = std::fs::read(&archive).unwrap();
        let want = match file_list(&bytes) {
            Ok(files) => files,
            Err(e) => {
                disagreements.push(format!("{key}: the Rust reader failed: {e}"));
                continue;
            }
        };
        // The list `vendor`'s bin and install-script rules actually read.
        match archive_files(&bytes) {
            Ok(seen) if seen != want => {
                let only_vendor: Vec<_> = seen.difference(&want).collect();
                let only_list: Vec<_> = want.difference(&seen).collect();
                disagreements.push(format!(
                    "{key}: only vendor's reader: {only_vendor:?}; only file_list: {only_list:?}"
                ));
            }
            Ok(_) => {}
            Err(e) => disagreements.push(format!("{key}: vendor's reader failed: {e}")),
        }

        let manifest = work.path().join(format!("{i}.json"));
        let bins: Vec<&String> = entry.bin.values().collect();
        std::fs::write(
            &manifest,
            serde_json::json!({ "archive": archive, "bins": bins }).to_string(),
        )
        .unwrap();
        let out = work.path().join(i.to_string());
        let run = std::process::Command::new("node")
            .arg(&script)
            .arg(&manifest)
            .arg(&out)
            .output()
            .expect("`node` must be on PATH (CI installs it with actions/setup-node)");
        if !run.status.success() {
            disagreements.push(format!(
                "{key}: extract.cjs failed: {}",
                String::from_utf8_lossy(&run.stderr).trim()
            ));
            continue;
        }

        let got = files_under(&out);
        // A recorded bin the extraction lacks is a `.bin` link or `[bin/x]`
        // projection that dangles, and builds clean.
        for (name, path) in &entry.bin {
            bins_checked += 1;
            if !got.contains(path) {
                disagreements.push(format!(
                    "{key}: bin `{name}` -> `{path}` is recorded but not extracted"
                ));
            }
        }
        if got != want {
            let only_node: Vec<_> = got.difference(&want).collect();
            let only_rust: Vec<_> = want.difference(&got).collect();
            disagreements.push(format!(
                "{key}: only extract.cjs: {only_node:?}; only the tar crate: {only_rust:?}"
            ));
        }
    }

    assert!(bins_checked > 0, "no recorded bin was checked");
    assert!(
        disagreements.is_empty(),
        "{} of {} tarball(s) read differently:\n{}",
        disagreements.len(),
        table.entries.len(),
        disagreements.join("\n")
    );
}
