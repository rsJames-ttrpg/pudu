//! Fixups end to end: `fixups/<name>/fixups.toml` under the third-party
//! directory, on temp copies of the `01-pure-js` fixture (`debug` depends on
//! `ms`).

mod common;

use std::path::Path;

fn copy_dir(src: &Path, dst: &Path) {
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        // Local build output, not part of the fixture.
        if entry.file_name() == "buck-out" {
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

fn fixture() -> tempfile::TempDir {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/01-pure-js");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());
    // A local checkout may hold generated output left by an earlier run; a
    // clean one does not. Start every test from the clean state.
    let js = tmp.path().join("third-party/js");
    for f in ["BUCK", "pudu.bzl"] {
        let _ = std::fs::remove_file(js.join(f));
    }
    let _ = std::fs::remove_dir_all(js.join("config"));
    tmp
}

fn fixup(tmp: &tempfile::TempDir, rel: &str, text: &str) {
    let p = tmp.path().join("third-party/js/fixups").join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn generated(tmp: &tempfile::TempDir, file: &str) -> String {
    std::fs::read_to_string(tmp.path().join("third-party/js").join(file)).unwrap()
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

fn buckify(tmp: &tempfile::TempDir) -> std::process::Output {
    common::pudu(tmp.path()).arg("buckify").output().unwrap()
}

const FILES: [&str; 3] = ["BUCK", "pudu.bzl", "config/BUCK"];

#[test]
fn no_fixups_directory_changes_nothing() {
    let pristine = fixture();
    assert!(buckify(&pristine).status.success());

    let with_dir = fixture();
    // A `fixups/` that holds nothing pudu reads is the same as none.
    fixup(&with_dir, "README.md", "notes");
    fixup(&with_dir, "@scope/notes.txt", "notes");
    let out = buckify(&with_dir);
    assert!(out.status.success(), "{}", stderr_of(&out));
    for f in FILES {
        assert_eq!(generated(&pristine, f), generated(&with_dir, f), "{f}");
    }
}

#[test]
fn an_unknown_key_fails_buckify_with_exit_3_and_writes_nothing() {
    let tmp = fixture();
    fixup(&tmp, "debug/fixups.toml", "bogus = 1\n");
    fixup(&tmp, "ms/fixups.toml", "scripts = {}\n");
    let out = buckify(&tmp);
    assert_eq!(out.status.code(), Some(3));
    let err = stderr_of(&out);
    assert!(err.contains("debug/fixups.toml"), "{err}");
    assert!(err.contains("ms/fixups.toml"), "{err}");
    for f in FILES {
        assert!(!tmp.path().join("third-party/js").join(f).exists(), "{f}");
    }
}

#[test]
fn a_bad_exclude_platform_fails_vendor_check_too() {
    let tmp = fixture();
    fixup(
        &tmp,
        "ms/fixups.toml",
        "exclude_platforms = [\"nowhere\"]\n",
    );
    let out = common::pudu(tmp.path())
        .args(["vendor", "--check"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(stderr_of(&out).contains("nowhere"));
}

/// The text of every `node_modules_tree(...)` rule in a `BUCK`.
fn tree_rules(buck: &str) -> Vec<&str> {
    buck.split("node_modules_tree(").skip(1).collect()
}

fn rule<'a>(buck: &'a str, name: &str) -> &'a str {
    let at = buck
        .find(&format!("name = \"{name}\""))
        .unwrap_or_else(|| panic!("no rule {name}"));
    let rest = &buck[at..];
    &rest[..rest.find("\n)\n").unwrap()]
}

#[test]
fn omit_deps_removes_the_dependency_from_the_generated_tree() {
    let tmp = fixture();
    fixup(&tmp, "debug/fixups.toml", "omit_deps = [\"ms\"]\n");
    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let buck = generated(&tmp, "BUCK");
    let rules = tree_rules(&buck);
    assert!(!rules.is_empty());
    for r in rules {
        // No sibling link, no hoisted `.pnpm/node_modules/ms`, no copy.
        assert!(!r.contains("ms@2.1.2"), "{r}");
        assert!(!r.contains("node_modules/ms\""), "{r}");
    }
    // `debug` itself is still there.
    assert!(buck.contains("\".pnpm/debug@4.3.4/node_modules/debug\""));
}

#[test]
fn omit_deps_under_a_platform_predicate_applies_to_that_platform_only() {
    let tmp = fixture();
    let toml = tmp.path().join("pudu.toml");
    let mut text = std::fs::read_to_string(&toml).unwrap();
    text.push_str("\n[platforms.darwin-arm64]\nos = \"darwin\"\ncpu = \"arm64\"\n");
    std::fs::write(&toml, text).unwrap();
    fixup(
        &tmp,
        "debug/fixups.toml",
        "[\"cfg(target_os = \\\"linux\\\")\"]\nomit_deps = [\"ms\"]\n",
    );
    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let buck = generated(&tmp, "BUCK");
    let linux = rule(&buck, "root_node_modules--linux-x64-gnu");
    let darwin = rule(&buck, "root_node_modules--darwin-arm64");
    assert!(!linux.contains("ms@2.1.2"), "{linux}");
    assert!(
        darwin.contains("\".pnpm/debug@4.3.4/node_modules/ms\""),
        "{darwin}"
    );
    assert!(darwin.contains("\".pnpm/node_modules/ms\""), "{darwin}");
}

#[test]
fn exclude_platforms_everywhere_makes_the_table_stale() {
    let tmp = fixture();
    fixup(
        &tmp,
        "ms/fixups.toml",
        "exclude_platforms = [\"linux-x64-gnu\", \"linux-x64-musl\"]\n",
    );
    let out = common::pudu(tmp.path())
        .args(["vendor", "--check"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(5), "{}", stderr_of(&out));
    assert!(stderr_of(&out).contains("ms@2.1.2"), "{}", stderr_of(&out));
    // Asked for, so there is no warning about debug's dropped dependency.
    assert!(!stderr_of(&out).contains("required_dependency_excluded"));
}

#[test]
fn a_bin_override_replaces_the_bin_links() {
    let tmp = fixture();
    assert!(buckify(&tmp).status.success());
    assert!(
        generated(&tmp, "BUCK").contains("\".bin/semver\":"),
        "the fixture has a semver bin"
    );
    fixup(
        &tmp,
        "semver/fixups.toml",
        "bin = { sv = \"bin/semver.js\" }\n",
    );
    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let buck = generated(&tmp, "BUCK");
    assert!(
        buck.contains("\".bin/sv\": \"../.pnpm/semver@7.6.3/node_modules/semver/bin/semver.js\"")
    );
    assert!(!buck.contains("\".bin/semver\":"));
}

#[test]
fn a_fixup_for_an_absent_package_warns() {
    let tmp = fixture();
    fixup(&tmp, "ghost/fixups.toml", "labels = [\"x\"]\n");
    // The package is not in the lockfile, so the fixup has nothing to apply to.
    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let err = stderr_of(&out);
    assert!(err.contains("ghost"), "{err}");
    assert!(err.contains("pudu::fixup::unused"), "{err}");
}

#[test]
fn visibility_labels_and_overlay_reach_the_package_target() {
    let tmp = fixture();
    fixup(
        &tmp,
        "ms/fixups.toml",
        "overlay = \"files\"\nlabels = [\"zeta\", \"alpha\"]\nvisibility = [\"//app/...\"]\n",
    );
    fixup(&tmp, "ms/files/marker.js", "module.exports = 1;\n");
    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let buck = generated(&tmp, "BUCK");
    let ms = buck.split_once("name = \"ms@2.1.2\"").unwrap().1;
    let ms = ms.split_once("\n)\n").unwrap().0;
    assert!(ms.contains("    visibility = [\"//app/...\"],\n"), "{ms}");
    assert!(ms.contains("    labels = [\"zeta\", \"alpha\"],\n"), "{ms}");
    assert!(ms.contains("    overlay = \"fixups/ms/files\","), "{ms}");
    // Only `ms` is touched.
    assert_eq!(buck.matches("overlay =").count(), 1);
    assert_eq!(buck.matches("labels =").count(), 1);
}

// --- `pudu fixups show` -----------------------------------------------------

fn show(dir: &Path, pkg: &str) -> std::process::Output {
    common::pudu(dir)
        .args(["fixups", "show", pkg])
        .output()
        .unwrap()
}

fn stdout_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

#[test]
fn show_prints_one_block_when_platforms_agree() {
    let tmp = fixture();
    fixup(&tmp, "debug/fixups.toml", "labels = [\"x\"]\n");
    let out = show(tmp.path(), "debug");
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "# debug@4.3.4\nlabels = [\"x\"]\n");
}

#[test]
fn fixups_show_prints_the_target_keys() {
    let tmp = fixture();
    fixup(
        &tmp,
        "debug/fixups.toml",
        "extra_deps = [\"//c:l\"]\nruntime_env = { B = \"2\", A = \"$(location //c:l)\" }\n\
         replace_with = \"//t:debug\"\nbin = { d = \"d.js\" }\n",
    );
    let out = show(tmp.path(), "debug");
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert_eq!(
        stdout_of(&out),
        "# debug@4.3.4\nbin = { d = \"d.js\" }\nreplace_with = \"//t:debug\"\n\
         runtime_env = { A = \"$(location //c:l)\", B = \"2\" }\nextra_deps = [\"//c:l\"]\n"
    );
}

#[test]
fn show_splits_by_platform_when_they_differ() {
    let tmp = fixture();
    fixup(
        &tmp,
        "debug/fixups.toml",
        "labels = [\"x\"]\n\n[\"cfg(target_env = \\\"musl\\\")\"]\nomit_deps = [\"ms\"]\n",
    );
    let out = show(tmp.path(), "debug");
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert_eq!(
        stdout_of(&out),
        "# debug@4.3.4 on linux-x64-gnu\nlabels = [\"x\"]\n\n\
         # debug@4.3.4 on linux-x64-musl\nomit_deps = [\"ms\"]\nlabels = [\"x\"]\n"
    );
}

#[test]
fn show_prints_each_version() {
    let fixture_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lock/hoist-collide");
    let tmp = common::scratch_with_config(&fixture_dir);
    std::fs::write(
        tmp.path().join("pudu.toml"),
        "lockfile_path = \"pnpm-lock.yaml\"\n[platforms.linux]\nos = \"linux\"\ncpu = \"x64\"\n",
    )
    .unwrap();
    let p = tmp.path().join("third-party/js/fixups/ansi-styles");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(
        p.join("fixups.toml"),
        "labels = [\"a\"]\n\n[\"cfg(version = \\\">=4\\\")\"]\nlabels = [\"b\"]\n",
    )
    .unwrap();
    let out = show(tmp.path(), "ansi-styles");
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert_eq!(
        stdout_of(&out),
        "# ansi-styles@3.2.1\nlabels = [\"a\"]\n\n# ansi-styles@4.3.0\nlabels = [\"a\", \"b\"]\n"
    );
}

#[test]
fn show_without_a_fixup_says_so() {
    let tmp = fixture();
    let out = show(tmp.path(), "ms");
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "# no fixup for ms\n");
}

#[test]
fn show_for_a_package_not_in_the_lockfile_is_an_error() {
    let tmp = fixture();
    let out = show(tmp.path(), "no-such-pkg");
    assert_eq!(out.status.code(), Some(3));
    assert!(
        stderr_of(&out).contains("no-such-pkg"),
        "{}",
        stderr_of(&out)
    );
    assert_eq!(stdout_of(&out), "");
}

#[test]
fn show_reports_fixup_errors() {
    let tmp = fixture();
    fixup(&tmp, "debug/fixups.toml", "nonsense = 1\n");
    let out = show(tmp.path(), "debug");
    assert_eq!(out.status.code(), Some(3));
    assert!(stderr_of(&out).contains("nonsense"), "{}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
}

#[test]
fn show_with_an_empty_fixup_prints_just_the_header() {
    let tmp = fixture();
    fixup(&tmp, "debug/fixups.toml", "");
    let out = show(tmp.path(), "debug");
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "# debug@4.3.4\n");
}

#[test]
fn show_works_for_a_scoped_package() {
    let tmp = fixture();
    fixup(
        &tmp,
        "@jridgewell/set-array/fixups.toml",
        "labels = [\"x\"]\n",
    );
    let out = show(tmp.path(), "@jridgewell/set-array");
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert_eq!(
        stdout_of(&out),
        "# @jridgewell/set-array@1.2.1\nlabels = [\"x\"]\n"
    );
}

#[test]
fn show_prints_one_block_for_peer_suffixed_instances_of_one_version() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/03-peer-instances");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());
    fixup(
        &tmp,
        "use-sync-external-store/fixups.toml",
        "labels = [\"x\"]\n",
    );
    let out = show(tmp.path(), "use-sync-external-store");
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert_eq!(
        stdout_of(&out),
        "# use-sync-external-store@1.2.0\nlabels = [\"x\"]\n"
    );
}

#[test]
fn show_prints_a_bin_path_normalised() {
    let tmp = fixture();
    fixup(
        &tmp,
        "debug/fixups.toml",
        "bin = { dbg = \"./cli/run.js\" }\n",
    );
    let out = show(tmp.path(), "debug");
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert_eq!(
        stdout_of(&out),
        "# debug@4.3.4\nbin = { dbg = \"cli/run.js\" }\n"
    );
}

#[test]
fn buckify_normalises_a_bin_path() {
    let tmp = fixture();
    fixup(
        &tmp,
        "debug/fixups.toml",
        "bin = { dbg = \"./cli/run.js\" }\n",
    );
    let out = buckify(&tmp);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let buck = generated(&tmp, "BUCK");
    assert!(buck.contains("cli/run.js"), "{buck}");
    assert!(!buck.contains("./cli/run.js"), "{buck}");
}

#[test]
fn bin_visibility_and_other_fixup_errors_arrive_together() {
    let tmp = fixture();
    fixup(
        &tmp,
        "debug/fixups.toml",
        "bin = { up = \"../x\", abs = \"/x\", \"bad name\" = \"a.js\" }\nvisibility = []\nlabels = [\"a\\nb\"]\n\
         ['cfg(version = \"1\")']\nbogus = 1\n",
    );
    let out = buckify(&tmp);
    assert_eq!(out.status.code(), Some(3));
    let err = stderr_of(&out);
    for want in [
        "debug/fixups.toml",
        "`up` = \"../x\"",
        "`abs` = \"/x\"",
        "`bad name`",
        "at least one pattern",
        "control character",
        "unknown key `bogus` in the section `cfg(version = \"1\")`",
    ] {
        assert!(err.contains(want), "missing {want}: {err}");
    }
}

#[test]
fn an_unquoted_cfg_table_name_says_to_quote_it() {
    let tmp = fixture();
    fixup(
        &tmp,
        "debug/fixups.toml",
        "[cfg(target_os = \"linux\")]\nlabels = [\"x\"]\n",
    );
    let out = buckify(&tmp);
    assert_eq!(out.status.code(), Some(3));
    assert!(
        stderr_of(&out).contains("must be quoted"),
        "{}",
        stderr_of(&out)
    );
}

const MS_REPLACED: &str = "replace_with = \"//third-party/local:ms\"\n";

fn vendor(tmp: &tempfile::TempDir, args: &[&str]) -> std::process::Output {
    common::pudu(tmp.path())
        .arg("vendor")
        .args(args)
        .output()
        .unwrap()
}

fn table(tmp: &tempfile::TempDir) -> String {
    generated(tmp, "packages.toml")
}

#[test]
fn a_replaced_package_makes_the_table_stale_then_leaves_it() {
    let tmp = fixture();
    assert!(table(&tmp).contains("[\"ms@2.1.2\"]"));
    fixup(&tmp, "ms/fixups.toml", MS_REPLACED);

    let out = vendor(&tmp, &["--check"]);
    assert_eq!(out.status.code(), Some(5), "{}", stderr_of(&out));
    assert!(stderr_of(&out).contains("ms@2.1.2"), "{}", stderr_of(&out));
    // buckify agrees with the check.
    let out = buckify(&tmp);
    assert_eq!(out.status.code(), Some(5), "{}", stderr_of(&out));

    let out = vendor(&tmp, &["--no-network"]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert!(!table(&tmp).contains("ms@2.1.2"));
    let out = vendor(&tmp, &["--check"]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
}

#[test]
fn a_replaced_package_has_no_npm_package_target_and_is_a_workspace_copy() {
    let tmp = fixture();
    fixup(&tmp, "ms/fixups.toml", MS_REPLACED);
    // The table minus `ms`, as `vendor` would leave it.
    let rows = table(&tmp);
    let start = rows.find("[\"ms@2.1.2\"]").unwrap();
    let end = rows[start..]
        .find("\n\n")
        .map_or(rows.len(), |n| start + n + 2);
    std::fs::write(
        tmp.path().join("third-party/js/packages.toml"),
        format!("{}{}", &rows[..start], &rows[end..]),
    )
    .unwrap();

    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let buck = generated(&tmp, "BUCK");
    assert!(!buck.contains("name = \"ms@2.1.2\""), "{buck}");
    assert!(!buck.contains("npm_package(\n    name = \"ms"), "{buck}");
    let mut checked = 0;
    for r in tree_rules(&buck) {
        if !r.contains("debug@4.3.4") {
            continue;
        }
        checked += 1;
        assert!(
            r.contains("workspace_copies = {\n        \".pnpm/ms@2.1.2/node_modules/ms\": \"//third-party/local:ms\","),
            "{r}"
        );
        // Its ordinary store place, and `debug` still links to it.
        assert!(r.contains("\"../../ms@2.1.2/node_modules/ms\""), "{r}");
    }
    assert!(checked > 0, "no tree rule held debug@4.3.4");
}

#[test]
fn only_the_matching_version_is_replaced() {
    let tmp = fixture();
    // `semver` is in the lockfile at 6.3.1 and 7.6.3.
    fixup(
        &tmp,
        "semver/fixups.toml",
        "['cfg(version = \"6.3.1\")']\nreplace_with = \"//third-party/local:semver\"\n",
    );
    let out = vendor(&tmp, &["--check"]);
    let err = stderr_of(&out);
    assert_eq!(out.status.code(), Some(5), "{err}");
    assert!(err.contains("semver@6.3.1"), "{err}");
    assert!(!err.contains("semver@7.6.3"), "{err}");

    // With the table brought up to date, the other version is still an
    // ordinary package, placed in the trees that held it.
    let out = vendor(&tmp, &["--no-network"]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let buck = generated(&tmp, "BUCK");
    assert!(
        buck.contains("npm_package(\n    name = \"semver@7.6.3\""),
        "{buck}"
    );
    assert!(
        !buck.contains("npm_package(\n    name = \"semver@6.3.1\""),
        "{buck}"
    );
    assert!(
        tree_rules(&buck)
            .iter()
            .any(|r| r.contains("semver@7.6.3") && r.contains("copies")),
        "{buck}"
    );
}

// --- runtime_env and extra_deps ---------------------------------------------

const MS_ENV: &str = "runtime_env = { PUDU_PROBE = \"a b'c\\\"d$e\", PUDU_FILE = \"$(location //:probe.txt)\" }\nextra_deps = [\"//:probe.txt\"]\n";

#[test]
fn runtime_env_and_extra_deps_land_on_every_tree_holding_the_package() {
    let tmp = fixture();
    fixup(&tmp, "ms/fixups.toml", MS_ENV);
    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let buck = generated(&tmp, "BUCK");
    let (with, without): (Vec<_>, Vec<_>) = tree_rules(&buck)
        .into_iter()
        .partition(|r| r.contains("ms@2.1.2"));
    assert!(!with.is_empty() && !without.is_empty());
    for r in without {
        assert!(
            !r.contains("runtime_env") && !r.contains("extra_deps"),
            "{r}"
        );
    }
    for r in with {
        assert!(
            r.contains("    runtime_env = {\n        \"PUDU_FILE\": \"$(location //:probe.txt)\",\n        \"PUDU_PROBE\": \"a b'c\\\"d$e\",\n    },\n    extra_deps = [\n        \"//:probe.txt\",\n    ],\n"),
            "{r}"
        );
    }
}

#[test]
fn a_fixup_without_these_keys_adds_neither_attribute() {
    let tmp = fixture();
    fixup(&tmp, "ms/fixups.toml", "labels = [\"x\"]\n");
    assert!(buckify(&tmp).status.success());
    let buck = generated(&tmp, "BUCK");
    assert!(!buck.contains("runtime_env") && !buck.contains("extra_deps"));
}

#[test]
fn conflicting_env_fails_with_exit_3_naming_both_packages_and_writes_nothing() {
    let tmp = fixture();
    fixup(&tmp, "ms/fixups.toml", "runtime_env = { X = \"one\" }\n");
    fixup(&tmp, "debug/fixups.toml", "runtime_env = { X = \"two\" }\n");
    let out = buckify(&tmp);
    assert_eq!(out.status.code(), Some(3));
    let err = stderr_of(&out);
    for want in [
        "importer `.`",
        "platform `linux-x64-gnu`",
        "(and in 7 more trees)",
        "`X`",
        "\"one\"",
        "\"two\"",
        "`debug@4.3.4`",
        "`ms@2.1.2`",
    ] {
        assert!(err.contains(want), "missing {want}: {err}");
    }
    for f in FILES {
        assert!(
            !tmp.path().join("third-party/js").join(f).exists(),
            "{f} written"
        );
    }
}

/// The lines of `stderr` that state a conflict.
fn conflict_lines(err: &str) -> Vec<&str> {
    err.lines()
        .filter(|l| l.contains("`runtime_env` sets"))
        .collect()
}

#[test]
fn one_conflict_in_several_trees_is_reported_once() {
    let tmp = fixture();
    // Both are dependencies of the root importer only, which has a full and
    // a production tree on each of two platforms.
    fixup(
        &tmp,
        "left-pad/fixups.toml",
        "runtime_env = { X = \"one\" }\n",
    );
    fixup(
        &tmp,
        "@types/node/fixups.toml",
        "runtime_env = { X = \"two\" }\n",
    );
    let out = buckify(&tmp);
    assert_eq!(out.status.code(), Some(3), "{}", stderr_of(&out));
    let err = stderr_of(&out);
    let lines = conflict_lines(&err);
    assert_eq!(lines.len(), 1, "{err}");
    assert!(
        lines[0].contains("importer `.`, platform `linux-x64-gnu`: "),
        "{err}"
    );
    assert!(lines[0].ends_with("(and in 3 more trees)"), "{err}");
}

#[test]
fn a_conflict_in_a_single_tree_has_no_count() {
    // One platform, and a dev dependency: only the full tree holds it.
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/09-install-script-error");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());
    let toml = tmp.path().join("pudu.toml");
    let mut text = std::fs::read_to_string(&toml).unwrap();
    text.push_str("\n[scripts]\nallow = [\"esbuild\"]\n");
    std::fs::write(&toml, text).unwrap();
    fixup(
        &tmp,
        "esbuild/fixups.toml",
        "runtime_env = { X = \"one\" }\n",
    );
    fixup(
        &tmp,
        "@esbuild/linux-x64/fixups.toml",
        "runtime_env = { X = \"two\" }\n",
    );
    let out = buckify(&tmp);
    assert_eq!(out.status.code(), Some(3), "{}", stderr_of(&out));
    let err = stderr_of(&out);
    let lines = conflict_lines(&err);
    assert_eq!(lines.len(), 1, "{err}");
    assert!(lines[0].ends_with("`esbuild@0.23.0`"), "{err}");
}

#[test]
fn equal_env_in_two_packages_is_not_a_conflict() {
    let tmp = fixture();
    fixup(&tmp, "ms/fixups.toml", "runtime_env = { X = \"same\" }\n");
    fixup(
        &tmp,
        "debug/fixups.toml",
        "runtime_env = { X = \"same\" }\n",
    );
    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert!(generated(&tmp, "BUCK").contains("\"X\": \"same\""));
}

#[test]
fn a_platform_varying_env_makes_the_trees_per_platform_targets() {
    let tmp = fixture();
    fixup(
        &tmp,
        "ms/fixups.toml",
        "['cfg(target_env = \"musl\")']\nruntime_env = { LIBC = \"musl\" }\n",
    );
    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let buck = generated(&tmp, "BUCK");
    assert!(rule(&buck, "root_node_modules--linux-x64-musl").contains("\"LIBC\": \"musl\""));
    assert!(!rule(&buck, "root_node_modules--linux-x64-gnu").contains("LIBC"));
    assert!(rule(&buck, "root_node_modules_prod--linux-x64-musl").contains("LIBC"));
}

// --- runtime_env value and name checks --------------------------------------

#[test]
fn a_macro_other_than_location_fails_with_exit_3_naming_file_variable_and_text() {
    let tmp = fixture();
    fixup(
        &tmp,
        "ms/fixups.toml",
        "runtime_env = { WHO = \"$(whoami)\" }\n",
    );
    let out = buckify(&tmp);
    assert_eq!(out.status.code(), Some(3), "{}", stderr_of(&out));
    let err = stderr_of(&out);
    for want in [
        "ms/fixups.toml",
        "`WHO`",
        "$(whoami)",
        "$(location <label>)",
    ] {
        assert!(err.contains(want), "missing {want}: {err}");
    }
    assert!(!tmp.path().join("third-party/js/BUCK").exists());
}

#[test]
fn runtime_env_cannot_set_path_or_the_reserved_root_text() {
    let tmp = fixture();
    fixup(
        &tmp,
        "ms/fixups.toml",
        "runtime_env = { PATH = \"/x\", A = \"%PUDU_ROOT%/y\" }\n",
    );
    let out = buckify(&tmp);
    assert_eq!(out.status.code(), Some(3), "{}", stderr_of(&out));
    let err = stderr_of(&out);
    for want in ["cannot set `PATH`", "`%PUDU_ROOT%`", "reserved"] {
        assert!(err.contains(want), "missing {want}: {err}");
    }
}

#[test]
fn a_conflict_on_one_platform_names_that_platform_only() {
    // 07-local-fixup is configured for linux-x64-gnu and darwin-arm64.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/07-local-fixup");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());
    // semver sets PUDU_PROBE_FILE on every platform; trace-mapping sets it
    // differently on Linux only.
    let f = tmp
        .path()
        .join("third-party/js/fixups/@jridgewell/trace-mapping/fixups.toml");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(
        f,
        "['cfg(target_os = \"linux\")']\nruntime_env = { PUDU_PROBE_FILE = \"other\" }\n",
    )
    .unwrap();
    let out = buckify(&tmp);
    assert_eq!(out.status.code(), Some(3), "{}", stderr_of(&out));
    let err = stderr_of(&out);
    let lines: Vec<_> = err
        .lines()
        .filter(|l| l.contains("`runtime_env`"))
        .collect();
    assert!(!lines.is_empty(), "{err}");
    for l in &lines {
        assert!(l.contains("linux-x64-gnu"), "{l}");
        assert!(!l.contains("darwin-arm64"), "{l}");
    }
    assert!(!err.contains("darwin-arm64"), "{err}");
}
