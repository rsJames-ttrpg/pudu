//! Differential test: the trees pudu builds for a pnpm workspace against what
//! a real pnpm install of the same workspace produces (spec §7).
//!
//! `05-workspace/oracle/install[-prod]-linux-x64.txt` record a real
//! `pnpm install` (and `--prod`) of `oracle/pnpm-lock.injected.yaml`, the
//! fixture's workspace with workspace packages injected, pinned to the
//! fixture's one platform. See `oracle/capture.sh` for provenance and the
//! line format.
//!
//! - Test A builds each importer's trees from the injected lockfile and
//!   checks them against the install.
//! - Test B builds them from the link-form `pnpm-lock.yaml` through
//!   `workspace::fold`, exactly as `pudu buckify` does, and checks they equal
//!   Test A's trees up to the workspace packages' store directory names.
//! - The hoisting test compares each tree's `.pnpm/node_modules/` with pnpm's
//!   one workspace-wide hoisted directory.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use pudu::buck::store::{Tree, TreeSpec, build};
use pudu::config::Config;
use pudu::error::WorkspaceError;
use pudu::lock::graph::{Graph, RootKind};
use pudu::lock::parse_lockfile;
use pudu::packages::{Entry, Loaded};
use pudu::platform::prune::prune;
use pudu::workspace::{Manifest, fold, read_manifest, workspace_importers};

const FIXTURE: &str = "tests/fixtures/buck/05-workspace";
const PEER_DISAGREEMENT: &str = "tests/fixtures/lock/peer-disagreement";
/// The fixture's one platform, as `pudu.toml` names it.
const PLATFORM: &str = "linux-x64";
const IMPORTERS: [&str; 4] = [".", "packages/app", "packages/lib", "packages/util"];

const ALL_KINDS: [RootKind; 3] = [RootKind::Prod, RootKind::Dev, RootKind::Optional];
const PROD_KINDS: [RootKind; 2] = [RootKind::Prod, RootKind::Optional];

/// Hoisted aliases where pudu's per-tree plan and pnpm's workspace-wide one
/// legitimately point at different store directories, as
/// `(importer, prod, alias, reason)`. pnpm plans the hoisted directory once
/// over every importer's direct dependencies, so another importer can claim
/// an alias first; pudu plans each tree over its own importer alone.
///
/// Empty on this fixture: where both hoist an alias to a directory the tree
/// places, they agree. pnpm hoists more (`ms`, `react`, `semver`, `lib`, and
/// `app` out of the store), but those are names pudu pre-claims for the
/// tree's own importer or packages the tree does not place, so they are not
/// compared.
const HOISTING_DIFFERS: &[(&str, bool, &str, &str)] = &[];

// ---------------------------------------------------------------------------
// The oracle.

/// One `.pnpm/<dir>/node_modules/<name>` entry of the real install.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StoreEntry {
    /// The package's own files.
    Dir,
    /// A sibling link, its target verbatim.
    Link(String),
}

#[derive(Debug, Default)]
struct Install {
    /// Importer → top-level name → store-relative target (see
    /// [`store_relative`]).
    top: BTreeMap<String, BTreeMap<String, String>>,
    /// Importer → `.bin` names.
    bins: BTreeMap<String, BTreeSet<String>>,
    /// `<dir>/node_modules/<name>` → entry.
    store: BTreeMap<String, StoreEntry>,
    /// Alias → target verbatim.
    hoist: BTreeMap<String, String>,
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

/// The part of a top-level link's target from the store directory on:
/// `<dir>/node_modules/<name>`.
///
/// pnpm's links for an importer climb to the one virtual store at the
/// workspace root (`../../../node_modules/.pnpm/<dir>/...`), while pudu's
/// tree for an importer is self-contained (`.pnpm/<dir>/...`, with a `../`
/// per extra segment of a scoped name). Both name the store directory and
/// the package after the last `.pnpm/`, so that suffix is what is compared.
fn store_relative(target: &str) -> &str {
    let at = target
        .rfind(".pnpm/")
        .unwrap_or_else(|| panic!("{target:?} does not point into a virtual store"));
    &target[at + ".pnpm/".len()..]
}

/// The store directory a sibling or hoisted link points at:
/// `../../<dir>/node_modules/<name>` gives `<dir>`.
fn target_dir(target: &str) -> &str {
    let mut rest = target;
    while let Some(r) = rest.strip_prefix("../") {
        rest = r;
    }
    rest.split_once('/')
        .unwrap_or_else(|| panic!("{target:?} names no store directory"))
        .0
}

fn install(prod: bool) -> Install {
    let file = if prod {
        format!("{FIXTURE}/oracle/install-prod-{PLATFORM}.txt")
    } else {
        format!("{FIXTURE}/oracle/install-{PLATFORM}.txt")
    };
    let mut out = Install::default();
    for line in read(&file).lines().filter(|l| !l.starts_with('#')) {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[..] {
            ["top", importer, name, target] => {
                out.top
                    .entry(importer.to_string())
                    .or_default()
                    .insert(name.to_string(), store_relative(target).to_string());
            }
            ["bin", importer, name] => {
                out.bins
                    .entry(importer.to_string())
                    .or_default()
                    .insert(name.to_string());
            }
            ["store", path, "DIR"] => {
                out.store.insert(path.to_string(), StoreEntry::Dir);
            }
            ["store", path, target] => {
                out.store
                    .insert(path.to_string(), StoreEntry::Link(target.to_string()));
            }
            ["hoist", alias, target] => {
                out.hoist.insert(alias.to_string(), target.to_string());
            }
            _ => panic!("{file}: malformed line {line:?}"),
        }
    }
    assert!(!out.store.is_empty(), "{file}: no store entries");
    out
}

impl Install {
    /// The store directories reachable from `importer`'s top-level links by
    /// following the install's sibling links.
    fn reachable_dirs(&self, importer: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<String> = self
            .top
            .get(importer)
            .into_iter()
            .flatten()
            .map(|(_, target)| target_dir(target).to_string())
            .collect();
        while let Some(dir) = stack.pop() {
            if !seen.insert(dir.clone()) {
                continue;
            }
            let prefix = format!("{dir}/node_modules/");
            for (path, entry) in &self.store {
                if let (true, StoreEntry::Link(target)) = (path.starts_with(&prefix), entry) {
                    stack.push(target_dir(target).to_string());
                }
            }
        }
        seen
    }
}

// ---------------------------------------------------------------------------
// pudu's trees, composed as `pudu buckify` composes them.

struct Workspace {
    graph: Graph,
    nodes: BTreeSet<String>,
    manifests: BTreeMap<String, Manifest>,
    entries: BTreeMap<String, Entry>,
    hoist: bool,
}

/// The fixture with `lockfile` (relative to it) in place of the configured
/// one: the platform view, the workspace manifests and the package table.
fn workspace(lockfile: &str) -> Workspace {
    let dir = Path::new(FIXTURE);
    let config_path = dir.join("pudu.toml");
    let config =
        Config::from_str(&read(config_path.to_str().unwrap()), &config_path).expect("config");
    assert_eq!(
        config.platforms.keys().collect::<Vec<_>>(),
        [PLATFORM],
        "the oracle covers exactly the fixture's configured platform"
    );

    let path = dir.join(lockfile);
    let (lockfile, _) =
        parse_lockfile(&read(path.to_str().unwrap()), &path).expect("lockfile parses");
    let graph = Graph::build(&lockfile).expect("graph builds");
    let (matrix, _) = prune(&graph, &config.platforms);
    let nodes = matrix.views[PLATFORM].nodes.clone();

    let manifests = workspace_importers(&graph)
        .into_iter()
        .map(|importer| {
            let manifest = read_manifest(dir, &importer).expect("manifest reads");
            (importer, manifest)
        })
        .collect();

    let table = dir.join(&config.third_party_dir).join("packages.toml");
    let entries = match pudu::packages::load(&table).expect("packages.toml loads") {
        Loaded::Present(t) => t.entries,
        other => panic!("packages.toml: {other:?}"),
    };
    Workspace {
        graph,
        nodes,
        manifests,
        entries,
        hoist: config.store.hoist,
    }
}

impl Workspace {
    /// `importer`'s tree, with its link-form workspace dependencies folded
    /// in when it has any (as `buckify::fold` decides).
    fn tree(&self, importer: &str, prod: bool) -> Tree {
        let kinds: &[RootKind] = if prod { &PROD_KINDS } else { &ALL_KINDS };
        let links = self
            .graph
            .roots
            .iter()
            .any(|r| r.importer == importer && r.link.is_some());
        let folded = links.then(|| fold(&self.graph, importer, &self.manifests).expect("folds"));
        let (graph, nodes) = match &folded {
            Some(f) => (&f.graph, self.nodes.union(&f.added).cloned().collect()),
            None => (&self.graph, self.nodes.clone()),
        };
        let spec = TreeSpec {
            importer,
            nodes: &nodes,
            kinds,
            hoist: self.hoist,
            manifests: &self.manifests,
        };
        build(graph, &self.entries, &spec)
    }
}

/// Every tree the fixture has: each importer, full and production-only.
fn each_tree() -> impl Iterator<Item = (&'static str, bool)> {
    IMPORTERS.into_iter().flat_map(|i| [(i, false), (i, true)])
}

fn label(importer: &str, prod: bool) -> String {
    format!("{importer} ({})", if prod { "prod" } else { "full" })
}

/// A tree's `links`, split by where they sit.
#[derive(Default)]
struct Links<'t> {
    /// Top-level name → target.
    top: BTreeMap<&'t str, &'t str>,
    /// The importer's `.bin` names.
    bins: BTreeSet<&'t str>,
    /// `<dir>/node_modules/<name>` → target, for sibling links.
    siblings: BTreeMap<&'t str, &'t str>,
    /// Alias → target in `.pnpm/node_modules/`.
    hoisted: BTreeMap<&'t str, &'t str>,
}

fn links(tree: &Tree) -> Links<'_> {
    let mut out = Links::default();
    for (dest, target) in &tree.links {
        let (dest, target) = (dest.as_str(), target.as_str());
        if let Some(name) = dest.strip_prefix(".bin/") {
            out.bins.insert(name);
        } else if let Some(alias) = dest.strip_prefix(".pnpm/node_modules/") {
            if !alias.starts_with(".bin/") {
                out.hoisted.insert(alias, target);
            }
        } else if let Some(path) = dest.strip_prefix(".pnpm/") {
            if !path.contains("/node_modules/.bin/") {
                out.siblings.insert(path, target);
            }
        } else {
            out.top.insert(dest, target);
        }
    }
    out
}

/// The store directories a tree places a package in.
fn placed_dirs(tree: &Tree) -> BTreeSet<&str> {
    tree.copies
        .keys()
        .chain(tree.workspace_copies.keys())
        .map(|dest| {
            dest.strip_prefix(".pnpm/")
                .and_then(|p| p.split_once('/'))
                .unwrap_or_else(|| panic!("copy destination {dest:?} is not in the store"))
                .0
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Test A.

#[test]
fn injected_trees_match_a_real_install() {
    let ws = workspace("oracle/pnpm-lock.injected.yaml");
    assert!(
        !ws.graph.nodes.values().all(|n| n.workspace.is_none()),
        "the injected lockfile has no workspace package nodes"
    );
    for (importer, prod) in each_tree() {
        let what = label(importer, prod);
        let oracle = install(prod);
        let tree = ws.tree(importer, prod);
        let got = links(&tree);

        let top: BTreeMap<&str, &str> = got
            .top
            .iter()
            .map(|(name, target)| (*name, store_relative(target)))
            .collect();
        let want_top: BTreeMap<&str, &str> = oracle
            .top
            .get(importer)
            .into_iter()
            .flatten()
            .map(|(n, t)| (n.as_str(), t.as_str()))
            .collect();
        assert_eq!(top, want_top, "{what}: top-level links");

        let want_bins: BTreeSet<&str> = oracle
            .bins
            .get(importer)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        assert_eq!(got.bins, want_bins, "{what}: .bin names");

        for dest in tree.copies.keys().chain(tree.workspace_copies.keys()) {
            let path = dest.strip_prefix(".pnpm/").unwrap();
            assert_eq!(
                oracle.store.get(path),
                Some(&StoreEntry::Dir),
                "{what}: pudu copies a package to {dest}"
            );
        }

        for (path, target) in &got.siblings {
            assert_eq!(
                oracle.store.get(*path),
                Some(&StoreEntry::Link(target.to_string())),
                "{what}: pudu links .pnpm/{path} -> {target}"
            );
        }

        let want_dirs = oracle.reachable_dirs(importer);
        let want_dirs: BTreeSet<&str> = want_dirs.iter().map(String::as_str).collect();
        assert_eq!(placed_dirs(&tree), want_dirs, "{what}: store directories");
    }
}

// ---------------------------------------------------------------------------
// Test B.

/// A workspace package's store directory name with its location and peer
/// suffix replaced: `lib@file+packages+lib_react@18.3.1` and
/// `lib@file+packages+lib` both give `lib@WORKSPACE`. Applied to every path
/// segment, so it rewrites destinations and link targets alike.
fn canonical(path: &str) -> String {
    path.split('/')
        .map(|segment| match segment.split_once("@file+") {
            Some((name, _)) => format!("{name}@WORKSPACE"),
            None => segment.to_string(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn canonical_tree(tree: &Tree) -> [BTreeMap<String, String>; 3] {
    let map = |m: &BTreeMap<String, String>| {
        m.iter()
            .map(|(k, v)| (canonical(k), canonical(v)))
            .collect::<BTreeMap<_, _>>()
    };
    [
        map(&tree.copies),
        map(&tree.workspace_copies),
        map(&tree.links),
    ]
}

#[test]
fn link_form_trees_equal_injected_trees() {
    let link = workspace("pnpm-lock.yaml");
    let injected = workspace("oracle/pnpm-lock.injected.yaml");
    assert!(
        link.graph.roots.iter().any(|r| r.link.is_some()),
        "the fixture's lockfile is not in the link form"
    );
    for (importer, prod) in each_tree() {
        let what = label(importer, prod);
        let [copies, workspace_copies, links] = canonical_tree(&link.tree(importer, prod));
        let [want_copies, want_workspace_copies, want_links] =
            canonical_tree(&injected.tree(importer, prod));
        assert_eq!(copies, want_copies, "{what}: copies");
        assert_eq!(
            workspace_copies, want_workspace_copies,
            "{what}: workspace copies"
        );
        assert_eq!(links, want_links, "{what}: links");
    }
}

// ---------------------------------------------------------------------------
// Hoisting.

#[test]
fn hoisted_aliases_agree_with_pnpm_where_they_can() {
    let ws = workspace("oracle/pnpm-lock.injected.yaml");
    let mut differs: Vec<(&str, bool, String)> = Vec::new();
    let mut compared = 0;
    for (importer, prod) in each_tree() {
        let what = label(importer, prod);
        let oracle = install(prod);
        let tree = ws.tree(importer, prod);
        let placed = placed_dirs(&tree);
        for (alias, target) in links(&tree).hoisted {
            assert!(
                placed.contains(target_dir(target)),
                "{what}: pudu hoists {alias} -> {target}, a directory the tree does not place"
            );
            let Some(theirs) = oracle.hoist.get(alias) else {
                continue;
            };
            // pnpm's target leaves the store (a workspace package it links
            // by name) or names a directory this tree does not place: the
            // two cannot be compared.
            if theirs.starts_with("../../") || !placed.contains(target_dir(theirs)) {
                continue;
            }
            compared += 1;
            if theirs != target {
                differs.push((importer, prod, alias.to_string()));
            }
        }
    }
    assert!(compared > 0, "no hoisted alias was compared with pnpm's");
    let allowed: Vec<(&str, bool, String)> = HOISTING_DIFFERS
        .iter()
        .map(|(importer, prod, alias, _)| (*importer, *prod, alias.to_string()))
        .collect();
    assert_eq!(
        differs, allowed,
        "hoisted aliases where pudu and pnpm differ, against the explained list"
    );
}

// ---------------------------------------------------------------------------
// The peer check.

#[test]
fn disagreeing_peers_are_refused() {
    let dir = Path::new(PEER_DISAGREEMENT);
    let path = dir.join("pnpm-lock.yaml");
    let (lockfile, _) =
        parse_lockfile(&read(path.to_str().unwrap()), &path).expect("lockfile parses");
    let graph = Graph::build(&lockfile).expect("graph builds");
    let manifests = workspace_importers(&graph)
        .into_iter()
        .map(|importer| {
            let manifest = read_manifest(dir, &importer).expect("manifest reads");
            (importer, manifest)
        })
        .collect();
    match fold(&graph, "packages/app", &manifests) {
        Err(WorkspaceError::PeerDisagreement {
            consumer,
            package,
            peer,
            consumer_version,
            package_version,
        }) => {
            assert_eq!(consumer, "packages/app");
            assert_eq!(package, "packages/lib");
            assert_eq!(peer, "react");
            assert_eq!(consumer_version, "18.3.1");
            assert_eq!(package_version, "18.2.0");
        }
        other => panic!("expected PeerDisagreement, got {other:?}"),
    }
}
