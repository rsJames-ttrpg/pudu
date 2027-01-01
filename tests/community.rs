//! The community fixup layer end to end: `vendor` snapshots a `file://`
//! registry into `<third_party_dir>/community-fixups/`, and every other
//! command reads only that snapshot. Temp copies of the `01-pure-js` fixture
//! (`debug` depends on `ms`) and of `07-local-fixup`; registries are built in
//! the temp directory. No test needs the network: the table's rows carry over.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn copy_dir(src: &Path, dst: &Path) {
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        // The same generated or untracked entries `tests/buckify.rs` skips:
        // a local checkout where buck2 has run holds a 22 MB `prelude`.
        let name = entry.file_name();
        if name == "prelude" || name == "buck-out" || name == "none" {
            continue;
        }
        let to = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&to).unwrap();
            copy_dir(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), &to).unwrap();
        }
    }
}

fn fixture_named(name: &str) -> tempfile::TempDir {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/buck")
        .join(name);
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());
    let js = tmp.path().join("third-party/js");
    for f in ["BUCK", "pudu.bzl"] {
        let _ = std::fs::remove_file(js.join(f));
    }
    let _ = std::fs::remove_dir_all(js.join("config"));
    tmp
}

fn fixture() -> tempfile::TempDir {
    fixture_named("01-pure-js")
}

/// `<tmp>/registry`, where `fixups/<rel>` files are written by `registry_file`.
fn registry_dir(tmp: &tempfile::TempDir) -> PathBuf {
    tmp.path().join("registry")
}

fn registry_file(tmp: &tempfile::TempDir, rel: &str, text: &str) {
    let p = registry_dir(tmp).join("fixups").join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn set_registry(tmp: &tempfile::TempDir, value: &str) {
    let path = tmp.path().join("pudu.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let text: String = text
        .lines()
        .take_while(|l| !l.starts_with("[fixups]"))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(path, format!("{text}\n[fixups]\nregistry = \"{value}\"\n")).unwrap();
}

fn use_registry(tmp: &tempfile::TempDir) {
    set_registry(tmp, &format!("file://{}", registry_dir(tmp).display()));
}

fn pudu(tmp: &tempfile::TempDir, args: &[&str]) -> std::process::Output {
    let cache = tmp.path().join(".pudu-test-cache");
    common::pudu(tmp.path())
        .env("PUDU_CACHE_DIR", cache)
        .args(args)
        .output()
        .unwrap()
}

fn vendor(tmp: &tempfile::TempDir) -> std::process::Output {
    pudu(tmp, &["vendor", "--no-network"])
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

fn stdout_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn js(tmp: &tempfile::TempDir) -> PathBuf {
    tmp.path().join("third-party/js")
}

fn generated(tmp: &tempfile::TempDir, file: &str) -> String {
    std::fs::read_to_string(js(tmp).join(file)).unwrap()
}

/// Relative path to contents, for every file under `dir`.
fn tree(dir: &Path) -> BTreeMap<String, String> {
    fn walk(dir: &Path, prefix: &str, out: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let rel = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), &format!("{rel}/"), out);
            } else {
                out.insert(rel, std::fs::read_to_string(entry.path()).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, "", &mut out);
    out
}

fn ok(out: &std::process::Output) {
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(out));
}

#[test]
fn vendor_snapshots_the_applicable_fixups() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    registry_file(&tmp, "ms/files/marker.js", "module.exports = 1;\n");
    registry_file(&tmp, "debug/fixups.toml", "omit_deps = [\"ms\"]\n");
    // Not in the lockfile: indexed, not copied.
    registry_file(&tmp, "unrelated/fixups.toml", "labels = [\"x\"]\n");
    registry_file(&tmp, "../README.md", "not copied\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));

    let snap = tree(&js(&tmp).join("community-fixups"));
    let names: Vec<&str> = snap.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        ["debug/fixups.toml", "ms/fixups.toml", "snapshot.toml"]
    );
    assert_eq!(snap["ms/fixups.toml"], "labels = [\"community\"]\n");
    let manifest = &snap["snapshot.toml"];
    assert!(
        manifest.contains(&format!(
            "registry = \"file://{}\"\n",
            registry_dir(&tmp).display()
        )),
        "{manifest}"
    );
    assert!(
        manifest.contains("index = [\"debug\", \"ms\", \"unrelated\"]\n"),
        "{manifest}"
    );
    assert!(manifest.contains("[packages.\"debug\"]\nsha256 = \""));
    assert!(manifest.contains("[packages.\"ms\"]\nsha256 = \""));
    assert!(!manifest.contains("[packages.\"unrelated\"]"));
    // Nothing is left beside it.
    let mut entries: Vec<String> = std::fs::read_dir(js(&tmp))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert!(
        entries.iter().all(|e| !e.starts_with('.')),
        "stray entries: {entries:?}"
    );
}

#[test]
fn buckify_needs_no_registry() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    std::fs::remove_dir_all(registry_dir(&tmp)).unwrap();

    let out = pudu(&tmp, &["buckify"]);
    ok(&out);
    assert!(generated(&tmp, "BUCK").contains("labels = [\"community\"]"));
    ok(&pudu(&tmp, &["buckify", "--check"]));
    ok(&pudu(&tmp, &["vendor", "--check"]));
    ok(&pudu(&tmp, &["fixups", "show", "ms"]));
}

#[test]
fn a_hand_edited_snapshot_is_stale() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    std::fs::write(
        js(&tmp).join("community-fixups/ms/fixups.toml"),
        "labels = [\"edited\"]\n",
    )
    .unwrap();

    for args in [
        &["buckify"][..],
        &["buckify", "--check"],
        &["vendor", "--check"],
    ] {
        let out = pudu(&tmp, args);
        let err = stderr_of(&out);
        assert_eq!(out.status.code(), Some(5), "{args:?}: {err}");
        assert!(err.contains("`ms`"), "{err}");
        assert!(err.contains("pudu vendor"), "{err}");
    }
    // Nothing was generated.
    assert!(!js(&tmp).join("BUCK").exists());
}

#[test]
fn a_registry_without_a_snapshot_is_stale_and_vendor_fixes_it() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);

    let out = pudu(&tmp, &["buckify"]);
    assert_eq!(out.status.code(), Some(5), "{}", stderr_of(&out));
    assert!(stderr_of(&out).contains("snapshot.toml"));
    assert_eq!(pudu(&tmp, &["vendor", "--check"]).status.code(), Some(5));

    ok(&vendor(&tmp));
    ok(&pudu(&tmp, &["vendor", "--check"]));
    ok(&pudu(&tmp, &["buckify"]));
}

#[test]
fn switching_the_registry_off_is_stale_until_vendor_removes_the_snapshot() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    assert!(js(&tmp).join("community-fixups").is_dir());

    set_registry(&tmp, "none");
    let out = pudu(&tmp, &["buckify"]);
    assert_eq!(out.status.code(), Some(5), "{}", stderr_of(&out));
    assert!(stderr_of(&out).contains("pudu vendor"));

    ok(&vendor(&tmp));
    assert!(!js(&tmp).join("community-fixups").exists());
    ok(&pudu(&tmp, &["vendor", "--check"]));
    ok(&pudu(&tmp, &["buckify"]));
    assert!(!generated(&tmp, "BUCK").contains("community"));
}

#[test]
fn a_forbidden_community_key_fails_vendor_with_exit_3_and_writes_nothing() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "visibility = [\"PUBLIC\"]\n");
    registry_file(&tmp, "debug/fixups.toml", "extra_deps = [\"//x:y\"]\n");
    use_registry(&tmp);
    let table_before = generated(&tmp, "packages.toml");

    let out = vendor(&tmp);
    let err = stderr_of(&out);
    assert_eq!(out.status.code(), Some(3), "{err}");
    // Every error, together.
    assert!(err.contains("visibility"), "{err}");
    assert!(err.contains("extra_deps"), "{err}");
    assert!(!js(&tmp).join("community-fixups").exists());
    assert_eq!(generated(&tmp, "packages.toml"), table_before);
    let leftovers: Vec<_> = std::fs::read_dir(js(&tmp))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn a_failed_vendor_leaves_the_old_snapshot() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"one\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    let before = tree(&js(&tmp).join("community-fixups"));

    // The registry changes, and the table loses `ms`'s row, so the download
    // step has to fetch it: `--no-network` with a cold cache fails there,
    // after the new snapshot is staged and before it is installed.
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"two\"]\n");
    let table_path = js(&tmp).join("packages.toml");
    let table = std::fs::read_to_string(&table_path).unwrap();
    let mut kept = String::new();
    let mut skipping = false;
    for line in table.lines() {
        if line.starts_with('[') {
            skipping = line.contains("\"ms@2.1.2\"");
        }
        if !skipping {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    assert_ne!(kept, table);
    std::fs::write(&table_path, &kept).unwrap();

    let out = vendor(&tmp);
    assert_ne!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert!(stderr_of(&out).contains("ms@2.1.2"), "{}", stderr_of(&out));
    assert_eq!(tree(&js(&tmp).join("community-fixups")), before);
    assert_eq!(std::fs::read_to_string(&table_path).unwrap(), kept);
    assert!(
        std::fs::read_dir(js(&tmp)).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with('.'))
    );
}

/// Diagnostics about the community layer name where the file will be, never
/// the staging directory `vendor` reads it from.
fn names_the_final_place(err: &str) {
    assert!(err.contains("community-fixups/"), "{err}");
    assert!(!err.contains(".pudu-community"), "{err}");
}

#[test]
fn a_community_warning_during_vendor_names_the_final_path() {
    let tmp = fixture();
    registry_file(
        &tmp,
        "debug/fixups.toml",
        "omit_deps = [\"not-a-dependency\"]\n",
    );
    use_registry(&tmp);
    let out = vendor(&tmp);
    ok(&out);
    let err = stderr_of(&out);
    assert!(err.contains("not-a-dependency"), "{err}");
    names_the_final_place(&err);
}

#[test]
fn a_community_error_during_vendor_names_the_final_path() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);
    let path = tmp.path().join("pudu.toml");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("allow_local_overrides = false\n");
    std::fs::write(&path, text).unwrap();
    let local = js(&tmp).join("fixups/ms/fixups.toml");
    std::fs::create_dir_all(local.parent().unwrap()).unwrap();
    std::fs::write(local, "labels = [\"local\"]\n").unwrap();

    let out = vendor(&tmp);
    let err = stderr_of(&out);
    assert_eq!(out.status.code(), Some(3), "{err}");
    names_the_final_place(&err);
    assert!(!js(&tmp).join("community-fixups").exists());
}

#[test]
fn a_bad_registry_and_a_bad_local_file_are_reported_in_one_run() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "visibility = [\"PUBLIC\"]\n");
    use_registry(&tmp);
    let local = js(&tmp).join("fixups/debug/fixups.toml");
    std::fs::create_dir_all(local.parent().unwrap()).unwrap();
    std::fs::write(local, "bogus_key = 1\n").unwrap();
    let table_before = generated(&tmp, "packages.toml");

    let out = vendor(&tmp);
    let err = stderr_of(&out);
    assert_eq!(out.status.code(), Some(3), "{err}");
    assert!(err.contains("visibility"), "{err}");
    assert!(err.contains("bogus_key"), "{err}");
    assert!(!js(&tmp).join("community-fixups").exists());
    assert_eq!(generated(&tmp, "packages.toml"), table_before);
}

#[test]
fn a_community_omit_dep_reaches_the_generated_tree() {
    let tmp = fixture();
    registry_file(&tmp, "debug/fixups.toml", "omit_deps = [\"ms\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    ok(&pudu(&tmp, &["buckify"]));

    let plain = fixture();
    ok(&pudu(&plain, &["buckify"]));
    assert_ne!(generated(&tmp, "BUCK"), generated(&plain, "BUCK"));

    // The same fixup, local, generates the same tree.
    let local = fixture();
    let p = js(&local).join("fixups/debug/fixups.toml");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, "omit_deps = [\"ms\"]\n").unwrap();
    ok(&pudu(&local, &["buckify"]));
    assert_eq!(generated(&tmp, "BUCK"), generated(&local, "BUCK"));
}

#[test]
fn a_community_overlay_is_a_source_under_community_fixups() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "overlay = \"files\"\n");
    registry_file(&tmp, "ms/files/marker.js", "module.exports = 1;\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    assert_eq!(
        std::fs::read_to_string(js(&tmp).join("community-fixups/ms/files/marker.js")).unwrap(),
        "module.exports = 1;\n"
    );
    ok(&pudu(&tmp, &["buckify"]));
    let buck = generated(&tmp, "BUCK");
    assert!(
        buck.contains("    overlay = \"community-fixups/ms/files\","),
        "{buck}"
    );
    ok(&pudu(&tmp, &["buckify", "--check"]));
}

// --- `pudu fixups show` -----------------------------------------------------

fn show(tmp: &tempfile::TempDir, pkg: &str) -> std::process::Output {
    pudu(tmp, &["fixups", "show", pkg])
}

#[test]
fn fixups_show_prints_both_layers_then_the_result() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    let local = js(&tmp).join("fixups/ms/fixups.toml");
    std::fs::create_dir_all(local.parent().unwrap()).unwrap();
    std::fs::write(local, "labels = [\"local\"]   \n\n\n").unwrap();

    let out = show(&tmp, "ms");
    ok(&out);
    assert_eq!(
        stdout_of(&out),
        "# community: third-party/js/community-fixups/ms/fixups.toml\n\
         labels = [\"community\"]\n\
         \n\
         # local: third-party/js/fixups/ms/fixups.toml\n\
         labels = [\"local\"]\n\
         \n\
         # ms@2.1.2\n\
         labels = [\"community\", \"local\"]\n"
    );
}

#[test]
fn fixups_show_with_only_a_community_layer_omits_the_local_block() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    let out = show(&tmp, "ms");
    ok(&out);
    assert_eq!(
        stdout_of(&out),
        "# community: third-party/js/community-fixups/ms/fixups.toml\n\
         labels = [\"community\"]\n\
         \n\
         # ms@2.1.2\n\
         labels = [\"community\"]\n"
    );
}

#[test]
fn fixups_show_marks_a_replaced_community_layer() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    let local = js(&tmp).join("fixups/ms/fixups.toml");
    std::fs::create_dir_all(local.parent().unwrap()).unwrap();
    std::fs::write(local, "replace_community = true\nlabels = [\"local\"]\n").unwrap();

    let out = show(&tmp, "ms");
    ok(&out);
    let text = stdout_of(&out);
    assert!(
        text.starts_with(
            "# community (replaced by the local fixup): \
             third-party/js/community-fixups/ms/fixups.toml\nlabels = [\"community\"]\n\n# local: "
        ),
        "{text}"
    );
    assert!(
        text.ends_with("# ms@2.1.2\nlabels = [\"local\"]\n"),
        "{text}"
    );
}

#[test]
fn fixups_show_is_unchanged_without_a_community_layer() {
    let tmp = fixture_named("07-local-fixup");
    let expected = std::fs::read_to_string(tmp.path().join("fixups-show.expected")).unwrap();
    let before = show(&tmp, "@jridgewell/gen-mapping");
    ok(&before);
    assert_eq!(stdout_of(&before), expected);

    // A registry that has a fixup for some other package changes nothing here.
    registry_file(
        &tmp,
        "@jridgewell/set-array/fixups.toml",
        "labels = [\"c\"]\n",
    );
    use_registry(&tmp);
    ok(&vendor(&tmp));
    let after = show(&tmp, "@jridgewell/gen-mapping");
    ok(&after);
    assert_eq!(stdout_of(&after), expected);
}

fn stale_warnings(out: &std::process::Output) -> Vec<String> {
    stderr_of(out)
        .lines()
        .filter(|l| l.starts_with("warning: the community snapshot is stale:"))
        .map(str::to_string)
        .collect()
}

#[test]
fn fixups_show_warns_when_the_snapshot_is_stale() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    let fresh = show(&tmp, "ms");
    ok(&fresh);
    assert!(stale_warnings(&fresh).is_empty(), "{}", stderr_of(&fresh));

    std::fs::write(
        js(&tmp).join("community-fixups/ms/fixups.toml"),
        "labels = [\"edited\"]\n",
    )
    .unwrap();
    let stale = show(&tmp, "ms");
    ok(&stale);
    let warnings = stale_warnings(&stale);
    assert_eq!(warnings.len(), 1, "{}", stderr_of(&stale));
    assert!(warnings[0].contains("`ms`"), "{}", warnings[0]);
    assert!(
        warnings[0].ends_with("run `pudu vendor`"),
        "{}",
        warnings[0]
    );
    assert_eq!(
        stdout_of(&stale),
        stdout_of(&fresh).replace("\"community\"", "\"edited\"")
    );

    // A package with no fixup is answered from the same stale snapshot.
    let out = show(&tmp, "debug");
    ok(&out);
    assert_eq!(stale_warnings(&out).len(), 1, "{}", stderr_of(&out));
}

/// A manifest that does not parse gives a reason of several lines.
#[test]
fn fixups_show_keeps_a_stale_warning_on_one_line() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    std::fs::write(
        js(&tmp).join("community-fixups/snapshot.toml"),
        "registry = [\n",
    )
    .unwrap();
    let out = show(&tmp, "ms");
    ok(&out);
    let warnings = stale_warnings(&out);
    assert_eq!(warnings.len(), 1, "{}", stderr_of(&out));
    assert!(
        warnings[0].ends_with("run `pudu vendor`"),
        "{}",
        stderr_of(&out)
    );
    // Only the reason's first line: no excerpt of the file.
    assert!(warnings[0].contains("is not valid:"), "{}", warnings[0]);
    assert!(!warnings[0].contains('|'), "{}", warnings[0]);
}

/// A manifest that is not UTF-8 cannot be read, which is an I/O error and
/// not a stale snapshot.
#[test]
fn fixups_show_says_when_the_snapshot_cannot_be_checked() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    let fresh = show(&tmp, "ms");
    ok(&fresh);
    std::fs::write(js(&tmp).join("community-fixups/snapshot.toml"), b"\xff\n").unwrap();
    let out = show(&tmp, "ms");
    ok(&out);
    let err = stderr_of(&out);
    let warnings: Vec<&str> = err
        .lines()
        .filter(|l| l.starts_with("warning: could not check the community snapshot: "))
        .collect();
    assert_eq!(warnings.len(), 1, "{err}");
    assert!(stale_warnings(&out).is_empty(), "{err}");
    assert_eq!(stdout_of(&out), stdout_of(&fresh));
}

#[test]
fn fixups_show_with_no_registry_and_a_leftover_snapshot_still_warns() {
    let tmp = fixture();
    registry_file(&tmp, "ms/fixups.toml", "labels = [\"community\"]\n");
    use_registry(&tmp);
    ok(&vendor(&tmp));
    set_registry(&tmp, "none");
    let out = show(&tmp, "ms");
    ok(&out);
    assert_eq!(stale_warnings(&out).len(), 1, "{}", stderr_of(&out));
}

#[test]
fn fixups_show_without_a_registry_does_not_warn() {
    let tmp = fixture();
    set_registry(&tmp, "none");
    let out = show(&tmp, "ms");
    ok(&out);
    assert!(stale_warnings(&out).is_empty(), "{}", stderr_of(&out));
}

/// The committed snapshot of `08-community-fixup` is what `vendor` makes of
/// the fixture's own `registry/`: nothing was edited by hand. Only the
/// manifest's `registry` line differs, since the committed one is a
/// placeholder that names no real path.
#[test]
fn the_committed_fixture_snapshot_matches_its_registry() {
    let tmp = fixture_named("08-community-fixup");
    let committed_dir = js(&tmp).join("community-fixups");
    let committed = tree(&committed_dir);
    let table = generated(&tmp, "packages.toml");
    assert!(committed["snapshot.toml"].contains("registry = \"file:///pudu-fixture-registry\"\n"));
    std::fs::remove_dir_all(&committed_dir).unwrap();

    use_registry(&tmp);
    ok(&vendor(&tmp));

    let fresh = tree(&committed_dir);
    let placeholder = |text: &str| -> String {
        text.lines()
            .map(|l| {
                if l.starts_with("registry = ") {
                    "registry = \"file:///pudu-fixture-registry\"".to_string()
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    };
    let mut fresh = fresh;
    let manifest = fresh.get_mut("snapshot.toml").unwrap();
    *manifest = placeholder(manifest);
    assert_eq!(fresh, committed);
    assert_eq!(generated(&tmp, "packages.toml"), table);
}
