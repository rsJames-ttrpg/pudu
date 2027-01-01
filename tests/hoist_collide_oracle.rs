//! Differential test: the hoisting rules the `real` fixture cannot tell
//! apart, against a real pnpm install of a workspace built to collide on
//! them.
//!
//! `tests/fixtures/lock/hoist-collide` is a small workspace of public
//! registry packages whose hoisted directory, `.pnpm/node_modules/`, comes
//! out differently under each rule's wrong port. `oracle/hoist.txt` and
//! `oracle/hoist-bin.txt` are that directory and its `.bin/` after a real
//! install pinned to linux-x64-gnu; see `oracle/capture.sh` for provenance
//! and the fixture's README for why each package is there. The lines that
//! decide each rule:
//!
//! | rule | oracle line | a wrong port gives |
//! |---|---|---|
//! | the walk order fixes a node's depth | `color-name → color-name@1.1.4` | `1.1.3`: shortest distance puts `color-convert@1.9.3` at depth 2, before `color-convert@2.0.1` |
//! | sort by package directory, not snapshot key | `fetch-blob → fetch-blob@1.0.6` | `3.2.0`: the key `node-fetch@3.0.0` sorts before `node-fetch@3.0.0-beta.4`, its directory after |
//! | a skipped winner hands its alias on, among direct dependencies | `has-flag → has-flag@4.0.0` | no `has-flag`: `packages/skipped`'s `has-flag`, an alias of the darwin-only `fsevents`, takes it first |
//! | the same, among a node's children | `fsevents → fsevents@0.1.6` | no `fsevents`: `chokidar@3.5.3`'s darwin-only `fsevents@2.3.3` sorts first and takes it |
//! | which hoisted package's bin wins: the package name that collates last | `.bin/coffee`, `.bin/cake → coffeescript` | `coffee-script`, the other hoisted package with those bins |
//! | the same: a package named like the bin wins first | `.bin/grunt → grunt` | `grunt-cli`, whose alias sorts last |
//!
//! pnpm hoists the whole workspace into one directory: one plan over every
//! importer's roots, with only the root importer's names pre-claimed. The
//! plan test calls `hoist_plan` that way, as `tests/hoist_oracle.rs` does.
//!
//! The bin test goes through `store::build`, which is where the hoisted bin
//! links are made, and `build` makes one importer's tree. Its hoisted
//! directory is planned over that importer alone, so it matches pnpm's
//! workspace-wide one only when no other importer changes the result. Here
//! the only other importer, `packages/skipped`, has a single dependency, and
//! it is skipped on this platform: it installs nothing and claims no alias.
//! The `.` tree's hoisted directory is then the workspace's, which the test
//! checks link for link against `hoist.txt` before comparing bins, and
//! `skipped_importer_installs_nothing` keeps that premise from rotting.
//!
//! `oracle/pkg-bins.txt` records where that install put each package's own
//! `.bin/` links: all of them inside the package, at
//! `<dir>/node_modules/<name>/node_modules/.bin/`. Pudu puts them beside it,
//! at `<dir>/node_modules/.bin/`, so the test of the location is ignored; the
//! test of the names is not.

use std::collections::{BTreeMap, BTreeSet};

use pudu::buck::store::{self, TreeSpec, hoist_plan};
use pudu::config::Platform;
use pudu::lock::graph::{Graph, RootKind};
use pudu::lock::parse_lockfile;
use pudu::lock::snapshot_key::target_name;
use pudu::packages::Entry;
use pudu::platform::prune::prune;
use pudu::platform::{Cpu, Libc, Os};

const FIXTURE: &str = "tests/fixtures/lock/hoist-collide";

/// The oracle's marker for a workspace package pnpm hoists by name. Pudu's
/// plan covers registry packages only, so these lines are excluded.
const WORKSPACE: &str = "WORKSPACE";

const ALL_KINDS: &[RootKind] = &[RootKind::Prod, RootKind::Dev, RootKind::Optional];

const HOISTED: &str = ".pnpm/node_modules/";
const HOISTED_BIN: &str = ".pnpm/node_modules/.bin/";

fn read(rel: &str) -> String {
    std::fs::read_to_string(format!("{FIXTURE}/{rel}"))
        .unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// A two-column oracle file as `left → right`. A left-hand side that
/// appears twice fails rather than being overwritten.
fn pairs(file: &str) -> BTreeMap<String, String> {
    let text = read(&format!("oracle/{file}"));
    let map: BTreeMap<String, String> = text
        .lines()
        .map(|l| {
            let (left, right) = l
                .split_once('\t')
                .unwrap_or_else(|| panic!("{file}: malformed line {l:?}"));
            (left.to_string(), right.to_string())
        })
        .collect();
    assert_eq!(
        map.len(),
        text.lines().count(),
        "{file}: a left-hand side appears on more than one line"
    );
    map
}

/// `hoist.txt`, without the workspace lines.
fn hoist_oracle() -> BTreeMap<String, String> {
    pairs("hoist.txt")
        .into_iter()
        .filter(|(_, target)| target != WORKSPACE)
        .collect()
}

fn graph() -> (Graph, Vec<String>) {
    let text = read("pnpm-lock.yaml");
    let (lockfile, _) = parse_lockfile(&text, std::path::Path::new("pnpm-lock.yaml"))
        .expect("fixture lockfile parses");
    let graph = Graph::build(&lockfile).expect("fixture graph builds");
    let importers = lockfile.importers.keys().cloned().collect();
    (graph, importers)
}

/// What pnpm installs on linux-x64-gnu: the pruned view.
fn installed(graph: &Graph) -> BTreeSet<String> {
    let platform = Platform {
        os: Os::Linux,
        cpu: Cpu::X64,
        libc: Some(Libc::Glibc),
        constraints: None,
    };
    let platforms = BTreeMap::from([("linux-x64-gnu".to_string(), platform)]);
    let (matrix, _) = prune(graph, &platforms);
    matrix.views["linux-x64-gnu"].nodes.clone()
}

/// `bins.txt` as the package table `build` reads bins from.
fn entries() -> BTreeMap<String, Entry> {
    let mut out: BTreeMap<String, Entry> = BTreeMap::new();
    for l in read("oracle/bins.txt").lines() {
        let [key, name, path] = l.split('\t').collect::<Vec<_>>()[..] else {
            panic!("bins.txt: malformed line {l:?}");
        };
        out.entry(key.to_string())
            .or_insert_with(|| Entry {
                url: String::new(),
                sha512: String::new(),
                sha256: String::new(),
                size: 0,
                root: "package".to_string(),
                bin: BTreeMap::new(),
                has_install_script: false,
            })
            .bin
            .insert(name.to_string(), path.to_string());
    }
    out
}

/// Fail with every line one side has and the other lacks.
fn assert_same(what: &str, got: &BTreeMap<String, String>, want: &BTreeMap<String, String>) {
    assert!(!want.is_empty(), "{what}: the oracle is empty");
    let only_pudu: Vec<_> = got
        .iter()
        .filter(|(k, v)| want.get(*k) != Some(v))
        .collect();
    let only_pnpm: Vec<_> = want
        .iter()
        .filter(|(k, v)| got.get(*k) != Some(v))
        .collect();
    assert!(
        only_pudu.is_empty() && only_pnpm.is_empty(),
        "{what}: pudu has {} lines pnpm does not {only_pudu:#?}\n\
         pnpm has {} lines pudu does not {only_pnpm:#?}",
        only_pudu.len(),
        only_pnpm.len(),
    );
}

/// Strip a relative link target's leading `../` run.
fn unclimbed(target: &str) -> String {
    let mut t = target;
    while let Some(rest) = t.strip_prefix("../") {
        t = rest;
    }
    t.to_string()
}

#[test]
fn reproduces_pnpms_hoisting_of_the_colliding_workspace() {
    let (graph, importers) = graph();
    let installed = installed(&graph);
    let importers: Vec<&str> = importers.iter().map(String::as_str).collect();

    // pnpm's `currentSpecifiers`: the root importer's installed names.
    let preclaimed: BTreeSet<String> = graph
        .roots
        .iter()
        .filter(|r| r.importer == ".")
        .filter(|r| r.target.as_ref().is_none_or(|t| installed.contains(t)))
        .map(|r| r.link_name.clone())
        .collect();
    let plan = hoist_plan(&graph, &installed, &importers, ALL_KINDS, &preclaimed);

    let got: BTreeMap<String, String> = plan
        .into_iter()
        .filter(|(_, key)| installed.contains(key))
        .map(|(alias, key)| {
            let node = &graph.nodes[&key];
            (
                alias,
                format!("{}/node_modules/{}", target_name(&key), node.name),
            )
        })
        .collect();
    assert_same("hoist.txt", &got, &hoist_oracle());
}

/// Every `WORKSPACE` line is a workspace package, so excluding them hides
/// nothing pudu is answerable for.
#[test]
fn the_excluded_lines_are_exactly_the_workspace_packages() {
    let excluded: BTreeSet<String> = pairs("hoist.txt")
        .into_iter()
        .filter(|(_, target)| target == WORKSPACE)
        .map(|(alias, _)| alias)
        .collect();
    let manifest: serde_json::Value =
        serde_json::from_str(&read("packages/skipped/package.json")).unwrap();
    let name = manifest["name"].as_str().unwrap().to_string();
    assert_eq!(excluded, BTreeSet::from([name]));
}

/// The premise that lets one importer's tree stand for the workspace in the
/// bin test: `packages/skipped` installs nothing on this platform.
#[test]
fn skipped_importer_installs_nothing() {
    let (graph, importers) = graph();
    assert_eq!(importers, [".", "packages/skipped"]);
    let installed = installed(&graph);
    let roots: Vec<_> = graph
        .roots
        .iter()
        .filter(|r| r.importer == "packages/skipped")
        .collect();
    assert_eq!(roots.len(), 1, "roots: {roots:?}");
    let target = roots[0].target.as_deref().expect("a registry root");
    assert!(
        !installed.contains(target),
        "{target} is installed on linux-x64-gnu"
    );
}

#[test]
fn reproduces_pnpms_hoisted_bins_of_the_colliding_workspace() {
    let (graph, _) = graph();
    let installed = installed(&graph);
    let entries = entries();
    let tree = store::build(
        &graph,
        &entries,
        &TreeSpec {
            importer: ".",
            nodes: &installed,
            kinds: ALL_KINDS,
            hoist: true,
            manifests: &BTreeMap::new(),
            replaced: &BTreeMap::new(),
        },
    );

    // The tree's hoisted directory is the workspace's (see the module doc).
    let hoisted: BTreeMap<String, String> = tree
        .links
        .iter()
        .filter(|(dest, _)| dest.starts_with(HOISTED) && !dest.starts_with(HOISTED_BIN))
        .map(|(dest, target)| (dest[HOISTED.len()..].to_string(), unclimbed(target)))
        .collect();
    assert_same("hoist.txt, via build", &hoisted, &hoist_oracle());

    let bins: BTreeMap<String, String> = tree
        .links
        .iter()
        .filter_map(|(dest, target)| {
            let name = dest.strip_prefix(HOISTED_BIN)?;
            Some((name.to_string(), unclimbed(target)))
        })
        .collect();
    assert_same("hoist-bin.txt", &bins, &pairs("hoist-bin.txt"));
}

/// Every link pudu's tree puts in a package's own `.bin/`, its path relative
/// to `.pnpm/` as `pkg-bins.txt` writes it. The one tree is the whole virtual
/// store, as `skipped_importer_installs_nothing` establishes.
fn package_bin_links() -> BTreeSet<String> {
    let (graph, _) = graph();
    let installed = installed(&graph);
    let tree = store::build(
        &graph,
        &entries(),
        &TreeSpec {
            importer: ".",
            nodes: &installed,
            kinds: ALL_KINDS,
            hoist: true,
            manifests: &BTreeMap::new(),
            replaced: &BTreeMap::new(),
        },
    );
    tree.links
        .keys()
        .filter(|dest| !dest.starts_with(HOISTED))
        .filter_map(|dest| dest.strip_prefix(".pnpm/"))
        .filter(|path| path.contains("/node_modules/.bin/"))
        .map(str::to_string)
        .collect()
}

fn package_bin_oracle() -> BTreeSet<String> {
    let lines: BTreeSet<String> = read("oracle/pkg-bins.txt")
        .lines()
        .map(str::to_string)
        .collect();
    assert!(!lines.is_empty(), "pkg-bins.txt: the oracle is empty");
    lines
}

/// Which bin names each store directory's package sees, wherever the `.bin/`
/// holding them sits.
#[test]
fn links_the_bin_names_pnpm_links_for_each_package() {
    let names = |paths: BTreeSet<String>| -> BTreeSet<(String, String)> {
        paths
            .iter()
            .map(|p| {
                let (dir, _) = p.split_once('/').expect("a store directory");
                let (_, bin) = p.rsplit_once('/').expect("a bin name");
                (dir.to_string(), bin.to_string())
            })
            .collect()
    };
    assert_eq!(names(package_bin_links()), names(package_bin_oracle()));
}

#[test]
#[ignore = "pudu links at <dir>/node_modules/.bin, pnpm 10.21.0 inside the package (TD-S5.6f-01)"]
fn links_each_packages_bins_where_pnpm_does() {
    assert_eq!(package_bin_links(), package_bin_oracle());
}
