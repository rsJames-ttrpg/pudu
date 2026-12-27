//! `pudu buckify` end to end, against a mock registry.
//!
//! Hermetic: tarballs are built in-process, so the space-rooted `@types`
//! case is exercised with no network and no dependence on the buck2 job.

mod common;

use std::io::Write as _;

use httpmock::prelude::*;

/// A gzipped tar whose entries all nest under `root`.
///
/// `root` is a parameter because the whole point of spec §1.1 is that it is
/// not always `package`: `@types/node` unpacks to `node v22.20`, and that
/// space is what broke `strip_prefix`.
fn tarball_rooted(root: &str, files: &[(&str, &str)]) -> Vec<u8> {
    let mut ar = tar::Builder::new(Vec::new());
    for (path, body) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        ar.append_data(&mut h, format!("{root}/{path}"), body.as_bytes())
            .unwrap();
    }
    let bytes = ar.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&bytes).unwrap();
    gz.finish().unwrap()
}

/// `\x20` in the lockfile literals below is a literal space: a `\` at the end
/// of a Rust string line strips the newline *and* the next line's leading
/// whitespace, and YAML indentation is load-bearing.
fn integrity_of(bytes: &[u8]) -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha512};
    let mut h = Sha512::new();
    h.update(bytes);
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(h.finalize())
    )
}

/// The fixtures' `pudu.toml`: two platforms, and `registry` as the default
/// registry.
fn pudu_toml(registry: &str) -> String {
    format!(
        "lockfile_path = \"pnpm-lock.yaml\"\n\
         third_party_dir = \"third-party/js\"\n\n\
         [platforms.linux-x64-gnu]\n\
         os = \"linux\"\ncpu = \"x64\"\nlibc = \"glibc\"\n\n\
         [platforms.darwin-arm64]\n\
         os = \"darwin\"\ncpu = \"arm64\"\n\n\
         [registry]\ndefault = \"{registry}\"\n"
    )
}

/// [`pudu_toml`] plus `tool`, the one fixture package with a lifecycle
/// script, acknowledged in `[scripts] allow`.
fn pudu_toml_allowing_tool(registry: &str) -> String {
    format!("{}\n[scripts]\nallow = [\"tool\"]\n", pudu_toml(registry))
}

struct Fixture {
    dir: tempfile::TempDir,
    cache: tempfile::TempDir,
    server: MockServer,
    /// `name@version` → integrity, for each package [`Fixture::serve`] put
    /// on the mock registry.
    integrities: std::collections::BTreeMap<String, String>,
}

impl Fixture {
    /// A project depending on four packages: `left-pad@1.3.0` (root
    /// `package`, no bin), `tool@2.0.0` (root `package`, bin `cli.js`),
    /// `@types/node@22.20.0` (root `node v22.20`, the space case) and
    /// `mac-only@3.0.0` (`os: [darwin]`, surviving only on the second
    /// configured platform). The lockfile also holds `orphan@1.0.0`, which
    /// nothing depends on: `vendor` fetches it, but no tree places it.
    fn new() -> Self {
        let server = MockServer::start();
        let plain = tarball_rooted("package", &[("package.json", r#"{"name":"left-pad"}"#)]);
        let tool = tarball_rooted(
            "package",
            &[
                (
                    "package.json",
                    r#"{"name":"tool","bin":"cli.js","scripts":{"install":"node x"}}"#,
                ),
                ("cli.js", "#!/usr/bin/env node\n"),
            ],
        );
        let types_node = tarball_rooted(
            "node v22.20",
            &[("package.json", r#"{"name":"@types/node"}"#)],
        );
        // `os: [darwin]`, so S2 prunes it away on `linux-x64-gnu` and it
        // survives only because a second platform is configured.
        let mac = tarball_rooted("package", &[("package.json", r#"{"name":"mac-only"}"#)]);
        let orphan = tarball_rooted("package", &[("package.json", r#"{"name":"orphan"}"#)]);

        server.mock(|when, then| {
            when.method(GET).path("/left-pad/-/left-pad-1.3.0.tgz");
            then.status(200).body(plain.clone());
        });
        server.mock(|when, then| {
            when.method(GET).path("/tool/-/tool-2.0.0.tgz");
            then.status(200).body(tool.clone());
        });
        server.mock(|when, then| {
            when.method(GET).path("/@types/node/-/node-22.20.0.tgz");
            then.status(200).body(types_node.clone());
        });
        server.mock(|when, then| {
            when.method(GET).path("/mac-only/-/mac-only-3.0.0.tgz");
            then.status(200).body(mac.clone());
        });
        server.mock(|when, then| {
            when.method(GET).path("/orphan/-/orphan-1.0.0.tgz");
            then.status(200).body(orphan.clone());
        });

        let dir = tempfile::tempdir().unwrap();
        // Two platforms, deliberately — mirrors tests/vendor.rs: mac-only
        // must survive into BUCK even though it is pruned on the first
        // platform, since an http_archive does not vary by platform.
        std::fs::write(
            dir.path().join("pudu.toml"),
            pudu_toml_allowing_tool(&server.base_url()),
        )
        .unwrap();

        let lock = format!(
            "lockfileVersion: '9.0'\n\n\
             importers:\n\n  .:\n    dependencies:\n\
             \x20     left-pad:\n        specifier: 1.3.0\n        version: 1.3.0\n\
             \x20     tool:\n        specifier: 2.0.0\n        version: 2.0.0\n\
             \x20     '@types/node':\n        specifier: 22.20.0\n        version: 22.20.0\n\
             \x20   optionalDependencies:\n\
             \x20     mac-only:\n        specifier: 3.0.0\n        version: 3.0.0\n\n\
             packages:\n\n\
             \x20 left-pad@1.3.0:\n    resolution: {{integrity: {}}}\n\n\
             \x20 tool@2.0.0:\n    resolution: {{integrity: {}}}\n    hasBin: true\n\n\
             \x20 '@types/node@22.20.0':\n    resolution: {{integrity: {}}}\n\n\
             \x20 mac-only@3.0.0:\n    resolution: {{integrity: {}}}\n    os: [darwin]\n\n\
             \x20 orphan@1.0.0:\n    resolution: {{integrity: {}}}\n\n\
             snapshots:\n\n  left-pad@1.3.0: {{}}\n\n  tool@2.0.0: {{}}\n\n\
             \x20 '@types/node@22.20.0': {{}}\n\n\
             \x20 mac-only@3.0.0: {{}}\n\n\
             \x20 orphan@1.0.0: {{}}\n",
            integrity_of(&plain),
            integrity_of(&tool),
            integrity_of(&types_node),
            integrity_of(&mac),
            integrity_of(&orphan),
        );
        std::fs::write(dir.path().join("pnpm-lock.yaml"), lock).unwrap();

        Fixture {
            dir,
            cache: tempfile::tempdir().unwrap(),
            server,
            integrities: Default::default(),
        }
    }

    /// A project whose lockfile has no `packages:` section at all.
    fn empty_lockfile() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = "lockfile_path = \"pnpm-lock.yaml\"\n\
             third_party_dir = \"third-party/js\"\n\n\
             [platforms.linux-x64-gnu]\n\
             os = \"linux\"\ncpu = \"x64\"\nlibc = \"glibc\"\n\n\
             [platforms.darwin-arm64]\n\
             os = \"darwin\"\ncpu = \"arm64\"\n\n\
             [registry]\ndefault = \"https://registry.npmjs.org\"\n";
        std::fs::write(dir.path().join("pudu.toml"), config).unwrap();
        std::fs::write(
            dir.path().join("pnpm-lock.yaml"),
            "lockfileVersion: '9.0'\n",
        )
        .unwrap();
        Fixture {
            dir,
            cache: tempfile::tempdir().unwrap(),
            server: MockServer::start(),
            integrities: Default::default(),
        }
    }

    fn cmd(&self) -> assert_cmd::Command {
        let mut c = common::pudu(self.dir.path());
        c.env("PUDU_CACHE_DIR", self.cache.path());
        c
    }

    fn path(&self, rel: &str) -> std::path::PathBuf {
        self.dir.path().join("third-party/js").join(rel)
    }
    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path(rel)).unwrap()
    }
    /// All three generated files, for byte-comparison across runs.
    fn generated(&self) -> Vec<String> {
        ["BUCK", "pudu.bzl", "config/BUCK"]
            .iter()
            .map(|n| self.read(n))
            .collect()
    }
}

/// TD-S4-05: the temp-file-and-rename write path must give generated files
/// the same mode a plain `std::fs::write` would have produced, not
/// `tempfile`'s hardcoded `0600`. The expectation is computed at runtime
/// from a probe file in the same directory, so this passes under any
/// umask.
#[cfg(unix)]
#[test]
fn generated_files_get_the_umask_derived_mode_not_tempfiles_0600() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();

    let dir = f.dir.path().join("third-party/js");
    let probe = dir.join(".mode-probe-expected");
    std::fs::write(&probe, b"x").unwrap();
    let expected = std::fs::metadata(&probe).unwrap().permissions().mode() & 0o777;
    std::fs::remove_file(&probe).unwrap();

    for rel in ["packages.toml", "BUCK", "pudu.bzl", "config/BUCK"] {
        let mode = std::fs::metadata(f.path(rel)).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, expected,
            "{rel} should have the umask-derived mode {expected:o}, got {mode:o}"
        );
        // Only meaningful when the umask makes 0600 the *wrong* answer.
        // Under `umask 077` the correct mode IS 0600, and asserting
        // otherwise would fail on correct behaviour — which is the
        // hardcoded assumption computing `expected` at runtime exists to
        // avoid.
        if expected != 0o600 {
            assert_ne!(mode, 0o600, "{rel} must not be left at tempfile's 0600");
        }
    }
}

/// `[buck] node_toolchain` was accepted and validated but never reached the
/// output: every rule in `pudu.bzl` named `toolchains//:node` regardless.
#[test]
fn the_configured_node_toolchain_reaches_every_generated_rule() {
    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();
    let default = f.read("pudu.bzl");
    let rules = default
        .matches("attrs.toolchain_dep(default = \"toolchains//:node\")")
        .count();
    assert!(rules > 0);

    let toml = f.dir.path().join("pudu.toml");
    let config = std::fs::read_to_string(&toml).unwrap()
        + "\n[buck]\nnode_toolchain = \"//build/node:hermetic\"\n";
    std::fs::write(&toml, config).unwrap();
    f.cmd().arg("buckify").assert().success();

    let bzl = f.read("pudu.bzl");
    assert!(!bzl.contains("toolchains//:node"));
    assert_eq!(
        bzl.matches("attrs.toolchain_dep(default = \"//build/node:hermetic\")")
            .count(),
        rules
    );
}

/// Append a `[buck]` table to the fixture's `pudu.toml`.
fn with_buck_table(f: &Fixture, body: &str) {
    let toml = f.dir.path().join("pudu.toml");
    let config = std::fs::read_to_string(&toml).unwrap() + "\n[buck]\n" + body + "\n";
    std::fs::write(&toml, config).unwrap();
}

/// Every label pudu writes for its own package, in the three places it
/// writes one: the `load`, a tree's package labels, a `select()`'s platform
/// settings.
fn assert_labels_rooted_at(buck: &str, package: &str) {
    assert!(
        buck.contains(&format!("load(\"//{package}:pudu.bzl\"")),
        "{buck}"
    );
    assert!(
        buck.contains(&format!("\"//{package}:left-pad@1.3.0\"")),
        "{buck}"
    );
    assert!(
        buck.contains(&format!("\"//{package}/config:darwin-arm64\"")),
        "{buck}"
    );
    let stray = buck
        .lines()
        .filter(|l| l.contains("\"//") && !l.contains(&format!("\"//{package}")))
        .collect::<Vec<_>>();
    assert!(stray.is_empty(), "labels outside //{package}: {stray:#?}");
}

/// A `pudu.toml` below the Buck cell root: the files stay where they were,
/// and every label gains the path from the cell root.
#[test]
fn a_package_prefix_leads_every_emitted_label_and_moves_no_file() {
    let f = Fixture::new();
    with_buck_table(&f, "package_prefix = \"apps/web\"");
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();

    assert_labels_rooted_at(&f.read("BUCK"), "apps/web/third-party/js");
    assert!(!f.dir.path().join("apps").exists());
    f.cmd().args(["buckify", "--check"]).assert().success();
}

/// `buckify --check` compares against what this config would generate, so a
/// prefix added after the fact makes the files on disk stale.
#[test]
fn check_notices_a_package_prefix_the_files_were_not_generated_with() {
    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();
    with_buck_table(&f, "package_prefix = \"apps/web\"");
    f.cmd().args(["buckify", "--check"]).assert().failure();
}

/// With no `package_prefix`, the nearest `.buckconfig` at or above
/// `pudu.toml` is the cell root.
#[test]
fn the_package_prefix_is_detected_from_the_nearest_buckconfig() {
    let f = Fixture::new();
    let cell = tempfile::tempdir().unwrap();
    std::fs::write(cell.path().join(".buckconfig"), "[cells]\nroot = .\n").unwrap();
    let project = cell.path().join("apps/web");
    std::fs::create_dir_all(&project).unwrap();
    for file in ["pudu.toml", "pnpm-lock.yaml"] {
        std::fs::copy(f.dir.path().join(file), project.join(file)).unwrap();
    }
    let run = |args: &[&str]| {
        let mut c = common::pudu(&project);
        c.env("PUDU_CACHE_DIR", f.cache.path());
        c.args(args).assert().success();
    };
    run(&["vendor"]);
    run(&["buckify"]);
    let buck = std::fs::read_to_string(project.join("third-party/js/BUCK")).unwrap();
    assert_labels_rooted_at(&buck, "apps/web/third-party/js");

    // The explicit option wins, the empty string included: a directory that
    // is its own cell without a `.buckconfig` of its own says so this way.
    let toml = project.join("pudu.toml");
    let config = std::fs::read_to_string(&toml).unwrap() + "\n[buck]\npackage_prefix = \"\"\n";
    std::fs::write(&toml, config).unwrap();
    run(&["buckify"]);
    let buck = std::fs::read_to_string(project.join("third-party/js/BUCK")).unwrap();
    assert_labels_rooted_at(&buck, "third-party/js");
}

/// A `.buckconfig` beside `pudu.toml` is the ordinary single-cell layout:
/// no prefix.
#[test]
fn a_buckconfig_beside_pudu_toml_means_no_prefix() {
    let f = Fixture::new();
    std::fs::write(f.dir.path().join(".buckconfig"), "[cells]\nroot = .\n").unwrap();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();
    assert_labels_rooted_at(&f.read("BUCK"), "third-party/js");
}

#[test]
fn an_unusable_package_prefix_is_rejected_before_anything_is_written() {
    for bad in ["/abs", "../up", "./here", "trailing/"] {
        let f = Fixture::new();
        f.cmd().arg("vendor").assert().success();
        with_buck_table(&f, &format!("package_prefix = \"{bad}\""));
        let out = f.cmd().arg("buckify").output().unwrap();
        assert_eq!(out.status.code(), Some(3), "{bad}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("unusable_package_prefix"),
            "{bad}: {stderr}"
        );
        assert!(!f.path("pudu.bzl").exists(), "{bad}");
    }
}

/// Two trees that each load their own `toolchains.bzl` have two distinct
/// `NodeToolchainInfo` types; naming one shared file lets one toolchain
/// target serve both.
#[test]
fn a_shared_toolchain_bzl_is_what_pudu_bzl_loads_the_provider_from() {
    let f = Fixture::new();
    with_buck_table(&f, "toolchain_bzl = \"//build/node:toolchains.bzl\"");
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();

    let bzl = f.read("pudu.bzl");
    assert!(
        bzl.contains("load(\"//build/node:toolchains.bzl\", \"NodeToolchainInfo\")"),
        "{bzl}"
    );
    assert!(!bzl.contains("load(\":toolchains.bzl\""), "{bzl}");
}

#[test]
fn a_toolchain_bzl_that_is_not_a_bzl_label_is_rejected() {
    for bad in ["toolchains.bzl", "//build/node:node", "//build/node:.bzl"] {
        let f = Fixture::new();
        f.cmd().arg("vendor").assert().success();
        with_buck_table(&f, &format!("toolchain_bzl = \"{bad}\""));
        let out = f.cmd().arg("buckify").output().unwrap();
        assert_eq!(out.status.code(), Some(3), "{bad}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("bad_toolchain_bzl"), "{bad}: {stderr}");
    }
}

#[test]
fn buckify_writes_three_files_and_a_second_run_is_byte_identical() {
    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();

    let first = f.generated();
    f.cmd().arg("buckify").assert().success();
    assert_eq!(first, f.generated(), "buckify must be deterministic");
}

#[test]
fn a_space_rooted_package_needs_no_root_in_the_generated_buck() {
    // The extractor drops the first path component by position (spec §3.2),
    // so `node v22.20` is recorded in packages.toml but never reaches BUCK.
    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();

    assert!(
        f.read("packages.toml").contains("node v22.20"),
        "vendor still records the root"
    );
    let buck = f.read("BUCK");
    assert!(buck.contains(r#"name = "@types+node@22.20.0","#), "{buck}");
    assert!(!buck.contains("root ="), "{buck}");
    assert!(!buck.contains("node v22.20"), "{buck}");
    assert!(!buck.contains("[root]"), "{buck}");
    assert!(
        !f.read("pudu.bzl").contains("strip_prefix ="),
        "spec §1.1: strip_prefix reaches a shell unquoted"
    );
}

#[test]
fn a_package_surviving_on_only_one_platform_still_gets_a_target() {
    // The archive set is the union across platforms: an npm_package does not
    // vary by platform, and a macOS-only package must not vanish from a
    // buckify run on Linux. The darwin tree places mac-only and the linux
    // tree does not, so the root's tree is two targets behind an alias.
    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();
    let buck = f.read("BUCK");
    assert!(buck.contains(r#"name = "mac-only@3.0.0","#), "{buck}");

    let darwin = buck
        .find("name = \"root_node_modules--darwin-arm64\",")
        .unwrap_or_else(|| panic!("no darwin tree: {buck}"));
    let linux = buck
        .find("name = \"root_node_modules--linux-x64-gnu\",")
        .unwrap_or_else(|| panic!("no linux tree: {buck}"));
    assert!(buck[darwin..linux].contains("//third-party/js:mac-only@3.0.0"));
    let linux_tree = &buck[linux..];
    let linux_tree = &linux_tree[..linux_tree.find("\n)\n").unwrap()];
    assert!(!linux_tree.contains("mac-only"), "{linux_tree}");

    assert!(
        buck.contains(
            "\nalias(\n    name = \"root_node_modules\",\n    actual = select({\n        \
             \"//third-party/js/config:darwin-arm64\": \":root_node_modules--darwin-arm64\",\n        \
             \"//third-party/js/config:linux-x64-gnu\": \":root_node_modules--linux-x64-gnu\",\n    \
             }),\n    visibility = [\"PUBLIC\"],\n)\n"
        ),
        "{buck}"
    );
}

/// TD-S2-01: `packages.toml` is lockfile-wide, so it holds rows no tree
/// uses. They get no `npm_package`, and that is neither stale nor worth a
/// warning.
#[test]
fn a_vendored_package_no_tree_places_is_left_out_without_complaint() {
    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    assert!(f.read("packages.toml").contains("orphan@1.0.0"));

    let out = f.cmd().arg("buckify").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("orphan"), "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
    assert!(!f.read("BUCK").contains("orphan"));
    f.cmd().args(["buckify", "--check"]).assert().success();
}

/// The summary counts the `npm_package` targets in `BUCK`, not the rows of
/// `packages.toml`, which here includes the unplaced `orphan`.
#[test]
fn the_summary_counts_the_package_targets_emitted() {
    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();

    let count_in = |stderr: &[u8]| -> usize {
        let line = String::from_utf8_lossy(stderr).into_owned();
        let open = line
            .rfind('(')
            .unwrap_or_else(|| panic!("no count: {line}"));
        line[open + 1..]
            .split(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap_or_else(|_| panic!("no count: {line}"))
    };

    let out = f.cmd().arg("buckify").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let emitted = f.read("BUCK").matches("npm_package(").count();
    assert_eq!(count_in(&out.stderr), emitted);
    assert_ne!(
        f.read("packages.toml").matches("[packages.").count(),
        emitted,
        "the fixture must have a row no tree places"
    );

    let out = f.cmd().args(["buckify", "--check"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(count_in(&out.stderr), emitted);
}

/// An importer with no dependencies at all still gets both trees, each
/// placing nothing: the README promises every importer its two targets, and a
/// `node_run` in that package needs a tree to name.
#[test]
fn an_importer_with_no_dependencies_gets_both_trees_placing_nothing() {
    let f = Fixture::new();
    let lock_path = f.dir.path().join("pnpm-lock.yaml");
    let lock = std::fs::read_to_string(&lock_path).unwrap().replacen(
        "\npackages:\n",
        "\n  packages/lib: {}\n\npackages:\n",
        1,
    );
    std::fs::write(&lock_path, lock).unwrap();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();

    let buck = f.read("BUCK");
    for name in [
        "packages_lib_node_modules",
        "packages_lib_node_modules_prod",
    ] {
        let tree = tree_body(&buck, name);
        assert!(
            !tree.contains("copies") && !tree.contains("links"),
            "{name} must place no package: {tree}"
        );
    }
    f.cmd().args(["buckify", "--check"]).assert().success();
}

#[test]
fn buckify_check_is_stable_with_per_platform_trees() {
    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();
    assert!(f.read("BUCK").contains("select({"), "fixture must split");
    f.cmd().args(["buckify", "--check"]).assert().success();
}

#[test]
fn buckify_without_a_package_table_fails_before_writing_anything() {
    let f = Fixture::new();
    let out = f.cmd().arg("buckify").output().unwrap();
    assert_eq!(out.status.code(), Some(5));
    assert!(
        !f.path("BUCK").exists(),
        "no file may be written on failure"
    );
    assert!(!f.path("config/BUCK").exists());
}

#[test]
fn check_passes_on_fresh_output_and_fails_after_an_edit() {
    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();
    f.cmd().args(["buckify", "--check"]).assert().success();

    std::fs::write(f.path("BUCK"), "# hand-edited\n").unwrap();
    let out = f.cmd().args(["buckify", "--check"]).output().unwrap();
    assert_eq!(out.status.code(), Some(5));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&f.path("BUCK").display().to_string()),
        "the diagnostic must name the file that differs: {stderr}"
    );
}

#[test]
fn check_fails_when_a_generated_file_is_missing_entirely() {
    // A tree that has never been buckified must fail --check, not pass it.
    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();
    std::fs::remove_file(f.path("config/BUCK")).unwrap();
    let out = f.cmd().args(["buckify", "--check"]).output().unwrap();
    assert_eq!(out.status.code(), Some(5));
}

#[cfg(unix)]
#[test]
fn check_reports_an_unreadable_file_distinctly_from_stale() {
    // An unreadable file is not "differs" — "run `pudu buckify`" cannot fix
    // a permission problem, so it must surface as its own diagnostic naming
    // the path rather than being folded into `pudu::buckify::stale`.
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();

    let buck_path = f.path("BUCK");
    let mut perms = std::fs::metadata(&buck_path).unwrap().permissions();
    perms.set_mode(0o000);
    std::fs::set_permissions(&buck_path, perms.clone()).unwrap();

    let out = f.cmd().args(["buckify", "--check"]).output().unwrap();

    perms.set_mode(0o644);
    std::fs::set_permissions(&buck_path, perms).unwrap();

    // Root ignores file permission bits; skip the assertion under a root
    // test runner rather than failing spuriously.
    let is_root = std::process::Command::new("id")
        .arg("-u")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
        .unwrap_or(false);
    if is_root {
        return;
    }

    assert_eq!(out.status.code(), Some(1), "internal, not stale (5)");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("pudu::buckify::read_failed"), "{stderr}");
    assert!(
        stderr.contains(&buck_path.display().to_string()),
        "the diagnostic must name the unreadable path: {stderr}"
    );
}

#[test]
fn buckify_replaces_inits_placeholder_buck() {
    // `init` seeds `# Generated by pudu. Run: pudu buckify` and its own
    // comment says files under third-party/js are never overwritten. Spec §3
    // makes the three generated files an explicit exception.
    let f = Fixture::new();
    std::fs::create_dir_all(f.path("BUCK").parent().unwrap()).unwrap();
    std::fs::write(f.path("BUCK"), "# Generated by pudu. Run: pudu buckify\n").unwrap();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();
    assert!(f.read("BUCK").contains("npm_package("));
}

#[test]
fn the_generated_files_carry_the_generated_banner() {
    let f = Fixture::new();
    f.cmd().arg("vendor").assert().success();
    f.cmd().arg("buckify").assert().success();
    for name in ["BUCK", "pudu.bzl", "config/BUCK"] {
        assert!(
            f.read(name)
                .starts_with("##\n## @generated by pudu\n## Do not edit by hand.\n##\n"),
            "{name} must open with the generated banner"
        );
    }
}

/// Recursively copies `src` into `dst`, skipping `prelude`, `buck-out` and
/// `none`: they are not needed by the test and `prelude` would be enormous
/// if present locally (a developer's real checkout, not the fixture's own
/// gitignored one).
fn copy_dir(src: &std::path::Path, dst: &std::path::Path) {
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "prelude" || name == "buck-out" || name == "none" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&to).unwrap();
            copy_dir(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
}

#[test]
fn the_pure_js_fixture_emits_stable_output() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/01-pure-js");
    // Copy to a temp dir: the test writes generated files, and a test that
    // mutates its own fixture is a test that passes only the first time.
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());

    common::pudu(tmp.path()).arg("buckify").assert().success();

    let tp = tmp.path().join("third-party/js");
    let buck = std::fs::read_to_string(tp.join("BUCK")).unwrap();

    // The label is a Buck cell path, not a filesystem path. This bug shipped
    // through four tasks because emit.rs's unit test passes a relative label
    // by hand and nothing asserted on the CLI's own output.
    assert!(
        buck.contains(r#"load("//third-party/js:pudu.bzl""#),
        "the load label must be cell-relative: {buck}"
    );
    assert!(
        !buck.contains(r#"load("///"#),
        "absolute path leaked into the label"
    );

    insta::assert_snapshot!("pure_js_BUCK", buck);
    insta::assert_snapshot!(
        "pure_js_pudu_bzl",
        std::fs::read_to_string(tp.join("pudu.bzl")).unwrap()
    );
    insta::assert_snapshot!(
        "pure_js_config_BUCK",
        std::fs::read_to_string(tp.join("config/BUCK")).unwrap()
    );
}

#[test]
fn the_peer_instances_fixture_emits_stable_output() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/buck/03-peer-instances");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());

    common::pudu(tmp.path()).arg("buckify").assert().success();

    let tp = tmp.path().join("third-party/js");
    let buck = std::fs::read_to_string(tp.join("BUCK")).unwrap();

    assert!(
        !buck.contains("[root]"),
        "no package target has a [root] sub-target: {buck}"
    );

    // Every package a tree names must be defined, or the tree would fail at
    // analysis only when something builds it.
    let defined: std::collections::BTreeSet<String> = buck
        .lines()
        .filter(|l| l.trim_start().starts_with("name = \""))
        .map(|l| {
            l.trim()
                .trim_start_matches("name = \"")
                .trim_end_matches("\",")
                .to_string()
        })
        .collect();
    let named: Vec<&str> = buck
        .lines()
        .filter_map(|l| l.split_once("\": \"//third-party/js:"))
        .filter_map(|(_, rest)| rest.strip_suffix("\","))
        .collect();
    assert!(!named.is_empty(), "the trees name no packages at all");
    for n in named {
        assert!(
            defined.contains(n),
            "tree names //third-party/js:{n}, which no target defines"
        );
    }

    insta::assert_snapshot!("peer_instances_BUCK", buck);
    insta::assert_snapshot!(
        "peer_instances_pudu_bzl",
        std::fs::read_to_string(tp.join("pudu.bzl")).unwrap()
    );
    insta::assert_snapshot!(
        "peer_instances_config_BUCK",
        std::fs::read_to_string(tp.join("config/BUCK")).unwrap()
    );
}

#[test]
fn the_workspace_fixture_emits_stable_output() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/05-workspace");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());

    common::pudu(tmp.path()).arg("buckify").assert().success();

    let tp = tmp.path().join("third-party/js");
    let buck = std::fs::read_to_string(tp.join("BUCK")).unwrap();

    // Each workspace package is copied from its own importer's `pkg` target:
    // one assembled from sources, one a build result.
    for (dir, label) in [
        (
            ".pnpm/lib@file+packages+lib/node_modules/lib",
            "//packages/lib:pkg",
        ),
        (
            ".pnpm/ws-util@file+packages+util/node_modules/ws-util",
            "//packages/util:pkg",
        ),
    ] {
        assert!(
            buck.contains(&format!("\"{dir}\": \"{label}\",")),
            "{dir} is not copied from {label}: {buck}"
        );
    }

    insta::assert_snapshot!("workspace_BUCK", buck);
    insta::assert_snapshot!(
        "workspace_config_BUCK",
        std::fs::read_to_string(tp.join("config/BUCK")).unwrap()
    );
}

#[test]
fn the_layout_fixture_generates_prefixed_labels_and_the_custom_toolchain() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/06-layout");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());

    // pudu.toml sits two levels below the cell root.
    let web = tmp.path().join("apps/web");
    common::pudu(&web).arg("buckify").assert().success();

    let tp = web.join("third-party/js");
    let buck = std::fs::read_to_string(tp.join("BUCK")).unwrap();
    let bzl = std::fs::read_to_string(tp.join("pudu.bzl")).unwrap();

    // `[buck] package_prefix`: every label carries the path from the cell root.
    assert!(
        buck.contains(r#"load("//apps/web/third-party/js:pudu.bzl""#),
        "the load label must carry the prefix: {buck}"
    );
    assert!(
        buck.contains(r#""//apps/web/third-party/js:ms@2.1.2""#),
        "package labels must carry the prefix: {buck}"
    );
    assert!(
        !buck.contains(r#""//third-party/js"#),
        "an unprefixed label leaked: {buck}"
    );

    // `[buck] toolchain_bzl` and `[buck] node_toolchain`: the provider comes
    // from the shared file and every rule defaults to the custom toolchain.
    assert!(
        bzl.contains(r#"load("//build/node:toolchains.bzl", "NodeToolchainInfo")"#),
        "NodeToolchainInfo must be loaded from the shared file"
    );
    assert!(
        bzl.contains(r#"attrs.toolchain_dep(default = "root//build/node:custom")"#),
        "the rules must default to the custom toolchain"
    );
    for (name, text) in [("BUCK", &buck), ("pudu.bzl", &bzl)] {
        assert!(
            !text.contains("toolchains//:node"),
            "{name} names the default toolchain, which this cell does not define"
        );
    }

    // The dev-only importer's production tree places nothing.
    assert!(
        buck.contains(
            "node_modules_tree(\n    name = \"packages_tools_node_modules_prod\",\n    \
             visibility = [\"PUBLIC\"],\n)\n"
        ),
        "packages_tools_node_modules_prod must be an empty tree: {buck}"
    );

    insta::assert_snapshot!("layout_BUCK", buck);
    insta::assert_snapshot!(
        "layout_config_BUCK",
        std::fs::read_to_string(tp.join("config/BUCK")).unwrap()
    );
}

/// The text of the `node_modules_tree(` rule called `name`: from its `name =`
/// line to the next blank line.
fn tree_rule<'a>(buck: &'a str, name: &str) -> &'a str {
    let start = buck
        .find(&format!("name = \"{name}\""))
        .unwrap_or_else(|| panic!("no rule named {name}: {buck}"));
    let rest = &buck[start..];
    &rest[..rest.find("\n\n").unwrap_or(rest.len())]
}

#[test]
fn the_musl_fixture_splits_its_trees_by_libc() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/04-musl");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());

    common::pudu(tmp.path()).arg("buckify").assert().success();

    let tp = tmp.path().join("third-party/js");
    let buck = std::fs::read_to_string(tp.join("BUCK")).unwrap();
    let config = std::fs::read_to_string(tp.join("config/BUCK")).unwrap();

    // The two platforms differ only in libc, so the config tests the abi.
    assert!(
        config.contains(r#""prelude//abi/constraints:gnu""#),
        "{config}"
    );
    assert!(
        config.contains(r#""prelude//abi/constraints:musl""#),
        "{config}"
    );

    // The full tree chooses between one tree per platform.
    for platform in ["linux-x64-gnu", "linux-x64-musl"] {
        let arm =
            format!(r#""//third-party/js/config:{platform}": ":root_node_modules--{platform}""#);
        assert!(buck.contains(&arm), "missing the {platform} arm: {buck}");
    }

    // Each tree holds its own libc's binary and not the other's.
    let gnu = tree_rule(&buck, "root_node_modules--linux-x64-gnu");
    assert!(gnu.contains("rollup-linux-x64-gnu"), "{gnu}");
    assert!(!gnu.contains("rollup-linux-x64-musl"), "{gnu}");
    let musl = tree_rule(&buck, "root_node_modules--linux-x64-musl");
    assert!(musl.contains("rollup-linux-x64-musl"), "{musl}");
    assert!(!musl.contains("rollup-linux-x64-gnu"), "{musl}");

    insta::assert_snapshot!("musl_BUCK", buck);
    insta::assert_snapshot!("musl_config_BUCK", config);
}

#[test]
fn the_musl_fixture_with_a_stock_lockfile_emits_one_tree() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/04-musl");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());

    // A lockfile as pnpm writes it against the public registry: no `libc`.
    let lock_path = tmp.path().join("pnpm-lock.yaml");
    let lock = std::fs::read_to_string(&lock_path).unwrap();
    let kept: Vec<&str> = lock
        .lines()
        .filter(|l| !l.trim().starts_with("libc: ["))
        .collect();
    assert_eq!(
        lock.lines().count() - kept.len(),
        2,
        "expected two libc lines"
    );
    std::fs::write(&lock_path, kept.join("\n") + "\n").unwrap();

    common::pudu(tmp.path()).arg("buckify").assert().success();

    let buck = std::fs::read_to_string(tmp.path().join("third-party/js/BUCK")).unwrap();
    assert!(
        !buck.contains("select("),
        "one tree needs no select: {buck}"
    );
    assert!(
        !buck.contains("--linux-x64-"),
        "no per-platform trees: {buck}"
    );
    let tree = tree_rule(&buck, "root_node_modules");
    for pkg in [
        "@rollup+rollup-linux-x64-gnu@4.40.0",
        "@rollup+rollup-linux-x64-musl@4.40.0",
    ] {
        assert!(
            tree.contains(&format!(".pnpm/{pkg}/")),
            "the shared tree must hold {pkg}: {tree}"
        );
    }
}

#[test]
fn the_platform_optional_fixture_emits_stable_output() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/buck/02-platform-optional");
    let tmp = tempfile::tempdir().unwrap();
    copy_dir(&dir, tmp.path());

    common::pudu(tmp.path()).arg("buckify").assert().success();

    let tp = tmp.path().join("third-party/js");
    let buck = std::fs::read_to_string(tp.join("BUCK")).unwrap();

    // esbuild's native package differs per platform, so the full tree is an
    // alias choosing between one tree per platform, with no default arm.
    let alias = buck
        .split_once("alias(\n    name = \"root_node_modules\",\n")
        .map(|(_, rest)| rest.split_once("\n)\n").expect("the alias is closed").0)
        .unwrap_or_else(|| panic!("root_node_modules must be an alias: {buck}"));
    let arms: Vec<&str> = alias
        .lines()
        .filter(|l| l.contains("\"//third-party/js/config:"))
        .map(str::trim)
        .collect();
    assert_eq!(
        arms,
        [
            r#""//third-party/js/config:darwin-arm64": ":root_node_modules--darwin-arm64","#,
            r#""//third-party/js/config:linux-arm64": ":root_node_modules--linux-arm64","#,
            r#""//third-party/js/config:linux-x64": ":root_node_modules--linux-x64","#,
        ],
        "the alias must have exactly one arm per platform: {alias}"
    );
    assert!(!alias.contains("DEFAULT"), "no DEFAULT arm: {alias}");

    // esbuild is a dev dependency: the production tree places nothing of it,
    // neither the package nor its platform binaries.
    let prod = buck
        .split_once("    name = \"root_node_modules_prod\",\n")
        .map(|(_, rest)| rest.split_once("\n)\n").expect("the tree is closed").0)
        .unwrap_or_else(|| panic!("root_node_modules_prod must be emitted: {buck}"));
    assert!(
        prod.contains("\"ms\": "),
        "ms is a production dependency: {prod}"
    );
    assert!(
        !prod.contains("esbuild"),
        "the production tree must not place esbuild: {prod}"
    );

    insta::assert_snapshot!("platform_optional_BUCK", buck);
    insta::assert_snapshot!(
        "platform_optional_config_BUCK",
        std::fs::read_to_string(tp.join("config/BUCK")).unwrap()
    );
}

/// Runs `buckify` with `third_party_dir` set to `raw` and asserts it is
/// rejected as `InputInvalid` (exit 3) with the `unusable_third_party_dir`
/// diagnostic code, and that nothing is written.
///
/// TD-S4-03: this check now lives in `Config::validate`
/// (`pudu::config::unusable_third_party_dir`), which `buckify` runs via
/// `load_validated()` before ever reaching `buck::generate`'s own
/// `pudu::buckify::unusable_third_party_dir` defense-in-depth check — so the
/// diagnostic observed here originates one layer earlier than it used to.
/// The exit code (3, `InputInvalid`) and "nothing written" guarantee are
/// unchanged.
fn assert_third_party_dir_rejected(raw: &str) {
    let dir = tempfile::tempdir().unwrap();
    let config = format!(
        "lockfile_path = \"pnpm-lock.yaml\"\nthird_party_dir = \"{raw}\"\n\n\
         [platforms.linux-x64-gnu]\nos = \"linux\"\ncpu = \"x64\"\nlibc = \"glibc\"\n"
    );
    std::fs::write(dir.path().join("pudu.toml"), config).unwrap();
    std::fs::write(
        dir.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
    )
    .unwrap();

    let out = common::pudu(dir.path()).arg("buckify").output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(3),
        "InputInvalid, not a panic or a silently-written unparseable BUCK for `{raw}`"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("pudu::config::unusable_third_party_dir"),
        "for `{raw}`: {stderr}"
    );

    // The directory the (rejected) `third_party_dir` would resolve to must
    // never even be created — validation runs before any filesystem write.
    let expected = if std::path::Path::new(raw).is_absolute() {
        std::path::PathBuf::from(raw)
    } else {
        dir.path().join(raw)
    };
    assert!(
        !expected.exists(),
        "no directory may be created on failure for `{raw}`"
    );
}

#[test]
fn an_absolute_third_party_dir_is_rejected_rather_than_emitting_an_unparseable_label() {
    // The path must be writable, or `pudu.toml` validation rejects it first
    // with a different diagnostic (`third_party_not_writable`) before ever
    // reaching the label guard this test exercises.
    let writable = tempfile::tempdir().unwrap();
    let abs = writable.path().join("third-party/js");
    assert_third_party_dir_rejected(&abs.display().to_string());
}

#[test]
fn a_dot_prefixed_third_party_dir_is_rejected() {
    assert_third_party_dir_rejected("./third-party/js");
}

#[test]
fn a_trailing_slash_third_party_dir_is_rejected() {
    assert_third_party_dir_rejected("third-party/js/");
}

#[test]
fn a_dot_dot_third_party_dir_is_rejected() {
    assert_third_party_dir_rejected("../shared/tp");
}

#[test]
fn an_ordinary_third_party_dir_is_accepted() {
    // The guard must reject only genuinely unusable input, not ordinary
    // relative paths — this is the passing case beside the four rejections
    // above.
    let f = Fixture::empty_lockfile();
    f.cmd().arg("buckify").assert().success();
    assert!(f.path("BUCK").exists());
}

#[test]
fn a_bin_name_buck2_cannot_address_fails_buckify_end_to_end() {
    // `UnrepresentableBinName` was previously driven only from hand-built
    // `Entry` values in unit tests — exactly the "input supplied by hand at
    // the layer under test" pattern that hid the load-label bug this branch
    // already fixed once. This drives it through the real hermetic
    // pipeline: a package whose `package.json` declares a bin name npm
    // permits (`tarball::is_url_safe` allows `!`) but buck2 does not.
    let server = MockServer::start();
    let tool = tarball_rooted(
        "package",
        &[(
            "package.json",
            r#"{"name":"bangtool","bin":{"foo!":"x.js"}}"#,
        )],
    );
    server.mock(|when, then| {
        when.method(GET).path("/bangtool/-/bangtool-1.0.0.tgz");
        then.status(200).body(tool.clone());
    });

    let dir = tempfile::tempdir().unwrap();
    let config = format!(
        "lockfile_path = \"pnpm-lock.yaml\"\n\
         third_party_dir = \"third-party/js\"\n\n\
         [platforms.linux-x64-gnu]\n\
         os = \"linux\"\ncpu = \"x64\"\nlibc = \"glibc\"\n\n\
         [registry]\ndefault = \"{}\"\n",
        server.base_url()
    );
    std::fs::write(dir.path().join("pudu.toml"), config).unwrap();

    let lock = format!(
        "lockfileVersion: '9.0'\n\n\
         importers:\n\n  .:\n    dependencies:\n\
         \x20     bangtool:\n        specifier: 1.0.0\n        version: 1.0.0\n\n\
         packages:\n\n\
         \x20 bangtool@1.0.0:\n    resolution: {{integrity: {}}}\n    hasBin: true\n\n\
         snapshots:\n\n  bangtool@1.0.0: {{}}\n",
        integrity_of(&tool),
    );
    std::fs::write(dir.path().join("pnpm-lock.yaml"), lock).unwrap();

    let cache = tempfile::tempdir().unwrap();
    let mut vendor_cmd = common::pudu(dir.path());
    vendor_cmd.env("PUDU_CACHE_DIR", cache.path());
    vendor_cmd.arg("vendor").assert().success();

    let mut buckify_cmd = common::pudu(dir.path());
    buckify_cmd.env("PUDU_CACHE_DIR", cache.path());
    let out = buckify_cmd.arg("buckify").output().unwrap();

    assert_eq!(out.status.code(), Some(3), "InputInvalid");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("pudu::buckify::unrepresentable_bin_name"),
        "{stderr}"
    );
    assert!(stderr.contains("bangtool"), "{stderr}");
    assert!(
        !dir.path().join("third-party/js/BUCK").exists(),
        "no file may be written on failure"
    );
}

#[test]
fn a_lockfile_with_no_packages_emits_an_empty_buck() {
    // staleness() reports nothing when there is nothing expected, so this
    // path reaches the emitter with no package table at all. It must emit an
    // empty BUCK rather than panicking.
    let f = Fixture::empty_lockfile();
    f.cmd().arg("buckify").assert().success();
    let buck = f.read("BUCK");
    // The `load(...)` line still names the macro (it is always emitted, used
    // or not); what must be absent is an actual rule instance.
    assert!(!buck.contains("npm_package("), "{buck}");
    assert!(buck.starts_with("##\n## @generated by pudu\n"));
}

/// The body of the generated `node_modules_tree` named `name`.
fn tree_body<'a>(buck: &'a str, name: &str) -> &'a str {
    buck.split_once(&format!("node_modules_tree(\n    name = \"{name}\",\n"))
        .map(|(_, rest)| rest.split_once("\n)\n").expect("the tree is closed").0)
        .unwrap_or_else(|| panic!("{name} must be emitted: {buck}"))
}

// --- workspace packages (S5.6a) ---------------------------------------------

impl Fixture {
    /// A workspace whose registry serves `left-pad@1.3.0`, `left-pad@1.0.0`
    /// and `tool@2.0.0` (bin `cli.js`). It has no lockfile until
    /// [`Fixture::write_lockfile`] writes one.
    fn workspace() -> Self {
        let server = MockServer::start();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pudu.toml"), pudu_toml(&server.base_url())).unwrap();
        let mut f = Fixture {
            dir,
            cache: tempfile::tempdir().unwrap(),
            server,
            integrities: Default::default(),
        };
        f.serve("left-pad", "1.3.0", &[]);
        f.serve("left-pad", "1.0.0", &[]);
        f.serve("tool", "2.0.0", &[("cli.js", "#!/usr/bin/env node\n")]);
        f
    }

    /// Put `name@version` on the mock registry: a `package.json` naming it,
    /// and `files`.
    fn serve(&mut self, name: &str, version: &str, files: &[(&str, &str)]) {
        let manifest = format!(r#"{{"name":"{name}","version":"{version}"}}"#);
        let mut all = vec![("package.json", manifest.as_str())];
        all.extend_from_slice(files);
        let tgz = tarball_rooted("package", &all);
        self.integrities
            .insert(format!("{name}@{version}"), integrity_of(&tgz));
        let path = format!("/{name}/-/{name}-{version}.tgz");
        self.server.mock(|when, then| {
            when.method(GET).path(path);
            then.status(200).body(tgz);
        });
    }

    /// Write `pnpm-lock.yaml`, with each `<name@version>` replaced by the
    /// integrity of the package [`Fixture::serve`] put on the registry.
    fn write_lockfile(&self, yaml: &str) {
        let mut lock = yaml.to_string();
        for (key, integrity) in &self.integrities {
            lock = lock.replace(&format!("<{key}>"), integrity);
        }
        std::fs::write(self.dir.path().join("pnpm-lock.yaml"), lock).unwrap();
    }

    /// Write `<importer>/package.json`.
    fn write_manifest(&self, importer: &str, json: &str) {
        let dir = self.dir.path().join(importer);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), json).unwrap();
    }

    /// Append `text` to `pudu.toml`.
    fn append_config(&self, text: &str) {
        let toml = self.dir.path().join("pudu.toml");
        let config = std::fs::read_to_string(&toml).unwrap() + "\n" + text + "\n";
        std::fs::write(&toml, config).unwrap();
    }

    fn buckify(&self) -> std::process::Output {
        self.cmd().arg("buckify").output().unwrap()
    }
}

/// The registry packages every workspace lockfile below may use.
const WORKSPACE_TABLES: &str = "
packages:
  left-pad@1.0.0: {resolution: {integrity: <left-pad@1.0.0>}}
  left-pad@1.3.0: {resolution: {integrity: <left-pad@1.3.0>}}
  tool@2.0.0: {resolution: {integrity: <tool@2.0.0>}, hasBin: true}
INJECTED_PACKAGE
snapshots:
  left-pad@1.0.0: {}
  left-pad@1.3.0: {}
  tool@2.0.0: {}
INJECTED_SNAPSHOT
";

/// `packages/app` depends on `left-pad` and on the workspace package
/// `packages/lib` (`APP_DEPS`); `lib` depends on `tool` and declares
/// `left-pad` a peer.
const WORKSPACE_IMPORTERS: &str = "lockfileVersion: '9.0'
importers:
  .: {}
  packages/app:
APP_DEPS
  packages/lib:
    dependencies:
      tool: {specifier: 2.0.0, version: 2.0.0}
";

const LIB_MANIFEST: &str =
    r#"{"name":"lib","bin":{"lib":"cli.js"},"peerDependencies":{"left-pad":"^1"}}"#;

#[derive(Clone, Copy)]
enum Form {
    Link,
    Injected,
}

/// The workspace lockfile in `form`, with `lib` under `group` in
/// `packages/app`.
fn workspace_lockfile(form: Form, group: &str) -> String {
    let (version, package, snapshot) = match form {
        Form::Link => ("link:../lib", "", ""),
        Form::Injected => (
            "file:packages/lib(left-pad@1.3.0)",
            "  lib@file:packages/lib:\n    \
             resolution: {directory: packages/lib, type: directory}\n    \
             peerDependencies: {left-pad: ^1}",
            "  lib@file:packages/lib(left-pad@1.3.0):\n    \
             dependencies: {left-pad: 1.3.0, tool: 2.0.0}",
        ),
    };
    let left_pad = "      left-pad: {specifier: 1.3.0, version: 1.3.0}";
    let lib = format!("      lib: {{specifier: 'workspace:*', version: '{version}'}}");
    let app = if group == "dependencies" {
        format!("    dependencies:\n{left_pad}\n{lib}")
    } else {
        format!("    dependencies:\n{left_pad}\n    {group}:\n{lib}")
    };
    WORKSPACE_IMPORTERS.replace("APP_DEPS", &app)
        + &WORKSPACE_TABLES
            .replace("INJECTED_PACKAGE", package)
            .replace("INJECTED_SNAPSHOT", snapshot)
}

/// A workspace fixture in `form`, with `lib`'s manifest written.
fn workspace_fixture(form: Form, group: &str) -> Fixture {
    let f = Fixture::workspace();
    f.write_lockfile(&workspace_lockfile(form, group));
    f.write_manifest("packages/lib", LIB_MANIFEST);
    f
}

/// Asserts `buckify` succeeded, and returns its stderr.
fn assert_buckified(f: &Fixture) -> String {
    let out = f.buckify();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{stderr}");
    stderr
}

/// Asserts `buckify` failed as an input error before writing `BUCK`, and
/// returns its stderr.
fn assert_rejected(f: &Fixture) -> String {
    let out = f.buckify();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(3), "InputInvalid: {stderr}");
    assert!(
        !f.path("BUCK").exists(),
        "no file may be written on failure"
    );
    stderr
}

/// `tree` places the workspace package `lib` from the store directory `dir`
/// as `label`, and links it at the top.
fn assert_places_lib(tree: &str, dir: &str, label: &str) {
    let dest = format!(".pnpm/{dir}/node_modules/lib");
    assert!(
        tree.contains(&format!("\"{dest}\": \"{label}\"")),
        "copy of {dest} from {label}: {tree}"
    );
    assert!(
        tree.contains(&format!("\"lib\": \"{dest}\"")),
        "top-level link to {dest}: {tree}"
    );
}

#[test]
fn a_link_form_workspace_dependency_is_placed_in_the_consumers_tree() {
    let f = workspace_fixture(Form::Link, "dependencies");
    f.cmd().arg("vendor").assert().success();
    let stderr = assert_buckified(&f);
    assert!(!stderr.contains("warning: importer"), "{stderr}");

    let buck = f.read("BUCK");
    for tree in [
        "packages_app_node_modules",
        "packages_app_node_modules_prod",
    ] {
        assert_places_lib(
            tree_body(&buck, tree),
            "lib@file+packages+lib",
            "//packages/lib:pkg",
        );
    }
    f.cmd().args(["buckify", "--check"]).assert().success();
}

#[test]
fn an_injected_form_workspace_dependency_is_placed_in_the_consumers_tree() {
    let f = workspace_fixture(Form::Injected, "dependencies");
    f.cmd().arg("vendor").assert().success();
    let table = f.read("packages.toml");
    assert!(!table.contains("lib@"), "no table row for lib: {table}");
    assert!(table.contains("tool@2.0.0"), "{table}");

    let stderr = assert_buckified(&f);
    assert!(!stderr.contains("warning: importer"), "{stderr}");
    let buck = f.read("BUCK");
    assert_places_lib(
        tree_body(&buck, "packages_app_node_modules"),
        "lib@file+packages+lib_left-pad@1.3.0",
        "//packages/lib:pkg",
    );
    f.cmd().args(["buckify", "--check"]).assert().success();
}

#[test]
fn a_workspace_package_reached_only_from_a_dev_root_is_left_out_of_the_prod_tree() {
    let f = workspace_fixture(Form::Link, "devDependencies");
    f.cmd().arg("vendor").assert().success();
    assert_buckified(&f);

    let buck = f.read("BUCK");
    assert_places_lib(
        tree_body(&buck, "packages_app_node_modules"),
        "lib@file+packages+lib",
        "//packages/lib:pkg",
    );
    let prod = tree_body(&buck, "packages_app_node_modules_prod");
    assert!(!prod.contains("lib@file"), "{prod}");
    assert!(!prod.contains("\"lib\""), "{prod}");
}

#[test]
fn the_workspace_label_carries_the_package_prefix() {
    let f = workspace_fixture(Form::Link, "dependencies");
    f.append_config("[buck]\npackage_prefix = \"apps/web\"");
    f.cmd().arg("vendor").assert().success();
    assert_buckified(&f);
    assert_places_lib(
        tree_body(&f.read("BUCK"), "packages_app_node_modules"),
        "lib@file+packages+lib",
        "//apps/web/packages/lib:pkg",
    );
}

#[test]
fn a_workspace_targets_override_is_used_verbatim() {
    let f = workspace_fixture(Form::Link, "dependencies");
    f.append_config("[workspace.targets]\n\"packages/lib\" = \"other//dist:lib\"");
    f.cmd().arg("vendor").assert().success();
    assert_buckified(&f);
    assert_places_lib(
        tree_body(&f.read("BUCK"), "packages_app_node_modules"),
        "lib@file+packages+lib",
        "other//dist:lib",
    );
}

#[test]
fn a_workspace_targets_key_naming_no_importer_is_rejected_before_anything_is_written() {
    let f = workspace_fixture(Form::Link, "dependencies");
    f.append_config("[workspace.targets]\n\"packages/nope\" = \"//packages/nope:pkg\"");
    f.cmd().arg("vendor").assert().success();
    let stderr = assert_rejected(&f);
    assert!(
        stderr.contains("pudu::config::unknown_workspace_importer"),
        "{stderr}"
    );
    assert!(stderr.contains("packages/nope"), "{stderr}");
}

#[test]
fn disagreeing_peers_stop_buckify_and_write_nothing() {
    // `lib` develops against left-pad 1.0.0, which its production
    // dependency `tool` also reaches, while `app` provides 1.3.0.
    let f = Fixture::workspace();
    let lock = workspace_lockfile(Form::Link, "dependencies")
        .replace(
            "      tool: {specifier: 2.0.0, version: 2.0.0}\n",
            "      tool: {specifier: 2.0.0, version: 2.0.0}\n    \
             devDependencies:\n      left-pad: {specifier: 1.0.0, version: 1.0.0}\n",
        )
        .replace(
            "  tool@2.0.0: {}",
            "  tool@2.0.0: {dependencies: {left-pad: 1.0.0}}",
        );
    f.write_lockfile(&lock);
    f.write_manifest("packages/lib", LIB_MANIFEST);
    f.cmd().arg("vendor").assert().success();

    let stderr = assert_rejected(&f);
    assert!(
        stderr.contains("pudu::workspace::peer_disagreement"),
        "{stderr}"
    );
    assert!(stderr.contains("injectWorkspacePackages"), "{stderr}");
}

#[test]
fn a_workspace_peer_nothing_provides_is_warned_about() {
    // `lib` declares `left-pad` a peer; here `app` does not have it.
    let f = Fixture::workspace();
    let lock = workspace_lockfile(Form::Link, "dependencies")
        .replace("      left-pad: {specifier: 1.3.0, version: 1.3.0}\n", "");
    f.write_lockfile(&lock);
    f.write_manifest("packages/lib", LIB_MANIFEST);
    f.cmd().arg("vendor").assert().success();
    let stderr = assert_buckified(&f);
    assert!(
        stderr.contains(
            "warning: importer packages/app: workspace package packages/lib declares peer \
             left-pad, which nothing in this tree provides; it gets no link"
        ),
        "{stderr}"
    );
    assert_eq!(stderr.matches("warning:").count(), 1, "{stderr}");
    let buck = f.read("BUCK");
    let tree = tree_body(&buck, "packages_app_node_modules");
    assert!(!tree.contains("left-pad"), "{tree}");
    f.cmd().args(["buckify", "--check"]).assert().success();
}

#[test]
fn a_missing_workspace_manifest_names_the_file() {
    let f = Fixture::workspace();
    f.write_lockfile(&workspace_lockfile(Form::Link, "dependencies"));
    f.cmd().arg("vendor").assert().success();
    let stderr = assert_rejected(&f);
    assert!(
        stderr.contains("pudu::workspace::manifest_unreadable"),
        "{stderr}"
    );
    let manifest = f.dir.path().join("packages/lib/package.json");
    assert!(stderr.contains(&manifest.display().to_string()), "{stderr}");
}

#[test]
fn a_link_to_a_directory_outside_the_workspace_still_warns() {
    let f = workspace_fixture(Form::Link, "dependencies");
    let lock = workspace_lockfile(Form::Link, "dependencies").replace(
        "      left-pad: {specifier: 1.3.0, version: 1.3.0}\n",
        "      left-pad: {specifier: 1.3.0, version: 1.3.0}\n      \
         outside: {specifier: 'link:../../elsewhere', version: 'link:../../elsewhere'}\n",
    );
    f.write_lockfile(&lock);
    f.cmd().arg("vendor").assert().success();
    let stderr = assert_buckified(&f);
    assert!(
        stderr.contains(
            "warning: importer packages/app: outside point(s) at a directory that is not a \
             workspace package (link:) and are left out of the generated node_modules tree"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains("S5.6"), "{stderr}");
    // `lib`, a workspace package, is placed and not named in the warning.
    assert_places_lib(
        tree_body(&f.read("BUCK"), "packages_app_node_modules"),
        "lib@file+packages+lib",
        "//packages/lib:pkg",
    );
}

#[test]
fn a_workspace_package_outside_the_cell_is_rejected() {
    // pnpm allows an importer above the lockfile's directory. Here that
    // directory is the cell root, so the package is outside the cell.
    let f = Fixture::workspace();
    let lock = workspace_lockfile(Form::Link, "dependencies")
        .replace("link:../lib", "link:../../../shared")
        .replace("  packages/lib:\n", "  ../shared:\n");
    f.write_lockfile(&lock);
    f.cmd().arg("vendor").assert().success();
    let stderr = assert_rejected(&f);
    assert!(
        stderr.contains("pudu::buckify::workspace_package_outside_cell"),
        "{stderr}"
    );
    assert!(
        stderr.contains("workspace package `../shared`: `../shared` is not a path inside the cell"),
        "{stderr}"
    );
}

#[test]
fn check_notices_a_changed_workspace_bin() {
    let f = workspace_fixture(Form::Link, "dependencies");
    f.cmd().arg("vendor").assert().success();
    assert_buckified(&f);
    f.cmd().args(["buckify", "--check"]).assert().success();

    f.write_manifest(
        "packages/lib",
        &LIB_MANIFEST.replace(r#""lib":"cli.js""#, r#""lib":"bin/other.js""#),
    );
    let out = f.cmd().args(["buckify", "--check"]).output().unwrap();
    assert_eq!(out.status.code(), Some(5), "Stale");
}
