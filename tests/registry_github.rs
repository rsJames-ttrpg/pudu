//! A pinned GitHub fixup registry end to end, against a mock of GitHub's
//! codeload host. Only `pudu vendor` fetches; every other command reads the
//! committed snapshot and must make no request. The npm table's rows carry
//! over from the fixture, so the only requests are the registry's.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use httpmock::prelude::*;

const SHA: &str = "1234567890abcdef1234567890abcdef12345678";
const OTHER: &str = "abcdef1234567890abcdef1234567890abcdef12";
const VALUE: &str = "github.com/acme/pudu-fixups";

fn copy_dir(src: &Path, dst: &Path) {
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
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

/// Write `<dir>/fixups/<rel>`.
fn registry_file(dir: &Path, rel: &str, text: &str) {
    let p = dir.join("fixups").join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A registry directory with fixups for two packages the fixture uses and
/// one it does not.
fn good_registry(dir: &Path) {
    registry_file(dir, "ms/fixups.toml", "labels = [\"community-label\"]\n");
    registry_file(dir, "ms/files/marker.js", "module.exports = 1;\n");
    registry_file(dir, "debug/fixups.toml", "omit_deps = [\"ms\"]\n");
    registry_file(dir, "unrelated/fixups.toml", "labels = [\"x\"]\n");
}

/// The gzipped tarball GitHub serves for a commit: everything under
/// `<dir>/fixups/` below a `<repo>-<sha>/` top directory.
fn registry_tarball(dir: &Path, sha: &str) -> Vec<u8> {
    fn walk(ar: &mut tar::Builder<Vec<u8>>, dir: &Path, rel: &str) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap())
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = format!("{rel}/{}", e.file_name().to_string_lossy());
            if e.file_type().unwrap().is_dir() {
                ar.append_dir(&name, e.path()).unwrap();
                walk(ar, &e.path(), &name);
            } else {
                let body = std::fs::read(e.path()).unwrap();
                let mut h = tar::Header::new_gnu();
                h.set_size(body.len() as u64);
                h.set_mode(0o644);
                h.set_cksum();
                ar.append_data(&mut h, &name, &body[..]).unwrap();
            }
        }
    }
    let top = format!("pudu-fixups-{sha}");
    let mut ar = tar::Builder::new(Vec::new());
    ar.append_dir(&top, dir).unwrap();
    walk(&mut ar, &dir.join("fixups"), &format!("{top}/fixups"));
    let tar_bytes = ar.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, &tar_bytes).unwrap();
    gz.finish().unwrap()
}

/// A copy of the `01-pure-js` fixture whose `pudu.toml` names the GitHub
/// registry, pinned to `rev` when given.
fn project(_server: &MockServer, rev: Option<&str>) -> tempfile::TempDir {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/01-pure-js");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&src, tmp.path());
    let js = tmp.path().join("third-party/js");
    for f in ["BUCK", "pudu.bzl"] {
        let _ = std::fs::remove_file(js.join(f));
    }
    let _ = std::fs::remove_dir_all(js.join("config"));
    set_fixups(tmp.path(), Some(VALUE), rev);
    tmp
}

/// Rewrite the `[fixups]` table of `pudu.toml`.
fn set_fixups(root: &Path, registry: Option<&str>, rev: Option<&str>) {
    let path = root.join("pudu.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut out: String = text
        .lines()
        .take_while(|l| !l.starts_with("[fixups]"))
        .map(|l| format!("{l}\n"))
        .collect();
    out.push_str("\n[fixups]\n");
    if let Some(r) = registry {
        out.push_str(&format!("registry = \"{r}\"\n"));
    }
    if let Some(r) = rev {
        out.push_str(&format!("registry_rev = \"{r}\"\n"));
    }
    std::fs::write(path, out).unwrap();
}

fn pudu(dir: &Path, server: &MockServer, cache: &Path) -> assert_cmd::Command {
    let mut c = common::pudu(dir);
    c.env("PUDU_GITHUB_API_URL", server.base_url())
        .env("PUDU_GITHUB_CODELOAD_URL", server.base_url())
        .env("PUDU_CACHE_DIR", cache);
    c
}

fn serve<'a>(server: &'a MockServer, sha: &str, body: Vec<u8>) -> httpmock::Mock<'a> {
    let path = format!("/acme/pudu-fixups/tar.gz/{sha}");
    server.mock(|when, then| {
        when.method(GET).path(path);
        then.status(200).body(body);
    })
}

fn run(
    dir: &Path,
    server: &MockServer,
    cache: &Path,
    args: &[&str],
) -> (Option<i32>, String, String) {
    let out = pudu(dir, server, cache).args(args).output().unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// Run each of `commands` against a server that answers every request, and
/// assert none arrived. `want` is the exit code each is expected to give.
fn assert_no_requests(dir: &Path, cache: &Path, commands: &[(&[&str], i32)]) {
    let silent = MockServer::start();
    let any = silent.mock(|when, then| {
        when.any_request();
        then.status(500);
    });
    for (args, want) in commands {
        let (code, _, err) = run(dir, &silent, cache, args);
        assert_eq!(code, Some(*want), "{args:?}: {err}");
    }
    any.assert_calls(0);
}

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

fn snapshot_dir(root: &Path) -> PathBuf {
    root.join("third-party/js/community-fixups")
}

struct Setup {
    server: MockServer,
    registry: tempfile::TempDir,
    cache: tempfile::TempDir,
}

fn setup() -> Setup {
    let registry = tempfile::tempdir().unwrap();
    good_registry(registry.path());
    Setup {
        server: MockServer::start(),
        registry,
        cache: tempfile::tempdir().unwrap(),
    }
}

#[test]
fn vendor_snapshots_a_pinned_github_registry_like_a_file_registry() {
    let s = setup();
    let hits = serve(&s.server, SHA, registry_tarball(s.registry.path(), SHA));
    let gh = project(&s.server, Some(SHA));
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(hits.calls(), 1);

    // The same registry over `file://`.
    let file = project(&s.server, None);
    set_fixups(
        file.path(),
        Some(&format!("file://{}", s.registry.path().display())),
        None,
    );
    let (code, _, err) = run(file.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(0), "{err}");

    let a = tree(&snapshot_dir(gh.path()));
    let b = tree(&snapshot_dir(file.path()));
    let strip = |m: &str| -> String {
        m.lines()
            .filter(|l| !l.starts_with("registry = ") && !l.starts_with("rev = "))
            .map(|l| format!("{l}\n"))
            .collect()
    };
    let names: Vec<_> = a.keys().cloned().collect();
    assert_eq!(names, b.keys().cloned().collect::<Vec<_>>());
    for (name, text) in &a {
        if name == "snapshot.toml" {
            assert_eq!(strip(text), strip(&b[name]));
        } else {
            assert_eq!(text, &b[name], "{name}");
        }
    }
    assert!(a["snapshot.toml"].contains(&format!("registry = \"{VALUE}\"\n")));
    assert!(a["snapshot.toml"].contains(&format!("rev = \"{SHA}\"\n")));
    assert!(!b["snapshot.toml"].contains("rev = "));

    // A second vendor reads the cache.
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(hits.calls(), 1);
}

#[test]
fn no_network_passes_warm_and_names_the_cache_when_cold() {
    let s = setup();
    let hits = serve(&s.server, SHA, registry_tarball(s.registry.path(), SHA));
    let gh = project(&s.server, Some(SHA));

    let (code, _, err) = run(
        gh.path(),
        &s.server,
        s.cache.path(),
        &["vendor", "--no-network"],
    );
    assert_eq!(code, Some(3), "{err}");
    assert!(err.contains(SHA), "{err}");
    assert!(err.contains(&s.cache.path().display().to_string()), "{err}");
    assert!(!snapshot_dir(gh.path()).exists());
    assert_eq!(hits.calls(), 0);

    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(0), "{err}");
    std::fs::remove_dir_all(snapshot_dir(gh.path())).unwrap();
    let (code, _, err) = run(
        gh.path(),
        &s.server,
        s.cache.path(),
        &["vendor", "--no-network"],
    );
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(hits.calls(), 1);
    assert!(snapshot_dir(gh.path()).join("ms/fixups.toml").is_file());
}

#[test]
fn an_unpinned_registry_blocks_everything_but_config_check() {
    let s = setup();
    let gh = project(&s.server, None);
    for args in [
        &["vendor"][..],
        &["vendor", "--check"],
        &["buckify"],
        &["buckify", "--check"],
    ] {
        let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), args);
        assert_eq!(code, Some(3), "{args:?}: {err}");
        assert!(err.contains("pudu fixups update"), "{args:?}: {err}");
    }
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["config", "check"]);
    assert_eq!(code, Some(0), "{err}");
    assert!(err.contains("pudu fixups update"), "{err}");
}

#[test]
fn repinning_makes_the_offline_commands_stale_without_a_request() {
    let s = setup();
    let hits = serve(&s.server, SHA, registry_tarball(s.registry.path(), SHA));
    let gh = project(&s.server, Some(SHA));
    for args in [&["vendor"][..], &["buckify"]] {
        let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), args);
        assert_eq!(code, Some(0), "{args:?}: {err}");
    }
    assert_eq!(hits.calls(), 1);

    set_fixups(gh.path(), Some(VALUE), Some(OTHER));
    for args in [
        &["buckify"][..],
        &["buckify", "--check"],
        &["vendor", "--check"],
    ] {
        let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), args);
        assert_eq!(code, Some(5), "{args:?}: {err}");
        assert!(
            err.contains(&format!(
                "the snapshot was taken at `{SHA}`, but pudu.toml pins `{OTHER}`"
            )),
            "{args:?}: {err}"
        );
    }
    assert_eq!(hits.calls(), 1);

    // No command that reads the snapshot makes a request of any kind.
    assert_no_requests(
        gh.path(),
        s.cache.path(),
        &[
            (&["buckify"], 5),
            (&["buckify", "--check"], 5),
            (&["vendor", "--check"], 5),
            (&["fixups", "show", "ms"], 0),
            (&["config", "check"], 0),
        ],
    );
}

#[test]
fn an_invalid_registry_fixup_names_the_commit_not_the_cache() {
    let s = setup();
    registry_file(
        s.registry.path(),
        "ms/fixups.toml",
        "visibility = [\"PUBLIC\"]\n",
    );
    serve(&s.server, SHA, registry_tarball(s.registry.path(), SHA));
    let gh = project(&s.server, Some(SHA));
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(3), "{err}");
    assert!(
        err.contains(&format!("{VALUE}@{}/fixups/", &SHA[..7])),
        "{err}"
    );
    assert!(
        !err.contains(&s.cache.path().display().to_string()),
        "{err}"
    );
    assert!(!err.contains(".pudu-community-"), "{err}");
    assert!(!snapshot_dir(gh.path()).exists());
}

#[test]
fn a_missing_archive_exits_1_with_the_not_found_text() {
    let s = setup();
    // No mock: httpmock answers 404.
    let gh = project(&s.server, Some(SHA));
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("was not found"), "{err}");
}

#[test]
fn fixups_show_reads_the_snapshot_with_no_request() {
    let s = setup();
    let hits = serve(&s.server, SHA, registry_tarball(s.registry.path(), SHA));
    let gh = project(&s.server, Some(SHA));
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(0), "{err}");
    let (code, out, err) = run(
        gh.path(),
        &s.server,
        s.cache.path(),
        &["fixups", "show", "ms"],
    );
    assert_eq!(code, Some(0), "{err}");
    // `community-label` comes only from the registry's `ms/fixups.toml`.
    assert!(out.contains("community-label"), "{out}");
    assert_eq!(hits.calls(), 1);
    assert_no_requests(
        gh.path(),
        s.cache.path(),
        &[(&["fixups", "show", "ms"], 0), (&["vendor", "--check"], 0)],
    );
}

#[test]
fn fixups_show_and_vendor_check_work_offline_from_an_unpinned_snapshot_or_manifest() {
    let s = setup();
    serve(&s.server, SHA, registry_tarball(s.registry.path(), SHA));
    let gh = project(&s.server, Some(SHA));
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(0), "{err}");

    // `vendor --check` passes offline while the manifest `rev` matches the pin.
    assert_no_requests(gh.path(), s.cache.path(), &[(&["vendor", "--check"], 0)]);

    // `fixups show` reads the snapshot even when `pudu.toml` has no pin.
    set_fixups(gh.path(), Some(VALUE), None);
    assert_no_requests(gh.path(), s.cache.path(), &[(&["fixups", "show", "ms"], 0)]);
    let (code, out, err) = run(
        gh.path(),
        &s.server,
        s.cache.path(),
        &["fixups", "show", "ms"],
    );
    assert_eq!(code, Some(0), "{err}");
    assert!(out.contains("community-label"), "{out}");
}

// --- `pudu fixups update` ------------------------------------------------

/// `GET /repos/acme/pudu-fixups/commits/<rev>` answers `sha`.
fn resolve_mock<'a>(server: &'a MockServer, rev: &str, sha: &str) -> httpmock::Mock<'a> {
    let path = format!("/repos/acme/pudu-fixups/commits/{rev}");
    server.mock(|when, then| {
        when.method(GET).path(path);
        then.status(200).body(sha);
    })
}

/// The registry at `OTHER`: `ms` changed, `debug` gone, `left-pad` and two
/// packages outside the lockfile added.
fn newer_registry(dir: &Path) {
    registry_file(
        dir,
        "ms/fixups.toml",
        "labels = [\"community\", \"new\"]\noverlay = \"files\"\n",
    );
    registry_file(dir, "ms/files/new.js", "module.exports = 2;\n");
    registry_file(dir, "left-pad/fixups.toml", "labels = [\"y\"]\n");
    registry_file(dir, "unrelated/fixups.toml", "labels = [\"x\"]\n");
    registry_file(dir, "another/fixups.toml", "labels = [\"z\"]\n");
}

/// Both commits served, `HEAD` at `OTHER` and `v1` at `SHA`.
fn two_commits(s: &Setup) -> tempfile::TempDir {
    // An overlay, so the snapshot carries a file besides `fixups.toml`.
    registry_file(
        s.registry.path(),
        "ms/fixups.toml",
        "labels = [\"community\"]\noverlay = \"files\"\n",
    );
    serve(&s.server, SHA, registry_tarball(s.registry.path(), SHA));
    let newer = tempfile::tempdir().unwrap();
    newer_registry(newer.path());
    serve(&s.server, OTHER, registry_tarball(newer.path(), OTHER));
    resolve_mock(&s.server, "HEAD", OTHER);
    resolve_mock(&s.server, "v1", SHA);
    newer
}

fn pin_line(sha: &str) -> String {
    format!("registry_rev = \"{sha}\"\n")
}

#[test]
fn update_from_unpinned_pins_and_prints_the_diff() {
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, None);
    let before = std::fs::read_to_string(gh.path().join("pudu.toml")).unwrap();

    let (code, out, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups", "update"]);
    assert_eq!(code, Some(0), "{err}");
    assert!(!err.contains("not pinned"), "{err}");
    assert_eq!(
        out,
        "github.com/acme/pudu-fixups: (unpinned) -> abcdef1\n  \
         added    left-pad\n  \
         added    ms\n\
         registry fixups: 0 -> 4\n"
    );
    let after = std::fs::read_to_string(gh.path().join("pudu.toml")).unwrap();
    assert_eq!(after, format!("{before}{}", pin_line(OTHER)));

    // What `update` installed is what `buckify` accepts.
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["buckify"]);
    assert_eq!(code, Some(0), "{err}");
    let (code, _, err) = run(
        gh.path(),
        &s.server,
        s.cache.path(),
        &["buckify", "--check"],
    );
    assert_eq!(code, Some(0), "{err}");
}

#[test]
fn update_to_a_newer_commit_shows_added_changed_and_removed() {
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, Some(SHA));
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(0), "{err}");

    let (code, out, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups", "update"]);
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(
        out,
        "github.com/acme/pudu-fixups: 1234567 -> abcdef1\n  \
         added    left-pad\n  \
         changed  ms\n             \
         files/marker.js (removed)\n             \
         files/new.js (added)\n             \
         fixups.toml\n  \
         removed  debug\n\
         registry fixups: 3 -> 4\n"
    );
    let toml = std::fs::read_to_string(gh.path().join("pudu.toml")).unwrap();
    assert!(toml.ends_with(&pin_line(OTHER)), "{toml}");
    assert!(!toml.contains(SHA), "{toml}");
}

#[test]
fn update_with_rev_pins_the_commit_the_tag_names() {
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, None);
    let (code, out, err) = run(
        gh.path(),
        &s.server,
        s.cache.path(),
        &["fixups", "update", "--rev", "v1"],
    );
    assert_eq!(code, Some(0), "{err}");
    assert!(out.starts_with("github.com/acme/pudu-fixups: (unpinned) -> 1234567\n"));
    let toml = std::fs::read_to_string(gh.path().join("pudu.toml")).unwrap();
    assert!(toml.ends_with(&pin_line(SHA)), "{toml}");
}

#[test]
fn update_at_the_current_commit_changes_nothing() {
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, None);
    let (code, _, err) = run(
        gh.path(),
        &s.server,
        s.cache.path(),
        &["fixups", "update", "--rev", "v1"],
    );
    assert_eq!(code, Some(0), "{err}");
    let before = tree(gh.path());

    let (code, out, err) = run(
        gh.path(),
        &s.server,
        s.cache.path(),
        &["fixups", "update", "--rev", "v1"],
    );
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(out, format!("{VALUE} is already at {SHA}\n"));
    assert_eq!(tree(gh.path()), before);
}

#[test]
fn update_retakes_a_stale_snapshot_at_the_current_pin() {
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, Some(SHA));
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(0), "{err}");
    std::fs::remove_dir_all(snapshot_dir(gh.path()).join("ms")).unwrap();

    let (code, out, err) = run(
        gh.path(),
        &s.server,
        s.cache.path(),
        &["fixups", "update", "--rev", SHA],
    );
    assert_eq!(code, Some(0), "{err}");
    assert!(
        out.starts_with("github.com/acme/pudu-fixups: 1234567 -> 1234567\n"),
        "{out}"
    );
    assert!(snapshot_dir(gh.path()).join("ms/fixups.toml").is_file());
}

#[test]
fn update_to_an_invalid_registry_commit_changes_nothing() {
    let s = setup();
    serve(&s.server, SHA, registry_tarball(s.registry.path(), SHA));
    let bad = tempfile::tempdir().unwrap();
    good_registry(bad.path());
    registry_file(bad.path(), "ms/fixups.toml", "visibility = [\"PUBLIC\"]\n");
    serve(&s.server, OTHER, registry_tarball(bad.path(), OTHER));
    resolve_mock(&s.server, "HEAD", OTHER);

    let gh = project(&s.server, Some(SHA));
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(0), "{err}");
    let before = tree(gh.path());

    let (code, out, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups", "update"]);
    assert_eq!(code, Some(3), "{err}");
    assert_eq!(out, "");
    assert_eq!(tree(gh.path()), before);
}

#[test]
fn a_tag_in_pudu_toml_does_not_stop_update() {
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, Some("v1"));
    // The other commands refuse it...
    let (code, _, _) = run(gh.path(), &s.server, s.cache.path(), &["config", "check"]);
    assert_eq!(code, Some(3));
    // ... and `update` replaces it.
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups", "update"]);
    assert_eq!(code, Some(0), "{err}");
    let toml = std::fs::read_to_string(gh.path().join("pudu.toml")).unwrap();
    assert!(toml.ends_with(&pin_line(OTHER)), "{toml}");
    assert!(!toml.contains("\"v1\""), "{toml}");
}

#[test]
fn update_needs_a_github_registry() {
    let s = setup();
    let gh = project(&s.server, None);
    set_fixups(gh.path(), None, None);
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups", "update"]);
    assert_eq!(code, Some(3), "{err}");
    assert!(
        err.contains("needs a GitHub registry") && err.contains("is `none`"),
        "{err}"
    );
    assert!(err.contains("github.com/<owner>/<repo>"), "{err}");

    set_fixups(
        gh.path(),
        Some(&format!("file://{}", s.registry.path().display())),
        None,
    );
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups", "update"]);
    assert_eq!(code, Some(3), "{err}");
    let flat = err.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("a local registry is read directly by `pudu vendor`"),
        "{err}"
    );
}

#[test]
fn update_with_no_network_needs_the_commit_cached_and_a_hash() {
    let s = setup();
    let _newer = two_commits(&s);
    // Warm the cache with the newer commit.
    let warm = project(&s.server, None);
    let (code, _, err) = run(
        warm.path(),
        &s.server,
        s.cache.path(),
        &["fixups", "update"],
    );
    assert_eq!(code, Some(0), "{err}");

    let cold = project(&s.server, None);
    let (code, out, err) = run(
        cold.path(),
        &s.server,
        s.cache.path(),
        &["--no-network", "fixups", "update", "--rev", OTHER],
    );
    assert_eq!(code, Some(0), "{err}");
    assert!(out.contains("(unpinned) -> abcdef1"), "{out}");

    let again = project(&s.server, None);
    let (code, _, err) = run(
        again.path(),
        &s.server,
        s.cache.path(),
        &["--no-network", "fixups", "update", "--rev", "main"],
    );
    assert_eq!(code, Some(3), "{err}");
    assert!(
        !std::fs::read_to_string(again.path().join("pudu.toml"))
            .unwrap()
            .contains("registry_rev")
    );
}

#[test]
fn fixups_alone_is_a_usage_error_that_prints_the_subcommands() {
    let s = setup();
    let gh = project(&s.server, None);
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups"]);
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("show") && err.contains("update"), "{err}");
    assert!(!err.contains("not implemented"), "{err}");
}

/// Rewrite `pudu.toml` with `root_keys` after the fixture's root keys and
/// `tables` between its platforms and its `[registry]` table.
fn write_toml(root: &Path, root_keys: &str, tables: &str) {
    let path = root.join("pudu.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let head = text.split("[fixups]").next().unwrap();
    let (keys, rest) = head.split_once("\n[platforms").unwrap();
    let rest = rest.split("[registry]").next().unwrap();
    let out = format!(
        "{keys}{root_keys}\n[platforms{rest}{tables}\n[registry]\ndefault = \"https://registry.npmjs.org\"\n"
    );
    std::fs::write(path, out).unwrap();
}

#[test]
fn update_changes_only_the_pin_line_of_a_commented_pudu_toml() {
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, None);
    let registry_line = format!("registry = \"{VALUE}\"\n");
    write_toml(
        gh.path(),
        "",
        &format!(
            "# about fixups\n[fixups]   # trailing\n# inside the table\n{registry_line}# registry_rev = \"abc\"\n\n# between\n"
        ),
    );
    // `[registry]`, which the fixture has, is the table after `[fixups]`.
    let before = std::fs::read_to_string(gh.path().join("pudu.toml")).unwrap();
    assert!(before.contains("[registry]"), "{before}");

    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups", "update"]);
    assert_eq!(code, Some(0), "{err}");
    let after = std::fs::read_to_string(gh.path().join("pudu.toml")).unwrap();
    assert_eq!(
        after,
        before.replacen(
            &registry_line,
            &format!("{registry_line}{}", pin_line(OTHER)),
            1
        )
    );
}

#[test]
fn update_supports_an_inline_fixups_table() {
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, None);
    write_toml(
        gh.path(),
        &format!("fixups = {{ registry = \"{VALUE}\" }}\n"),
        "",
    );
    let (code, out, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups", "update"]);
    assert_eq!(code, Some(0), "{err}");
    assert!(out.contains("(unpinned) -> abcdef1"), "{out}");
    let toml = std::fs::read_to_string(gh.path().join("pudu.toml")).unwrap();
    assert!(
        toml.contains(&format!(
            "fixups = {{ registry = \"{VALUE}\", registry_rev = \"{OTHER}\" }}\n"
        )),
        "{toml}"
    );
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["buckify"]);
    assert_eq!(code, Some(0), "{err}");
    let (code, _, err) = run(
        gh.path(),
        &s.server,
        s.cache.path(),
        &["buckify", "--check"],
    );
    assert_eq!(code, Some(0), "{err}");
}

#[test]
fn update_keeps_crlf_line_endings_in_pudu_toml() {
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, None);
    let path = gh.path().join("pudu.toml");
    let crlf = std::fs::read_to_string(&path)
        .unwrap()
        .replace('\n', "\r\n");
    std::fs::write(&path, &crlf).unwrap();
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups", "update"]);
    assert_eq!(code, Some(0), "{err}");
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(after, format!("{crlf}registry_rev = \"{OTHER}\"\r\n"));
}

#[test]
fn a_failure_in_the_vendor_body_leaves_everything_as_it_was() {
    let s = setup();
    serve(&s.server, SHA, registry_tarball(s.registry.path(), SHA));
    // `HEAD` is `OTHER`, whose archive the server does not have (404).
    resolve_mock(&s.server, "HEAD", OTHER);
    let gh = project(&s.server, Some(SHA));
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(0), "{err}");
    let before = tree(gh.path());
    assert!(before.contains_key("pudu.toml"));
    assert!(before.contains_key("third-party/js/packages.toml"));
    assert!(before.contains_key("third-party/js/community-fixups/snapshot.toml"));

    let (code, out, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups", "update"]);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("was not found"), "{err}");
    assert_eq!(out, "");
    assert_eq!(tree(gh.path()), before);
}

#[cfg(unix)]
#[test]
fn a_symlinked_pudu_toml_stays_a_link() {
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, None);
    let link = gh.path().join("pudu.toml");
    let real = gh.path().join("real/pudu.toml");
    std::fs::create_dir(gh.path().join("real")).unwrap();
    std::fs::rename(&link, &real).unwrap();
    std::os::unix::fs::symlink("real/pudu.toml", &link).unwrap();

    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["fixups", "update"]);
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(
        std::fs::read_link(&link).unwrap(),
        Path::new("real/pudu.toml")
    );
    let text = std::fs::read_to_string(&real).unwrap();
    assert!(text.contains(&pin_line(OTHER)), "{text}");
}

#[cfg(unix)]
#[test]
fn a_pin_that_cannot_be_written_names_the_commit_and_the_line_to_add() {
    use std::os::unix::fs::PermissionsExt as _;
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, None);
    // Nothing else in the project root is written, so a read-only root
    // fails only the pin.
    let root = gh.path();
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o555)).unwrap();
    let restore = |m| std::fs::set_permissions(root, std::fs::Permissions::from_mode(m)).unwrap();
    if std::fs::File::create(root.join(".probe")).is_ok() {
        // Running as root: permissions do not apply.
        restore(0o755);
        return;
    }
    let before = std::fs::read_to_string(root.join("pudu.toml")).unwrap();
    let (code, _, err) = run(root, &s.server, s.cache.path(), &["fixups", "update"]);
    restore(0o755);
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains(OTHER), "{err}");
    assert!(
        err.contains(&format!("registry_rev = \"{OTHER}\"")),
        "{err}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("pudu.toml")).unwrap(),
        before
    );
    // The snapshot is at the new commit, which the message says.
    let manifest = std::fs::read_to_string(snapshot_dir(root).join("snapshot.toml")).unwrap();
    assert!(manifest.contains(OTHER), "{manifest}");
}

#[cfg(unix)]
#[test]
fn a_failed_report_write_still_leaves_the_pin_written() {
    let s = setup();
    let _newer = two_commits(&s);
    let gh = project(&s.server, Some(SHA));
    let (code, _, err) = run(gh.path(), &s.server, s.cache.path(), &["vendor"]);
    assert_eq!(code, Some(0), "{err}");
    let Ok(full) = std::fs::OpenOptions::new().write(true).open("/dev/full") else {
        return;
    };
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_pudu"))
        .current_dir(gh.path())
        .env("PUDU_GITHUB_API_URL", s.server.base_url())
        .env("PUDU_GITHUB_CODELOAD_URL", s.server.base_url())
        .env("PUDU_CACHE_DIR", s.cache.path())
        .args(["fixups", "update"])
        .stdout(full)
        .output()
        .unwrap();
    // An error, not a panic (101).
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let toml = std::fs::read_to_string(gh.path().join("pudu.toml")).unwrap();
    let manifest = std::fs::read_to_string(snapshot_dir(gh.path()).join("snapshot.toml")).unwrap();
    assert!(toml.contains(&pin_line(OTHER)), "{toml}");
    assert!(manifest.contains(OTHER), "{manifest}");
}
