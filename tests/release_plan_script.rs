//! `.github/scripts/release-plan.sh`, the release workflow's `plan` step: it
//! decides from the triggering event what kind of release a run makes, which
//! version the binary must report, and refuses a version tag that does not
//! match `Cargo.toml` or is not on `main`. Run here as the workflow runs it,
//! with `bash` and its inputs in the environment.
//!
//! Bash is required. A missing `bash` binary fails these tests rather than
//! skipping them.

#![cfg(unix)]

use std::path::Path;
use std::process::Output;

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

/// Runs the script with only the given inputs set (plus `PATH`), so a value
/// leaking in from the caller's environment cannot change the outcome.
fn plan(inputs: &[(&str, &str)]) -> Output {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/scripts/release-plan.sh");
    let mut cmd = std::process::Command::new("bash");
    cmd.arg(&script).env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        cmd.env("PATH", path);
    }
    cmd.envs(inputs.iter().copied());
    cmd.output()
        .expect("bash must be installed to run the release-plan.sh tests")
}

fn tag(name: &str, on_main: &str) -> Output {
    plan(&[
        ("EVENT_NAME", "push"),
        ("REF_TYPE", "tag"),
        ("REF_NAME", name),
        ("SHA", SHA),
        ("CARGO_VERSION", "0.1.0"),
        ("ON_MAIN", on_main),
    ])
}

fn assert_plans(output: &Output, expected: &str) {
    assert!(
        output.status.success(),
        "release-plan.sh failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
}

/// A refusal prints nothing on stdout and one line on stderr naming the tag,
/// so the failed run says which tag it turned away.
fn assert_refused(output: &Output, tag_name: &str) {
    assert!(
        !output.status.success(),
        "release-plan.sh should have refused, but printed:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "",
        "a refused plan must print nothing for $GITHUB_OUTPUT"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr.trim_end().lines().count(),
        1,
        "the refusal must be a one-line reason, got:\n{stderr}"
    );
    assert!(
        stderr.contains(tag_name),
        "the refusal must name the tag {tag_name}, got:\n{stderr}"
    );
}

#[test]
fn a_matching_tag_on_main_plans_a_tagged_release() {
    assert_plans(
        &tag("v0.1.0", "true"),
        "kind=tag\nexpected_version=0.1.0\nbuild_version=\nrelease_tag=v0.1.0\n",
    );
}

#[test]
fn a_push_to_main_plans_a_rolling_build() {
    let output = plan(&[
        ("EVENT_NAME", "push"),
        ("REF_TYPE", "branch"),
        ("REF_NAME", "main"),
        ("SHA", SHA),
        ("CARGO_VERSION", "0.1.0"),
        ("ON_MAIN", "true"),
    ]);
    assert_plans(
        &output,
        "kind=main\nexpected_version=0.1.0+main.0123456\n\
         build_version=0.1.0+main.0123456\nrelease_tag=main-latest\n",
    );
}

#[test]
fn a_pull_request_plans_a_build_that_publishes_nothing() {
    let output = plan(&[
        ("EVENT_NAME", "pull_request"),
        ("REF_TYPE", "branch"),
        ("REF_NAME", "15/merge"),
        ("SHA", SHA),
        ("CARGO_VERSION", "0.1.0"),
        ("ON_MAIN", "false"),
    ]);
    assert_plans(
        &output,
        "kind=pr\nexpected_version=0.1.0+pr.0123456\n\
         build_version=0.1.0+pr.0123456\nrelease_tag=\n",
    );
}

#[test]
fn a_tag_that_does_not_match_the_cargo_version_is_refused() {
    assert_refused(&tag("v0.2.0", "true"), "v0.2.0");
    assert_refused(&tag("v0.1.0-rc1", "true"), "v0.1.0-rc1");
}

#[test]
fn a_tag_off_main_is_refused() {
    assert_refused(&tag("v0.1.0", "false"), "v0.1.0");
}

#[test]
fn a_tag_without_the_v_prefix_is_refused() {
    assert_refused(&tag("0.1.0", "true"), "0.1.0");
}
