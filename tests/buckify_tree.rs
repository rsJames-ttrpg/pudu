//! Properties of the emitted `node_modules` trees, and of the buck2 fixture
//! that exercises them.
//!
//! `buck2 build` is not a gate for anything in this file. A dangling
//! `node_modules` symlink, a tree missing from a rule's hidden inputs and a
//! wrong `../` depth all build clean and fail only when Node runs (S5 design
//! §1.3), so the properties have to be asserted directly.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use pudu::buck::store::{self, Tree, TreeSpec};
use pudu::config::Platform;
use pudu::lock::graph::EdgeKind;
use pudu::lock::{Graph, RootKind, parse_lockfile};
use pudu::packages::{Entry, Loaded};
use pudu::platform::prune::prune;
use pudu::platform::{Cpu, Libc, Os};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/01-pure-js")
}

/// The fixture's own lockfile and package table, as `store::build` takes them.
fn fixture_graph() -> (Graph, BTreeMap<String, Entry>) {
    let lock_path = fixture_dir().join("pnpm-lock.yaml");
    let text = std::fs::read_to_string(&lock_path).expect("fixture lockfile is readable");
    let (lockfile, _) = parse_lockfile(&text, &lock_path).expect("fixture lockfile parses");
    let graph = Graph::build(&lockfile).expect("fixture lockfile resolves to a graph");

    // The real table, not a hand-written stand-in: `bin` is what produces the
    // `.bin/*` links, and those are the deepest relative targets in the tree.
    let table = match pudu::packages::load(&fixture_dir().join("third-party/js/packages.toml")) {
        Ok(Loaded::Present(t)) => t,
        other => panic!("fixture packages.toml must load as a current table, got {other:?}"),
    };
    (graph, table.entries)
}

/// Resolve `target` against `dest`'s parent directory, textually.
///
/// Textually, and not through the filesystem: these paths describe a tree
/// that does not exist yet, and `..` in them must be resolved the way the
/// path string says rather than the way a realpath would after following an
/// earlier symlink component. Returns `None` if the target climbs above the
/// tree root, which is itself a bug.
fn resolve(dest: &str, target: &str) -> Option<String> {
    let mut parts: Vec<&str> = dest.split('/').collect();
    parts.pop(); // the link's own name; a top-level dest leaves this empty
    for component in target.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            c => parts.push(c),
        }
    }
    Some(parts.join("/"))
}

/// Is `path` a copied package, or a file inside one?
///
/// A `.bin/*` link points *inside* a copy — at
/// `.pnpm/semver@7.6.3/node_modules/semver/bin/semver.js`, say — so an exact
/// hit is not the only way to be resolvable.
fn lands_in_a_copy(tree: &Tree, path: &str) -> bool {
    tree.copies.contains_key(path)
        || tree.copies.keys().any(|c| {
            path.len() > c.len() && path.starts_with(c) && path.as_bytes()[c.len()] == b'/'
        })
}

// ---------------------------------------------------------------------------
// The dangling-link sweep (TD-S5-04, TD-S5-05).
//
// A tree whose sibling link points at a package that was pruned away would
// dangle, and `buck2 build` accepts a dangling symlink silently, so the only
// gate is that pudu never emits one. The sweep therefore runs over every
// importer of the real workspace, in every platform's pruned view of it (the
// place a dangling link is most likely), as both the full and the production
// tree, with hoisting on.
//
// A sweep that examines fewer links than it should still passes, so each tree
// is also checked against the set of links it must contain, derived below
// from the graph, the bin tables and the hoisting rules, never from
// `store::build` or `store::hoist_plan`.
// ---------------------------------------------------------------------------

const REAL: &str = "tests/fixtures/lock/real";

fn real(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(REAL).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[derive(serde::Deserialize)]
struct Manifest {
    key: String,
    /// `null` where the bins live in `directories.bin`; no bins are linked.
    bin: Option<BTreeMap<String, String>>,
}

/// The real fixture's package table, built from the registry manifests the
/// oracle captured (`oracle/manifests.json`) rather than from a vendor pass.
fn real_entries() -> BTreeMap<String, Entry> {
    let manifests: Vec<Manifest> =
        serde_json::from_str(&real("oracle/manifests.json")).expect("manifests.json parses");
    manifests
        .into_iter()
        .map(|m| {
            let entry = Entry {
                url: String::new(),
                sha512: String::new(),
                sha256: String::new(),
                size: 0,
                root: "package".to_string(),
                bin: m.bin.unwrap_or_default(),
                has_install_script: false,
            };
            (m.key, entry)
        })
        .collect()
}

fn real_graph() -> Graph {
    let text = real("pnpm-lock.yaml");
    let (lockfile, _) =
        parse_lockfile(&text, Path::new("pnpm-lock.yaml")).expect("real lockfile parses");
    Graph::build(&lockfile).expect("real lockfile resolves to a graph")
}

/// The four oracle platforms, each as the surviving key set of its pruned view.
fn pruned_views(graph: &Graph) -> BTreeMap<String, BTreeSet<String>> {
    let p = |os, cpu, libc| Platform {
        os,
        cpu,
        libc,
        constraints: None,
    };
    let platforms = BTreeMap::from([
        (
            "linux-x64-gnu".to_string(),
            p(Os::Linux, Cpu::X64, Some(Libc::Glibc)),
        ),
        (
            "linux-x64-musl".to_string(),
            p(Os::Linux, Cpu::X64, Some(Libc::Musl)),
        ),
        (
            "linux-arm64-gnu".to_string(),
            p(Os::Linux, Cpu::Arm64, Some(Libc::Glibc)),
        ),
        ("darwin-arm64".to_string(), p(Os::Darwin, Cpu::Arm64, None)),
    ]);
    let (matrix, _) = prune(graph, &platforms);
    matrix
        .views
        .into_iter()
        .map(|(name, view)| (name, view.nodes))
        .collect()
}

/// The bin names each package (`<name>@<version>`) exposes.
type Bins = BTreeMap<String, BTreeSet<String>>;

fn bins_from(entries: &BTreeMap<String, Entry>) -> Bins {
    entries
        .iter()
        .map(|(k, e)| (k.clone(), e.bin.keys().cloned().collect()))
        .collect()
}

fn bins_of_node(bins: &Bins, node: &pudu::lock::graph::Node) -> BTreeSet<String> {
    bins.get(&format!("{}@{}", node.name, node.version))
        .cloned()
        .unwrap_or_default()
}

/// Whether a tree with these root kinds walks an edge. Written out here, from
/// the rule (production edges always, optional edges only when the tree has
/// optional roots), and not through `store::follows`.
fn walks(kinds: &[RootKind], kind: EdgeKind) -> bool {
    match kind {
        EdgeKind::Prod => true,
        EdgeKind::Optional => kinds.contains(&RootKind::Optional),
    }
}

/// The packages reachable from the given roots over the edges `kinds` walks,
/// staying inside `nodes`.
fn reach(
    graph: &Graph,
    nodes: &BTreeSet<String>,
    starts: Vec<String>,
    kinds: &[RootKind],
) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut todo: Vec<String> = starts.into_iter().filter(|k| nodes.contains(k)).collect();
    while let Some(key) = todo.pop() {
        if !seen.insert(key.clone()) {
            continue;
        }
        for e in &graph.nodes[&key].edges {
            if walks(kinds, e.kind) && nodes.contains(&e.target) {
                todo.push(e.target.clone());
            }
        }
    }
    seen
}

/// Every alias pnpm's hoisting could claim, lowercased, minus the
/// `preclaimed` names.
///
/// pnpm's plan is order-dependent in *which package* wins an alias, but not
/// in *which aliases* get a winner: every alias that is some installed
/// reachable package's dependency (or an importer's direct dependency) is
/// claimed by the first to ask, unless it was claimed up front. So the
/// alias set, and with it the number of hoisted links, falls out of the
/// graph without the plan. `preclaimed` is compared as written, not
/// lowercased, as pnpm compares it.
fn hoistable_aliases(
    graph: &Graph,
    installed: &BTreeSet<String>,
    importers: &[&str],
    kinds: &[RootKind],
    preclaimed: &BTreeSet<String>,
) -> BTreeMap<String, BTreeSet<String>> {
    // alias (lowercased) -> every package that is offered under it
    let mut offered: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut starts = Vec::new();
    for r in &graph.roots {
        let Some(t) = r.target.as_ref() else { continue };
        if importers.contains(&r.importer.as_str())
            && kinds.contains(&r.kind)
            && installed.contains(t)
        {
            offered
                .entry(r.link_name.to_lowercase())
                .or_default()
                .insert(t.clone());
            starts.push(t.clone());
        }
    }
    for key in reach(graph, installed, starts, kinds) {
        for e in &graph.nodes[&key].edges {
            if walks(kinds, e.kind) && installed.contains(&e.target) {
                offered
                    .entry(e.link_name.to_lowercase())
                    .or_default()
                    .insert(e.target.clone());
            }
        }
    }
    offered.retain(|alias, _| !preclaimed.contains(alias));
    offered
}

/// The link destinations one tree must contain, by term. Derived by walking
/// the graph; see `hoistable_aliases` for the hoisted terms.
///
/// Destinations are a set because that is what `Tree::links` is keyed by:
/// two packages exposing one bin name under one directory write one link.
fn expected_links(
    graph: &Graph,
    bins: &Bins,
    nodes: &BTreeSet<String>,
    importer: &str,
    kinds: &[RootKind],
) -> BTreeMap<&'static str, BTreeSet<String>> {
    let roots: Vec<_> = graph
        .roots
        .iter()
        .filter(|r| r.importer == importer && kinds.contains(&r.kind))
        .collect();
    let direct: Vec<String> = roots.iter().filter_map(|r| r.target.clone()).collect();
    let reachable = reach(graph, nodes, direct, kinds);

    let mut terms: BTreeMap<&'static str, BTreeSet<String>> = BTreeMap::new();
    let mut add = |term: &'static str, dest: String| {
        terms.entry(term).or_default().insert(dest);
    };

    // Surviving edges, and the bins of what they point at.
    for key in &reachable {
        let tn = &graph.nodes[key].target_name;
        for e in &graph.nodes[key].edges {
            if !walks(kinds, e.kind) || !nodes.contains(&e.target) {
                continue;
            }
            add(
                "sibling",
                format!(".pnpm/{tn}/node_modules/{}", e.link_name),
            );
            for bin in bins_of_node(bins, &graph.nodes[&e.target]) {
                add("sibling bin", format!(".pnpm/{tn}/node_modules/.bin/{bin}"));
            }
        }
    }

    // Roots, and the bins of what they point at.
    for r in &roots {
        let Some(t) = r.target.as_ref().filter(|t| nodes.contains(*t)) else {
            continue;
        };
        add("root", r.link_name.clone());
        for bin in bins_of_node(bins, &graph.nodes[t]) {
            add("root bin", format!(".bin/{bin}"));
        }
    }

    // Hoisted links, and the bins of whatever wins each alias.
    let preclaimed: BTreeSet<String> = roots
        .iter()
        .filter(|r| r.target.as_ref().is_none_or(|t| nodes.contains(t)))
        .map(|r| r.link_name.clone())
        .collect();
    for (alias, candidates) in hoistable_aliases(graph, nodes, &[importer], kinds, &preclaimed) {
        add("hoisted", format!(".pnpm/node_modules/{alias}"));
        // Which candidate wins is the plan's business. The bins are
        // independent of it only if every candidate exposes the same ones.
        let mut sets = candidates
            .iter()
            .map(|k| bins_of_node(bins, &graph.nodes[k]));
        let first = sets.next().unwrap_or_default();
        assert!(
            sets.all(|s| s == first),
            "{importer}: alias {alias} is offered by packages with different bins \
             ({candidates:?}); the hoisted bin term would depend on the winner"
        );
        for bin in first {
            add("hoisted bin", format!(".pnpm/node_modules/.bin/{bin}"));
        }
    }
    terms
}

/// Sweep one tree: every link must land in a copy, and the links present must
/// be exactly the links derived from the graph. Returns the links examined.
fn sweep_tree(
    label: &str,
    graph: &Graph,
    entries: &BTreeMap<String, Entry>,
    bins: &Bins,
    nodes: &BTreeSet<String>,
    importer: &str,
    kinds: &[RootKind],
) -> usize {
    let spec = TreeSpec {
        importer,
        nodes,
        kinds,
        hoist: true,
    };
    let tree = store::build(graph, entries, &spec);

    let mut checked = 0usize;
    for (dest, target) in &tree.links {
        let resolved = resolve(dest, target).unwrap_or_else(|| {
            panic!("{label}/{importer}: link {dest} -> {target} climbs above the tree root")
        });
        assert!(
            lands_in_a_copy(&tree, &resolved),
            "{label}/{importer}: link {dest} -> {target} resolves to {resolved}, \
             which is neither a copied package nor a path inside one; \
             it would dangle, and a dangling link builds clean"
        );
        checked += 1;
    }

    let terms = expected_links(graph, bins, nodes, importer, kinds);
    let expected: BTreeSet<String> = terms.values().flatten().cloned().collect();
    // pnpm lowercases an alias before claiming it, so two aliases that differ
    // only in case share one hoisted link; compare those without case.
    let fold = |d: &str| {
        if d.starts_with(".pnpm/node_modules/") && !d.starts_with(".pnpm/node_modules/.bin/") {
            d.to_lowercase()
        } else {
            d.to_string()
        }
    };
    let actual: BTreeSet<String> = tree.links.keys().map(|d| fold(d)).collect();
    let missing: Vec<_> = expected.difference(&actual).collect();
    let extra: Vec<_> = actual.difference(&expected).collect();
    let counts: Vec<String> = terms
        .iter()
        .map(|(t, s)| format!("{t}={}", s.len()))
        .collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "{label}/{importer} ({counts:?}): the tree lacks {} derived links {missing:#?} \
         and has {} that were not derived {extra:#?}",
        missing.len(),
        extra.len(),
    );
    assert_eq!(
        checked,
        expected.len(),
        "{label}/{importer} ({counts:?}): the sweep examined {checked} links, \
         but {} are derived from the graph",
        expected.len(),
    );
    checked
}

fn importers_of(graph: &Graph) -> BTreeSet<String> {
    graph.roots.iter().map(|r| r.importer.clone()).collect()
}

const FULL: [RootKind; 3] = [RootKind::Prod, RootKind::Dev, RootKind::Optional];
const PROD: [RootKind; 2] = [RootKind::Prod, RootKind::Optional];

#[test]
fn no_link_target_is_missing_from_the_copies_map() {
    // The small fixture, unpruned.
    let (graph, entries) = fixture_graph();
    let bins = bins_from(&entries);
    let all: BTreeSet<String> = graph.nodes.keys().cloned().collect();
    let mut checked = 0usize;
    let mut hoisted = 0usize;
    for importer in importers_of(&graph) {
        for kinds in [&FULL[..], &PROD[..]] {
            checked += sweep_tree(
                "01-pure-js",
                &graph,
                &entries,
                &bins,
                &all,
                &importer,
                kinds,
            );
            hoisted += store::build(
                &graph,
                &entries,
                &TreeSpec {
                    importer: &importer,
                    nodes: &all,
                    kinds,
                    hoist: true,
                },
            )
            .links
            .keys()
            .filter(|k| k.starts_with(".pnpm/node_modules/"))
            .count();
        }
    }
    assert!(checked > 0, "the sweep examined no links at all");
    assert!(hoisted > 0, "the sweep examined no hoisted links");

    // The real workspace, in each platform's pruned view.
    let graph = real_graph();
    let entries = real_entries();
    let bins = bins_from(&entries);
    let importers = importers_of(&graph);
    assert_eq!(
        importers.len(),
        3,
        "the real fixture is a 3-importer workspace"
    );
    let views = pruned_views(&graph);
    assert_eq!(views.len(), 4);
    let mut trees = 0usize;
    let mut total = 0usize;
    for (platform, nodes) in &views {
        let mut per_platform = 0usize;
        for importer in &importers {
            for (name, kinds) in [("full", &FULL[..]), ("prod", &PROD[..])] {
                let n = sweep_tree(
                    &format!("{platform}/{name}"),
                    &graph,
                    &entries,
                    &bins,
                    nodes,
                    importer,
                    kinds,
                );
                trees += 1;
                per_platform += n;
            }
        }
        // An importer with no production roots has an empty production tree,
        // which the derived set agrees with; a whole platform must not be.
        assert!(per_platform > 0, "{platform}: the sweep examined no links");
        total += per_platform;
    }
    assert_eq!(trees, 24, "4 platforms x 3 importers x full/prod");
    assert!(total > 0);
}

/// The alias formula is checked against pnpm itself: over the whole
/// workspace, as the captured oracle was made, it must name exactly the
/// aliases pnpm hoisted.
#[test]
fn the_derived_hoisted_alias_set_matches_pnpms_own_hoisted_directory() {
    let graph = real_graph();
    let importers: Vec<String> = importers_of(&graph).into_iter().collect();
    let importers: Vec<&str> = importers.iter().map(String::as_str).collect();
    let skip: BTreeSet<String> = real("oracle/engine-excluded.txt")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect();

    for (platform, view) in pruned_views(&graph) {
        let installed: BTreeSet<String> = view.difference(&skip).cloned().collect();
        for (prefix, kinds) in [("hoist", &FULL[..]), ("hoist-prod", &PROD[..])] {
            let file = format!("oracle/{prefix}-{platform}.txt");
            let want: BTreeSet<String> = real(&file)
                .lines()
                .filter_map(|l| l.split_once('\t'))
                .filter(|(_, target)| *target != "WORKSPACE")
                .map(|(alias, _)| alias.to_string())
                .collect();
            assert!(!want.is_empty(), "{file} is empty");
            // pnpm pre-claims the root importer's installed names only.
            let preclaimed: BTreeSet<String> = graph
                .roots
                .iter()
                .filter(|r| r.importer == "." && kinds.contains(&r.kind))
                .filter(|r| r.target.as_ref().is_none_or(|t| installed.contains(t)))
                .map(|r| r.link_name.clone())
                .collect();
            let got: BTreeSet<String> =
                hoistable_aliases(&graph, &installed, &importers, kinds, &preclaimed)
                    .into_keys()
                    .collect();
            let want: BTreeSet<String> = want.iter().map(|a| a.to_lowercase()).collect();
            assert_eq!(got, want, "{file}: derived aliases differ from pnpm's");
        }
    }
}

/// `tests/fixtures/buck/01-pure-js/third-party/js/toolchains.bzl` is a
/// hand-copy of what `pudu init` writes. Nothing regenerates it, so without
/// this the fixture can quietly stop testing the file users actually get.
#[test]
fn the_fixtures_toolchains_bzl_matches_what_init_writes() {
    let on_disk = std::fs::read_to_string(fixture_dir().join("third-party/js/toolchains.bzl"))
        .expect("fixture toolchains.bzl is readable");
    assert_eq!(
        on_disk,
        pudu::cli::init::TOOLCHAINS_BZL,
        "the fixture's toolchains.bzl has drifted from init's; re-copy the constant"
    );
}

/// And the fixture's `toolchains/BUCK` carries a hand-copy of the block
/// `pudu init` appends, for the fixture's own `third-party/js` label.
#[test]
fn the_fixtures_toolchains_buck_contains_inits_managed_block() {
    let on_disk = std::fs::read_to_string(fixture_dir().join("toolchains/BUCK"))
        .expect("fixture toolchains/BUCK is readable");
    let block = pudu::cli::toolchain::managed_block("@root//third-party/js:toolchains.bzl");
    assert!(
        on_disk.contains(&block),
        "the fixture's toolchains/BUCK has drifted from init's managed block.\n\
         expected to contain:\n{block}\nfound:\n{on_disk}"
    );
}

fn peer_instances_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/03-peer-instances")
}

/// The peer-instances fixture carries its own hand-copies of the same two
/// files; they must not drift from init's either.
#[test]
fn the_peer_instances_fixtures_toolchains_bzl_matches_what_init_writes() {
    let on_disk =
        std::fs::read_to_string(peer_instances_dir().join("third-party/js/toolchains.bzl"))
            .expect("fixture toolchains.bzl is readable");
    assert_eq!(
        on_disk,
        pudu::cli::init::TOOLCHAINS_BZL,
        "the fixture's toolchains.bzl has drifted from init's; re-copy the constant"
    );
}

#[test]
fn the_peer_instances_fixtures_toolchains_buck_contains_inits_managed_block() {
    let on_disk = std::fs::read_to_string(peer_instances_dir().join("toolchains/BUCK"))
        .expect("fixture toolchains/BUCK is readable");
    let block = pudu::cli::toolchain::managed_block("@root//third-party/js:toolchains.bzl");
    assert!(
        on_disk.contains(&block),
        "the fixture's toolchains/BUCK has drifted from init's managed block.\n\
         expected to contain:\n{block}\nfound:\n{on_disk}"
    );
}

fn platform_optional_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/buck/02-platform-optional")
}

/// And so does the platform-optional fixture.
#[test]
fn the_platform_optional_fixtures_toolchains_bzl_matches_what_init_writes() {
    let on_disk =
        std::fs::read_to_string(platform_optional_dir().join("third-party/js/toolchains.bzl"))
            .expect("fixture toolchains.bzl is readable");
    assert_eq!(
        on_disk,
        pudu::cli::init::TOOLCHAINS_BZL,
        "the fixture's toolchains.bzl has drifted from init's; re-copy the constant"
    );
}

#[test]
fn the_platform_optional_fixtures_toolchains_buck_contains_inits_managed_block() {
    let on_disk = std::fs::read_to_string(platform_optional_dir().join("toolchains/BUCK"))
        .expect("fixture toolchains/BUCK is readable");
    let block = pudu::cli::toolchain::managed_block("@root//third-party/js:toolchains.bzl");
    assert!(
        on_disk.contains(&block),
        "the fixture's toolchains/BUCK has drifted from init's managed block.\n\
         expected to contain:\n{block}\nfound:\n{on_disk}"
    );
}

#[cfg(test)]
mod resolve_tests {
    use super::resolve;

    /// The helper is the whole test's oracle, so its own `..` handling is
    /// pinned rather than assumed.
    #[test]
    fn a_sibling_target_resolves_against_the_links_own_directory() {
        assert_eq!(
            resolve(
                ".pnpm/debug@4.3.4/node_modules/ms",
                "../../ms@2.1.2/node_modules/ms"
            )
            .as_deref(),
            Some(".pnpm/ms@2.1.2/node_modules/ms")
        );
    }

    #[test]
    fn a_top_level_target_resolves_against_the_tree_root() {
        assert_eq!(
            resolve("debug", ".pnpm/debug@4.3.4/node_modules/debug").as_deref(),
            Some(".pnpm/debug@4.3.4/node_modules/debug")
        );
    }

    #[test]
    fn climbing_above_the_tree_root_is_not_a_path() {
        assert_eq!(resolve("debug", "../../elsewhere"), None);
    }
}
