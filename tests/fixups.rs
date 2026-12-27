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
    for f in FILES {
        std::fs::remove_file(tmp.path().join("third-party/js").join(f)).unwrap();
    }
    fixup(&tmp, "debug/fixups.toml", "bogus = 1\n");
    fixup(&tmp, "ms/fixups.toml", "extra_deps = []\n");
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

#[test]
fn omit_deps_removes_the_sibling_link_from_the_generated_tree() {
    let tmp = fixture();
    fixup(&tmp, "debug/fixups.toml", "omit_deps = [\"ms\"]\n");
    let out = buckify(&tmp);
    assert!(out.status.success(), "{}", stderr_of(&out));
    let buck = generated(&tmp, "BUCK");
    assert!(
        !buck.contains("\".pnpm/debug@4.3.4/node_modules/ms\":"),
        "debug still links ms"
    );
    // The dependency stays vendored and copied.
    assert!(buck.contains("\".pnpm/ms@2.1.2/node_modules/ms\": \"//third-party/js:ms@2.1.2\""));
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
    // `labels` is not emitted yet, so the output is the pristine output.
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
