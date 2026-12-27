//! The lifecycle-script gate, end to end: `pudu buckify` refuses a package
//! with a lifecycle script until `[scripts] allow` names it.

mod common;

use std::path::Path;

/// What pudu prints about the fixture's single platform, before the gate.
const SINGLE_PLATFORM_WARNING: &str = "pudu::config::single_platform\n\n  \
     \u{26a0} only one platform is configured (`linux-x64`); generated rules will not vary by platform\n  \
     help: add another `[platforms.<name>]` table if that was not intentional\n";

const GATE_ERROR: &str = "error: 1 package has a lifecycle script and is not in `[scripts] allow`:

  esbuild@0.23.0

  pudu never runs lifecycle scripts. Most native packages get their binary
  from a platform optionalDependency (@esbuild/linux-x64, @img/sharp-linux-x64),
  which pudu installs, so the script is not needed.

  Check each package, then acknowledge them in pudu.toml:

  [scripts]
  allow = [\"esbuild\"]

  If a package really needs its script, build it with your own Buck target
  and set `replace_with` in its fixup: see `pudu fixups show <package>`.
";

fn copy_dir(src: &Path, dst: &Path) {
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let to = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&to).unwrap();
            copy_dir(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), &to).unwrap();
        }
    }
}

/// A temp copy of the fixture, so the test never mutates it.
fn fixture() -> tempfile::TempDir {
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/09-install-script-error");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());
    tmp
}

fn allow(tmp: &tempfile::TempDir, line: &str) {
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(tmp.path().join("pudu.toml"))
        .unwrap();
    write!(f, "\n[scripts]\nallow = {line}\n").unwrap();
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

#[test]
fn an_unlisted_script_package_fails_with_the_exact_message() {
    let tmp = fixture();
    let out = common::pudu(tmp.path()).arg("buckify").output().unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        stderr_of(&out),
        format!("{SINGLE_PLATFORM_WARNING}{GATE_ERROR}")
    );
    let tp = tmp.path().join("third-party/js");
    assert!(!tp.join("BUCK").exists());
    assert!(!tp.join("pudu.bzl").exists());
}

#[test]
fn check_mode_fails_the_same_way() {
    let tmp = fixture();
    let out = common::pudu(tmp.path())
        .args(["buckify", "--check"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        stderr_of(&out),
        format!("{SINGLE_PLATFORM_WARNING}{GATE_ERROR}")
    );
}

#[test]
fn allowing_the_package_lets_buckify_succeed() {
    let tmp = fixture();
    allow(&tmp, r#"["esbuild"]"#);
    let out = common::pudu(tmp.path()).arg("buckify").output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert!(tmp.path().join("third-party/js/BUCK").exists());
    assert!(!stderr_of(&out).contains("note:"), "{}", stderr_of(&out));
}

#[test]
fn verbose_reports_the_allowed_package() {
    let tmp = fixture();
    allow(&tmp, r#"["esbuild"]"#);
    let out = common::pudu(tmp.path())
        .args(["-v", "buckify"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    assert!(
        stderr_of(&out)
            .contains("note: esbuild@0.23.0: lifecycle script not run (allowed in pudu.toml)"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn an_unused_allow_entry_warns_and_succeeds() {
    let tmp = fixture();
    allow(&tmp, r#"["esbuild", "left-pad"]"#);
    let out = common::pudu(tmp.path()).arg("buckify").output().unwrap();
    let err = stderr_of(&out);
    assert_eq!(out.status.code(), Some(0), "{err}");
    assert!(
        err.contains(
            "warning: `[scripts] allow` entry `left-pad` matches no package with a lifecycle script"
        ),
        "{err}"
    );
    assert!(!err.contains("entry `esbuild`"), "{err}");
}

#[test]
fn a_replaced_script_package_passes_the_gate() {
    let tmp = fixture();
    let fixups = tmp.path().join("third-party/js/fixups/esbuild");
    std::fs::create_dir_all(&fixups).unwrap();
    std::fs::write(
        fixups.join("fixups.toml"),
        "replace_with = \"//third-party/local:esbuild\"\n",
    )
    .unwrap();

    // The table still has esbuild's row: stale, reported before the gate.
    let out = common::pudu(tmp.path()).arg("buckify").output().unwrap();
    assert_eq!(out.status.code(), Some(5), "{}", stderr_of(&out));

    let out = common::pudu(tmp.path())
        .args(["vendor", "--no-network"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    // No `allow` entry, and no gate failure.
    let out = common::pudu(tmp.path()).arg("buckify").output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let buck = std::fs::read_to_string(tmp.path().join("third-party/js/BUCK")).unwrap();
    assert!(buck.contains("\"//third-party/local:esbuild\""), "{buck}");
}
