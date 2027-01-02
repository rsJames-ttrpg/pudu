//! The pnpm store layout, as two flat maps.
//!
//! This is pudu's own logic rather than Buck's: the instance graph goes in,
//! and what comes out describes a directory tree — which packages are
//! materialized where, and which relative symlinks join them. Rendering it
//! as Starlark is `emit`'s job; this module never sees a label.
//!
//! Every symlink target is relative, and its `../` count is derived from the
//! link's own path rather than being a constant. A scoped package occupies
//! two path segments, so a link naming one sits a directory deeper than a
//! link naming an unscoped package and must climb one level further. Getting
//! that wrong yields a dangling symlink, which `buck2 build` accepts
//! silently — the failure surfaces only when Node runs (S5 design §1.3).
//!
//! Only nodes reachable from `importer`'s own roots are materialized:
//! walking `graph.nodes[k].edges` from those roots, skipping any target not
//! in the surviving `nodes` set. A package that sits in `nodes` (survives
//! pruning for this platform) but that nothing in this importer's graph
//! actually depends on gets neither a copy nor sibling links — S5 design
//! §3.

use std::collections::{BTreeMap, BTreeSet};

use crate::fixup::load::Replacement;
use crate::lock::graph::{EdgeKind, Graph, Node, RootKind};
use crate::lock::snapshot_key::target_name;
use crate::packages::Entry;
use crate::workspace::Manifest;

/// One importer's store layout.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tree {
    /// Destination path in the tree → package key (`<name>@<version>`, the
    /// `packages.toml` key) whose extracted package is copied there. Several
    /// peer instances of one package share that one extraction.
    pub copies: BTreeMap<String, String>,
    /// Destination path in the tree → importer key of the workspace package
    /// placed there. Its files come from that importer's Buck target, not
    /// from the package table, so it is never also in `copies`.
    pub workspace_copies: BTreeMap<String, String>,
    /// Destination path in the tree → Buck label of a package a fixup's
    /// `replace_with` supplies. An ordinary lockfile node at its ordinary
    /// store path, so never also in `copies`; rendered with the workspace
    /// copies, as the same kind of dependency.
    pub replaced_copies: BTreeMap<String, String>,
    /// Destination path in the tree → relative symlink target.
    pub links: BTreeMap<String, String>,
    /// The `<name>@<version>` of every npm package placed here, copied or
    /// replaced; the packages whose fixups' `runtime_env` and `extra_deps`
    /// travel with the tree. Workspace packages are not here.
    pub packages: BTreeSet<String>,
    /// Variables the packages here need wherever Node runs with the tree.
    pub runtime_env: BTreeMap<String, String>,
    /// Buck labels that must be present wherever Node runs with the tree.
    pub extra_deps: BTreeSet<String>,
}

/// `n` levels of `../`, or the empty string for zero.
fn up(n: usize) -> String {
    "../".repeat(n)
}

/// How many path segments a `node_modules/` entry name occupies.
///
/// One for `ms`, two for `@jridgewell/set-array`. This is the whole reason
/// the `../` count cannot be a constant.
fn segments(link_name: &str) -> usize {
    link_name.split('/').count()
}

/// Where a package's own directory lives inside the virtual store.
fn store_path(key: &str, dir: &str) -> String {
    format!(".pnpm/{}/node_modules/{dir}", target_name(key))
}

/// The bins a package exposes, as `(bin_name, path_within_the_package)`.
///
/// The package table is keyed `<name>@<version>`, not by snapshot key, so a
/// peer-suffixed instance looks its bins up by its package's key. A
/// workspace package has no row there; its bins come from its manifest, and
/// one with no manifest has none. A replaced package has no row either: its
/// bins are its fixup's.
fn bins_of<'a>(
    entries: &'a BTreeMap<String, Entry>,
    spec: &TreeSpec<'a>,
    node: &Node,
) -> impl Iterator<Item = (&'a String, &'a String)> {
    let package = format!("{}@{}", node.name, node.version);
    let bins = match &node.workspace {
        Some(importer) => spec.manifests.get(importer).map(|m| &m.bin),
        None => match spec.replaced.get(&package) {
            Some(r) => Some(&r.bin),
            None => entries.get(&package).map(|e| &e.bin),
        },
    };
    bins.into_iter().flatten()
}

/// pnpm's answer when two packages put the same bin name in one `.bin`
/// directory: `Greater` if `a`'s bin is linked over `b`'s.
///
/// A port of `compareCommandsInConflict` in `@pnpm/link-bins` (pnpm
/// 10.21.0's `dist/pnpm.cjs`), which every `.bin` directory goes through —
/// an importer's own, a package's dependencies', and the hoisted one:
///
/// ```js
/// if (a.ownName && !b.ownName) return 1;
/// if (!a.ownName && b.ownName) return -1;
/// if (a.pkgName !== b.pkgName) return a.pkgName.localeCompare(b.pkgName);
/// return semver.compare(a.pkgVersion, b.pkgVersion);
/// ```
///
/// So the package named like the bin wins; then the package name that
/// collates last; then the higher version. `ownName` compares the bin name
/// with the package's own name, never the alias it is installed under, so
/// `@scope/tool` does not own `tool`.
fn compare_bin_claims(bin_name: &str, a: &Node, b: &Node) -> std::cmp::Ordering {
    let owns = |n: &Node| n.name == bin_name;
    owns(a)
        .cmp(&owns(b))
        .then_with(|| {
            if a.name == b.name {
                std::cmp::Ordering::Equal
            } else {
                collate(&a.name, &b.name)
            }
        })
        .then_with(|| compare_versions(&a.version, &b.version))
}

/// `a.localeCompare(b)` for package names, as V8's ICU collation orders
/// them under the root (and English) locale.
///
/// Each character npm allows in a package name (`a-z A-Z 0-9 - . _ ~ ! * '
/// ( )`, plus `@` and `/` in a scoped name) has its own primary weight in
/// the order `_ - ! . ' ( ) @ * / ~`, then the digits, then the letters, with
/// a letter's two cases equal. Strings are compared on those weights first,
/// a prefix before the longer string, and only when they tie, on case, lower
/// before upper. No two of those characters contract or expand, so this is
/// exact for them; the table was checked against node's `localeCompare`.
///
/// Limits, stated rather than guessed at: any other character (none is valid
/// in a package name published today) sorts after all of these, by code
/// point, which ICU need not agree with; and pnpm collates under the
/// process's locale, where a few locales reorder letters (Danish `aa`,
/// Estonian `z`), which this does not follow.
fn collate(a: &str, b: &str) -> std::cmp::Ordering {
    const PUNCTUATION: &str = "_-!.'()@*/~";
    let weight = |c: char| -> (u32, bool) {
        if let Some(i) = PUNCTUATION.find(c) {
            (i as u32, false)
        } else if c.is_ascii_digit() {
            (PUNCTUATION.len() as u32 + (c as u32 - '0' as u32), false)
        } else if c.is_ascii_alphabetic() {
            let lower = c.to_ascii_lowercase();
            (
                PUNCTUATION.len() as u32 + 10 + (lower as u32 - 'a' as u32),
                c.is_ascii_uppercase(),
            )
        } else {
            (1000 + c as u32, false)
        }
    };
    let primary = |s: &str| s.chars().map(|c| weight(c).0).collect::<Vec<_>>();
    let case = |s: &str| s.chars().map(|c| weight(c).1).collect::<Vec<_>>();
    primary(a)
        .cmp(&primary(b))
        .then_with(|| case(a).cmp(&case(b)))
}

/// `semver.compare(a, b)`: precedence by major, minor and patch, then a
/// version without a prerelease above one with, then the prerelease
/// identifiers one by one (numeric ones numerically and below alphanumeric
/// ones, which compare as ASCII), more identifiers above fewer. Build
/// metadata is ignored.
///
/// pnpm compares the `version` in each package's manifest, which is ordinary
/// semver even for a git or tarball package. Pudu has only the lockfile's
/// version for a node: for a git or tarball dependency that is the version
/// part of its snapshot key, a URL-like string, and for a folded workspace
/// package it is `file:<importer>`. For such a package this tie-break can
/// therefore differ from pnpm's. To stay a total order, every version that
/// does not parse as semver ranks below every one that does, and two that
/// do not parse compare as plain strings.
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn parse(v: &str) -> Option<([u64; 3], Vec<&str>)> {
        let v = v.split_once('+').map_or(v, |(v, _)| v);
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, p.split('.').collect()),
            None => (v, Vec::new()),
        };
        let mut nums = core.split('.').map(|n| n.parse::<u64>().ok());
        let parsed = [nums.next()??, nums.next()??, nums.next()??];
        nums.next().is_none().then_some((parsed, pre))
    }
    let ((ca, pa), (cb, pb)) = match (parse(a), parse(b)) {
        (Some(x), Some(y)) => (x, y),
        (Some(_), None) => return Ordering::Greater,
        (None, Some(_)) => return Ordering::Less,
        (None, None) => return a.cmp(b),
    };
    ca.cmp(&cb)
        .then_with(|| match (pa.is_empty(), pb.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (x, y) in pa.iter().zip(&pb) {
                    let o = match (x.parse::<u64>(), y.parse::<u64>()) {
                        (Ok(x), Ok(y)) => x.cmp(&y),
                        (Ok(_), Err(_)) => Ordering::Less,
                        (Err(_), Ok(_)) => Ordering::Greater,
                        (Err(_), Err(_)) => x.cmp(y),
                    };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                pa.len().cmp(&pb.len())
            }
        })
}

/// Link `dest`, a bin of `node`'s named `bin_name`, unless a package that
/// pnpm prefers (`compare_bin_claims`) already holds it. `claims` remembers
/// which package each bin link came from. On a tie (the same package and
/// version) the first claim stays, as in pnpm's `reduce`.
fn link_bin<'g>(
    tree: &mut Tree,
    claims: &mut BTreeMap<String, &'g Node>,
    dest: String,
    target: String,
    bin_name: &str,
    node: &'g Node,
) {
    if let Some(held) = claims.get(&dest)
        && compare_bin_claims(bin_name, node, held) != std::cmp::Ordering::Greater
    {
        return;
    }
    claims.insert(dest.clone(), node);
    tree.links.insert(dest, target);
}

/// Whether a tree of these root `kinds` follows an edge of this kind.
///
/// Production edges always; optional edges only when the tree has optional
/// roots (pnpm's `--no-optional` leaves them out). The copy set, the sibling
/// links and the hoist plan all ask this one question, so a link never names
/// a package the tree did not copy.
fn follows(kinds: &[RootKind], edge: EdgeKind) -> bool {
    edge == EdgeKind::Prod || kinds.contains(&RootKind::Optional)
}

/// The snapshot keys reachable from `importer`'s roots of the given `kinds`,
/// walking the edges `follows` allows and stopping at anything absent from
/// `nodes`.
///
/// The graph contains cycles (normal in real lockfiles — see
/// `graph::find_cycles`), so this tracks a visited set rather than
/// recursing unguarded.
fn reachable(
    graph: &Graph,
    nodes: &BTreeSet<String>,
    importer: &str,
    kinds: &[RootKind],
) -> BTreeSet<String> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<&str> = graph
        .roots
        .iter()
        .filter(|r| r.importer == importer && kinds.contains(&r.kind))
        .filter_map(|r| r.target.as_deref())
        .filter(|k| nodes.contains(*k))
        .collect();

    while let Some(key) = stack.pop() {
        if !seen.insert(key.to_string()) {
            continue;
        }
        let Some(node) = graph.nodes.get(key) else {
            continue;
        };
        for edge in node.edges.iter().filter(|e| follows(kinds, e.kind)) {
            if nodes.contains(&edge.target) && !seen.contains(&edge.target) {
                stack.push(&edge.target);
            }
        }
    }

    seen
}

/// The top-level link names `build` cannot place for this importer, even
/// once its workspace dependencies are folded in.
///
/// That is a `link:` root to a directory that is not an importer in the
/// lockfile: it has neither a `Root::target` nor a `Root::link`, so there is
/// nothing to point a symlink at, and `build` omits it. A tree missing a
/// top-level entry builds green and fails only when Node runs, as a
/// `MODULE_NOT_FOUND`, so `buckify` warns on whatever this returns. A `link:`
/// to an importer is not listed: `workspace::fold` gives it a target.
pub fn unresolved_links(graph: &Graph, importer: &str) -> Vec<String> {
    graph
        .roots
        .iter()
        .filter(|r| r.importer == importer && r.target.is_none() && r.link.is_none())
        .map(|r| r.link_name.clone())
        .collect()
}

/// What one tree is built from.
pub struct TreeSpec<'a> {
    /// The importer whose `node_modules` this is.
    pub importer: &'a str,
    /// The snapshot keys that survive pruning on the tree's platform.
    pub nodes: &'a BTreeSet<String>,
    /// Which of the importer's roots the tree has.
    pub kinds: &'a [RootKind],
    /// Whether to emit pnpm's hoisted `.pnpm/node_modules` (§5).
    pub hoist: bool,
    /// Importer key → its `package.json`, for each workspace package a tree
    /// may place. A workspace package's bins come from here.
    pub manifests: &'a BTreeMap<String, Manifest>,
    /// `<name>@<version>` → what supplies a package a fixup replaces.
    pub replaced: &'a BTreeMap<String, Replacement>,
}

/// A node's installed children in pnpm's order: production edges, then
/// (when the plan includes optional dependencies) optional ones, each in
/// link-name order. This is `{ ...dependencies, ...optionalDependencies }`
/// in `lockfileToDepGraph`, over a lockfile whose keys are sorted; a child
/// pnpm skipped is left out of a node's children there, as here.
fn children<'g>(
    graph: &'g Graph,
    installed: &'g BTreeSet<String>,
    key: &str,
    include_optional: bool,
) -> impl Iterator<Item = (&'g str, &'g str)> {
    let edges = graph
        .nodes
        .get(key)
        .map(|n| n.edges.as_slice())
        .unwrap_or(&[]);
    let prod = edges.iter().filter(|e| e.kind == EdgeKind::Prod);
    let optional = edges
        .iter()
        .filter(move |e| include_optional && e.kind == EdgeKind::Optional);
    prod.chain(optional)
        .filter(|e| installed.contains(&e.target))
        .map(|e| (e.link_name.as_str(), e.target.as_str()))
}

/// pnpm's private hoisting plan: alias → snapshot key. Pure.
///
/// `installed` is the set pnpm would install: a tree's surviving keys. pnpm
/// plans over its installed graph, so a skipped package is invisible here —
/// it is not walked through and does not claim its alias, which goes to the
/// next candidate instead (design §5.2).
///
/// A port of `getHoistedDependencies` (`pkg-manager/hoist`, pnpm 10.21.0)
/// with its `graphWalker`, checked against real installs by
/// `tests/hoist_oracle.rs`. In order:
///
/// 1. A pseudo-node at depth -1 whose children are every importer's direct
///    dependencies, first alias wins, in importer order and, within one,
///    dev, then production, then optional.
/// 2. The walker. Depth 0 is every direct dependency. Computing a node's
///    step marks its unvisited children visited, and a step's own children
///    are walked to the bottom before the next sibling step, so a node's
///    depth is where this order first reaches it, not its shortest distance
///    from a root.
/// 3. Nodes sorted by depth, then by pnpm's node id: the package directory,
///    `<store dir>/node_modules/<name>`, compared as plain strings.
/// 4. The claimed set starts as `preclaimed`, unlowercased. Each node's
///    children, in order, claim their alias lowercased if it is free.
///
/// Workspace (`link:`) roots have no snapshot key and take no part, as
/// pnpm's walker drops them for not being in its graph. pnpm does link
/// workspace packages into the hoisted directory by name; that is outside
/// this plan (the oracle marks those lines `WORKSPACE`).
pub fn hoist_plan(
    graph: &Graph,
    installed: &BTreeSet<String>,
    importers: &[&str],
    kinds: &[RootKind],
    preclaimed: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    let include_optional = follows(kinds, EdgeKind::Optional);

    // Every direct dependency, in the order pnpm spreads them:
    // `{ ...devDependencies, ...dependencies, ...optionalDependencies }`.
    let mut direct: Vec<(&str, &str)> = Vec::new();
    for importer in importers {
        for kind in [RootKind::Dev, RootKind::Prod, RootKind::Optional] {
            if !kinds.contains(&kind) {
                continue;
            }
            let mut roots: Vec<_> = graph
                .roots
                .iter()
                .filter(|r| r.importer == *importer && r.kind == kind)
                .collect();
            roots.sort_by(|a, b| a.link_name.cmp(&b.link_name));
            direct.extend(roots.into_iter().filter_map(|r| {
                let target = r.target.as_deref()?;
                installed
                    .contains(target)
                    .then_some((r.link_name.as_str(), target))
            }));
        }
    }

    // Step 1: the pseudo-node's children, first alias wins.
    let mut seen_alias: BTreeSet<&str> = BTreeSet::new();
    let pseudo: Vec<(&str, &str)> = direct
        .iter()
        .filter(|(alias, _)| seen_alias.insert(alias))
        .copied()
        .collect();

    // Step 2: the walker. `steps` is a stack standing in for pnpm's
    // recursion: a step's child steps are pushed in reverse so the first is
    // walked, to the bottom, before the second.
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let start: Vec<&str> = direct
        .iter()
        .map(|(_, target)| *target)
        .filter(|key| visited.insert(key))
        .collect();
    let mut order: Vec<(usize, &str)> = Vec::new();
    let mut steps: Vec<(usize, Vec<&str>)> = vec![(0, start)];
    while let Some((depth, nodes)) = steps.pop() {
        let mut next: Vec<Vec<&str>> = Vec::with_capacity(nodes.len());
        for key in nodes {
            order.push((depth, key));
            next.push(
                children(graph, installed, key, include_optional)
                    .map(|(_, target)| target)
                    .filter(|target| visited.insert(target))
                    .collect(),
            );
        }
        steps.extend(next.into_iter().rev().map(|s| (depth + 1, s)));
    }

    // Step 3.
    // A key the graph lacks has no directory to order by and no children.
    let mut order: Vec<(usize, String, &str)> = order
        .into_iter()
        .filter_map(|(d, k)| {
            let node = graph.nodes.get(k)?;
            Some((
                d,
                format!("{}/node_modules/{}", node.target_name, node.name),
                k,
            ))
        })
        .collect();
    order.sort();

    // Step 4.
    let mut claimed: BTreeSet<String> = preclaimed.clone();
    let mut plan: BTreeMap<String, String> = BTreeMap::new();
    let mut claim = |alias: &str, target: &str| {
        let lowered = alias.to_lowercase();
        if claimed.contains(&lowered) {
            return;
        }
        claimed.insert(lowered);
        plan.insert(alias.to_string(), target.to_string());
    };
    for (alias, target) in pseudo {
        claim(alias, target);
    }
    for (_, _, key) in order {
        for (alias, target) in children(graph, installed, key, include_optional) {
            claim(alias, target);
        }
    }
    plan
}

/// [`build`] with each `(dependent snapshot key, link name)` in `omit`
/// removed from the graph first: no sibling link, no bins seen through it, no
/// reachability and no hoisting through that edge. A dependency reachable
/// another way stays.
pub fn build_without(
    graph: &Graph,
    entries: &BTreeMap<String, Entry>,
    spec: &TreeSpec,
    omit: &BTreeSet<(String, String)>,
) -> Tree {
    if omit.is_empty() {
        return build(graph, entries, spec);
    }
    let mut g = graph.clone();
    for (key, link) in omit {
        if let Some(n) = g.nodes.get_mut(key) {
            n.edges.retain(|e| e.link_name != *link);
        }
    }
    build(&g, entries, spec)
}

pub fn build(graph: &Graph, entries: &BTreeMap<String, Entry>, spec: &TreeSpec) -> Tree {
    let (nodes, importer) = (spec.nodes, spec.importer);
    let mut tree = Tree::default();
    let reachable = reachable(graph, nodes, importer, spec.kinds);
    // Which package each `.bin` link came from, so a later package with the
    // same bin name replaces it only where pnpm would.
    let mut claims: BTreeMap<String, &Node> = BTreeMap::new();

    // Copies and sibling links, one pass over the reachable nodes.
    for key in &reachable {
        let Some(node) = graph.nodes.get(key) else {
            continue;
        };
        let dest = store_path(key, &node.name);
        let package = format!("{}@{}", node.name, node.version);
        match &node.workspace {
            Some(importer) => tree.workspace_copies.insert(dest, importer.clone()),
            None => {
                tree.packages.insert(package.clone());
                match spec.replaced.get(&package) {
                    Some(r) => tree.replaced_copies.insert(dest, r.label.clone()),
                    None => tree.copies.insert(dest, package),
                }
            }
        };

        for edge in node.edges.iter().filter(|e| follows(spec.kinds, e.kind)) {
            let Some(target) = graph.nodes.get(&edge.target) else {
                continue;
            };
            if !nodes.contains(&edge.target) {
                continue;
            }
            // A dependency named like the package itself cannot sit beside
            // it, where the package's own directory is; pnpm links it inside
            // the package's own `node_modules/` instead (`linkAllPkgs`'
            // `selfDep`, pnpm 10.21.0).
            let within = if edge.link_name == node.name {
                format!("{0}/node_modules/{0}", node.name)
            } else {
                edge.link_name.clone()
            };
            let dest = format!(".pnpm/{}/node_modules/{within}", target_name(key));
            // From the link's own directory, climb to `.pnpm/`: two levels
            // for the `<tn>/node_modules/` pair, plus one more for each
            // segment of the path below it but the link's own name.
            let climb = 2 + segments(&within) - 1;
            tree.links.insert(
                dest,
                format!(
                    "{}{}/node_modules/{}",
                    up(climb),
                    target_name(&edge.target),
                    target.name
                ),
            );

            // A package's dependencies' bins are linked inside the package's
            // own directory, at `<name>/node_modules/.bin/`, not beside it
            // (pnpm 10.21.0). Below `.pnpm/` that is `<tn>`, `node_modules`,
            // the one or two segments of `<name>`, `node_modules`, `.bin`.
            for (bin_name, bin_path) in bins_of(entries, spec, target) {
                link_bin(
                    &mut tree,
                    &mut claims,
                    format!(
                        "{}/node_modules/.bin/{bin_name}",
                        store_path(key, &node.name)
                    ),
                    format!(
                        "{}{}/node_modules/{}/{bin_path}",
                        up(4 + segments(&node.name)),
                        target_name(&edge.target),
                        target.name
                    ),
                    bin_name,
                    target,
                );
            }
        }
    }

    // Top-level links, one per root of this importer.
    for root in &graph.roots {
        if root.importer != importer || !spec.kinds.contains(&root.kind) {
            continue;
        }
        let Some(key) = &root.target else {
            continue;
        };
        if !nodes.contains(key) || !reachable.contains(key) {
            continue;
        }
        let Some(node) = graph.nodes.get(key) else {
            continue;
        };
        let climb = segments(&root.link_name) - 1;
        tree.links.insert(
            root.link_name.clone(),
            format!("{}{}", up(climb), store_path(key, &node.name)),
        );

        // A direct dependency's bins go in the importer's own `.bin/`, one
        // level below the tree root.
        for (bin_name, bin_path) in bins_of(entries, spec, node) {
            link_bin(
                &mut tree,
                &mut claims,
                format!(".bin/{bin_name}"),
                format!("{}{}/{bin_path}", up(1), store_path(key, &node.name)),
                bin_name,
                node,
            );
        }
    }

    if spec.hoist {
        hoist_into(&mut tree, &mut claims, graph, entries, spec, &reachable);
    }

    tree
}

/// `importer`'s root link names of the given `kinds`, leaving out any root
/// whose package is not installed. A workspace (`link:`) root stays in.
/// This is what pnpm pre-claims for the root importer.
fn installed_root_names(
    graph: &Graph,
    importer: &str,
    kinds: &[RootKind],
    installed: &BTreeSet<String>,
) -> BTreeSet<String> {
    graph
        .roots
        .iter()
        .filter(|r| r.importer == importer && kinds.contains(&r.kind))
        .filter(|r| r.target.as_ref().is_none_or(|t| installed.contains(t)))
        .map(|r| r.link_name.clone())
        .collect()
}

/// The hoisted directory, `.pnpm/node_modules/`, for one tree (design §5).
///
/// Planned over this importer's own roots and the platform's surviving
/// keys, with the importer's own root link names pre-claimed — those pnpm
/// would install, as its `currentSpecifiers` holds only those.
fn hoist_into<'g>(
    tree: &mut Tree,
    claims: &mut BTreeMap<String, &'g Node>,
    graph: &'g Graph,
    entries: &BTreeMap<String, Entry>,
    spec: &TreeSpec,
    reachable: &BTreeSet<String>,
) {
    let preclaimed = installed_root_names(graph, spec.importer, spec.kinds, spec.nodes);
    let plan = hoist_plan(graph, spec.nodes, &[spec.importer], spec.kinds, &preclaimed);

    for (alias, key) in &plan {
        // The plan walks only installed nodes from this importer's roots,
        // so every target is already copied; the check keeps a slip in that
        // reasoning from becoming a dangling link, which builds clean.
        if !reachable.contains(key) {
            continue;
        }
        let Some(node) = graph.nodes.get(key) else {
            continue;
        };
        // From `.pnpm/node_modules/`, one level up per segment of the alias
        // reaches `.pnpm/`.
        tree.links.insert(
            format!(".pnpm/node_modules/{alias}"),
            format!(
                "{}{}/node_modules/{}",
                up(segments(alias)),
                target_name(key),
                node.name
            ),
        );

        // `.pnpm/node_modules/.bin/` is two levels below `.pnpm/`.
        for (bin_name, bin_path) in bins_of(entries, spec, node) {
            link_bin(
                tree,
                claims,
                format!(".pnpm/node_modules/.bin/{bin_name}"),
                format!(
                    "{}{}/node_modules/{}/{bin_path}",
                    up(2),
                    target_name(key),
                    node.name
                ),
                bin_name,
                node,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::lock::Graph;
    use crate::lock::types::Lockfile;
    use crate::packages::Entry;
    use crate::workspace::Manifest;

    /// A lockfile with one importer depending on `debug`, which depends on
    /// `ms`; plus a scoped package depending on a scoped package, and a
    /// package whose one dependency is an npm alias.
    fn lockfile() -> Lockfile {
        serde_norway::from_str(
            r#"
lockfileVersion: '9.0'
importers:
  .:
    dependencies:
      debug:
        specifier: 4.3.4
        version: 4.3.4
      '@jridgewell/gen-mapping':
        specifier: 0.3.5
        version: 0.3.5
      has-alias:
        specifier: 1.0.0
        version: 1.0.0
packages:
  debug@4.3.4:
    resolution: {integrity: sha512-x}
  ms@2.1.2:
    resolution: {integrity: sha512-x}
  '@jridgewell/gen-mapping@0.3.5':
    resolution: {integrity: sha512-x}
  '@jridgewell/set-array@1.2.1':
    resolution: {integrity: sha512-x}
  left-pad@1.3.0:
    resolution: {integrity: sha512-x}
  has-alias@1.0.0:
    resolution: {integrity: sha512-x}
  string-width@4.2.3:
    resolution: {integrity: sha512-x}
snapshots:
  debug@4.3.4:
    dependencies:
      ms: 2.1.2
  ms@2.1.2: {}
  '@jridgewell/gen-mapping@0.3.5':
    dependencies:
      '@jridgewell/set-array': 1.2.1
  '@jridgewell/set-array@1.2.1': {}
  left-pad@1.3.0: {}
  has-alias@1.0.0:
    dependencies:
      string-width-cjs: string-width@4.2.3
  string-width@4.2.3: {}
"#,
        )
        .unwrap()
    }

    /// Only `bin` is read from the table, so the rest is filler.
    fn entries(bins: &[(&str, &str, &str)]) -> BTreeMap<String, Entry> {
        let mut out: BTreeMap<String, Entry> = BTreeMap::new();
        for (key, name, path) in bins {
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

    const ALL_KINDS: &[RootKind] = &[RootKind::Prod, RootKind::Dev, RootKind::Optional];

    /// `build` for one importer with every root kind and no hoisting, the
    /// shape every test predating the hoisted directory is about.
    fn build_tree(
        graph: &Graph,
        nodes: &BTreeSet<String>,
        entries: &BTreeMap<String, Entry>,
        importer: &str,
    ) -> Tree {
        build(
            graph,
            entries,
            &TreeSpec {
                importer,
                nodes,
                kinds: ALL_KINDS,
                hoist: false,
                manifests: &BTreeMap::new(),
                replaced: &BTreeMap::new(),
            },
        )
    }

    /// The same, with the hoisted directory on.
    fn hoisted_tree(
        graph: &Graph,
        nodes: &BTreeSet<String>,
        entries: &BTreeMap<String, Entry>,
    ) -> Tree {
        build(
            graph,
            entries,
            &TreeSpec {
                importer: ".",
                nodes,
                kinds: ALL_KINDS,
                hoist: true,
                manifests: &BTreeMap::new(),
                replaced: &BTreeMap::new(),
            },
        )
    }

    fn omit_tree(graph: &Graph, omit: &[(&str, &str)], bins: &[(&str, &str, &str)]) -> Tree {
        let nodes = all_nodes(graph);
        let omit: BTreeSet<(String, String)> = omit
            .iter()
            .map(|(k, l)| (k.to_string(), l.to_string()))
            .collect();
        build_without(
            graph,
            &entries(bins),
            &TreeSpec {
                importer: ".",
                nodes: &nodes,
                kinds: ALL_KINDS,
                hoist: true,
                manifests: &BTreeMap::new(),
                replaced: &BTreeMap::new(),
            },
            &omit,
        )
    }

    /// `a -> b -> c`, `a` the importer's root, with `b` replaced.
    fn replaced_tree(bin: &[(&str, &str)]) -> Tree {
        let graph = graph_of(
            &[("a", "1.0.0")],
            &[
                ("a@1.0.0", &[("b", "1.0.0")]),
                ("b@1.0.0", &[("c", "1.0.0")]),
                ("c@1.0.0", &[]),
            ],
        );
        let replaced = BTreeMap::from([(
            "b@1.0.0".to_string(),
            Replacement {
                label: "//third-party/local:b".to_string(),
                bin: bin
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            },
        )]);
        build(
            &graph,
            &entries(&[("a@1.0.0", "a", "a.js")]),
            &TreeSpec {
                importer: ".",
                nodes: &all_nodes(&graph),
                kinds: ALL_KINDS,
                hoist: true,
                manifests: &BTreeMap::new(),
                replaced: &replaced,
            },
        )
    }

    #[test]
    fn a_replaced_package_is_placed_from_its_label_at_its_store_path() {
        let t = replaced_tree(&[]);
        let store = ".pnpm/b@1.0.0/node_modules/b";
        assert!(!t.copies.contains_key(store), "{:?}", t.copies);
        assert_eq!(
            t.replaced_copies.get(store),
            Some(&"//third-party/local:b".to_string())
        );
        assert!(t.workspace_copies.is_empty());
        assert!(t.copies.contains_key(".pnpm/a@1.0.0/node_modules/a"));
        assert!(t.copies.contains_key(".pnpm/c@1.0.0/node_modules/c"));
    }

    #[test]
    fn a_replaced_package_keeps_its_dependency_links() {
        let t = replaced_tree(&[]);
        assert_eq!(
            t.links.get(".pnpm/b@1.0.0/node_modules/c"),
            Some(&"../../c@1.0.0/node_modules/c".to_string())
        );
        assert_eq!(
            t.links.get(".pnpm/a@1.0.0/node_modules/b"),
            Some(&"../../b@1.0.0/node_modules/b".to_string())
        );
    }

    #[test]
    fn a_replaced_package_has_bins_only_from_its_fixup() {
        let none = replaced_tree(&[]);
        assert!(
            !none.links.keys().any(|k| k.contains(".bin/b")),
            "{:?}",
            none.links
        );
        let t = replaced_tree(&[("b", "bin/b.js")]);
        assert_eq!(
            t.links
                .get(".pnpm/a@1.0.0/node_modules/a/node_modules/.bin/b"),
            Some(&"../../../../../b@1.0.0/node_modules/b/bin/b.js".to_string())
        );
        assert_eq!(
            t.links.get(".pnpm/node_modules/.bin/b"),
            Some(&"../../b@1.0.0/node_modules/b/bin/b.js".to_string())
        );
    }

    /// `omit_deps`: a dependency reachable only through the omitted edge is
    /// not copied, linked, hoisted or put on a `.bin`.
    #[test]
    fn a_dependency_reachable_only_through_an_omitted_edge_is_absent() {
        let graph = graph_of(
            &[("a", "1.0.0")],
            &[("a@1.0.0", &[("b", "1.0.0")]), ("b@1.0.0", &[])],
        );
        let t = omit_tree(&graph, &[("a@1.0.0", "b")], &[("b@1.0.0", "b", "bin/b.js")]);
        assert!(
            t.copies
                .keys()
                .chain(t.links.keys())
                .chain(t.links.values())
                .all(|p| !p.contains("b@1.0.0")),
            "{t:?}"
        );
        assert!(t.links.keys().all(|k| !k.ends_with("/b")));
        assert!(t.copies.contains_key(".pnpm/a@1.0.0/node_modules/a"));
        // Without the omission it is there, so the assertions above bite.
        let plain = omit_tree(&graph, &[], &[("b@1.0.0", "b", "bin/b.js")]);
        assert!(plain.links.contains_key(".pnpm/a@1.0.0/node_modules/b"));
        assert!(plain.links.contains_key(".pnpm/node_modules/b"));
        assert!(
            plain
                .links
                .contains_key(".pnpm/a@1.0.0/node_modules/a/node_modules/.bin/b")
        );
    }

    /// Reachable another way: still copied and hoisted, but `a` has no link.
    #[test]
    fn a_dependency_another_package_needs_stays_and_is_hoisted() {
        let graph = graph_of(
            &[("a", "1.0.0"), ("c", "1.0.0")],
            &[
                ("a@1.0.0", &[("b", "1.0.0")]),
                ("c@1.0.0", &[("b", "1.0.0")]),
                ("b@1.0.0", &[]),
            ],
        );
        let t = omit_tree(&graph, &[("a@1.0.0", "b")], &[("b@1.0.0", "b", "bin/b.js")]);
        assert!(t.copies.contains_key(".pnpm/b@1.0.0/node_modules/b"));
        assert!(!t.links.contains_key(".pnpm/a@1.0.0/node_modules/b"));
        assert!(
            !t.links
                .contains_key(".pnpm/a@1.0.0/node_modules/a/node_modules/.bin/b")
        );
        assert!(t.links.contains_key(".pnpm/c@1.0.0/node_modules/b"));
        assert!(t.links.contains_key(".pnpm/node_modules/b"));
    }

    #[test]
    fn different_omit_sets_give_different_trees() {
        let graph = graph_of(
            &[("a", "1.0.0")],
            &[("a@1.0.0", &[("b", "1.0.0")]), ("b@1.0.0", &[])],
        );
        let linux = omit_tree(&graph, &[("a@1.0.0", "b")], &[]);
        let darwin = omit_tree(&graph, &[], &[]);
        assert_ne!(linux, darwin);
        assert!(!linux.copies.contains_key(".pnpm/b@1.0.0/node_modules/b"));
        assert!(darwin.copies.contains_key(".pnpm/b@1.0.0/node_modules/b"));
    }

    #[test]
    fn an_empty_omit_set_is_build() {
        let graph = Graph::build(&lockfile()).unwrap();
        let nodes: BTreeSet<String> = graph.nodes.keys().cloned().collect();
        let spec = TreeSpec {
            importer: ".",
            nodes: &nodes,
            kinds: ALL_KINDS,
            hoist: true,
            manifests: &BTreeMap::new(),
            replaced: &BTreeMap::new(),
        };
        let e = entries(&[("ms@2.1.2", "ms", "bin/ms.js")]);
        assert_eq!(
            build(&graph, &e, &spec),
            build_without(&graph, &e, &spec, &BTreeSet::new())
        );
    }

    /// A `bin` override is just different entries: the tree's `.bin` links
    /// follow it, in a dependent's own `.bin` and the hoisted one, and a bin
    /// the override no longer lists is gone.
    #[test]
    fn a_bin_override_changes_every_bin_link() {
        let graph = graph_of(
            &[("a", "1.0.0")],
            &[("a@1.0.0", &[("b", "1.0.0")]), ("b@1.0.0", &[])],
        );
        let nodes = all_nodes(&graph);
        let spec = TreeSpec {
            importer: ".",
            nodes: &nodes,
            kinds: ALL_KINDS,
            hoist: true,
            manifests: &BTreeMap::new(),
            replaced: &BTreeMap::new(),
        };
        let before = build(&graph, &entries(&[("b@1.0.0", "old", "bin/old.js")]), &spec);
        let after = build(&graph, &entries(&[("b@1.0.0", "new", "bin/new.js")]), &spec);
        for dir in [
            ".pnpm/a@1.0.0/node_modules/a/node_modules/.bin",
            ".pnpm/node_modules/.bin",
        ] {
            assert!(before.links.contains_key(&format!("{dir}/old")), "{dir}");
            assert!(!after.links.contains_key(&format!("{dir}/old")), "{dir}");
            let link = &after.links[&format!("{dir}/new")];
            assert!(
                link.ends_with("b@1.0.0/node_modules/b/bin/new.js"),
                "{link}"
            );
        }
    }

    fn tree() -> Tree {
        let graph = Graph::build(&lockfile()).unwrap();
        let nodes: BTreeSet<String> = graph.nodes.keys().cloned().collect();
        build_tree(&graph, &nodes, &entries(&[]), ".")
    }

    /// A one-importer graph from `.`'s dependencies and each snapshot's
    /// `(link name, value)` dependencies, with the `packages:` table filled
    /// in. No snapshot here carries a peer suffix, so a key is its own base.
    fn graph_of(roots: &[(&str, &str)], snapshots: &[(&str, &[(&str, &str)])]) -> Graph {
        let mut y = String::from("lockfileVersion: '9.0'\nimporters:\n  .:\n    dependencies:\n");
        for (name, version) in roots {
            y.push_str(&format!(
                "      '{name}':\n        specifier: '{version}'\n        version: '{version}'\n"
            ));
        }
        y.push_str("packages:\n");
        for (key, _) in snapshots {
            y.push_str(&format!(
                "  '{key}':\n    resolution: {{integrity: sha512-x}}\n"
            ));
        }
        y.push_str("snapshots:\n");
        for (key, deps) in snapshots {
            if deps.is_empty() {
                y.push_str(&format!("  '{key}': {{}}\n"));
                continue;
            }
            y.push_str(&format!("  '{key}':\n    dependencies:\n"));
            for (name, value) in *deps {
                y.push_str(&format!("      '{name}': '{value}'\n"));
            }
        }
        let lock: Lockfile = serde_norway::from_str(&y).unwrap();
        Graph::build(&lock).unwrap()
    }

    /// `.` depends on `a` and `z`. Through `a`: `c` (depth 1), `shared@2`,
    /// and a second `z`. Through `z`: `deep@1` and `shared@1`. Through `c`:
    /// `deep@2`, one level further down.
    fn hoist_graph() -> Graph {
        graph_of(
            &[("a", "1.0.0"), ("z", "1.0.0")],
            &[
                (
                    "a@1.0.0",
                    &[("c", "1.0.0"), ("shared", "2.0.0"), ("z", "2.0.0")],
                ),
                ("z@1.0.0", &[("deep", "1.0.0"), ("shared", "1.0.0")]),
                ("c@1.0.0", &[("deep", "2.0.0")]),
                ("z@2.0.0", &[]),
                ("deep@1.0.0", &[]),
                ("deep@2.0.0", &[]),
                ("shared@1.0.0", &[]),
                ("shared@2.0.0", &[]),
            ],
        )
    }

    /// `hoist_plan` the way `build` calls it for `.` with nothing pruned:
    /// `.`'s own root link names pre-claimed.
    fn plan_for_root(graph: &Graph) -> BTreeMap<String, String> {
        let installed = all_nodes(graph);
        let preclaimed = installed_root_names(graph, ".", ALL_KINDS, &installed);
        hoist_plan(graph, &installed, &["."], ALL_KINDS, &preclaimed)
    }

    fn all_nodes(graph: &Graph) -> BTreeSet<String> {
        graph.nodes.keys().cloned().collect()
    }

    #[test]
    fn a_transitive_dependency_is_hoisted_under_its_alias() {
        let graph = hoist_graph();
        assert_eq!(plan_for_root(&graph).get("c"), Some(&"c@1.0.0".to_string()));
        let t = hoisted_tree(&graph, &all_nodes(&graph), &entries(&[]));
        assert_eq!(
            t.links.get(".pnpm/node_modules/c"),
            Some(&"../c@1.0.0/node_modules/c".to_string())
        );
    }

    /// `a` depends on `z@2.0.0`, but `z` is the importer's own name for
    /// `z@1.0.0`, so the alias is taken before hoisting starts.
    #[test]
    fn a_direct_dependency_of_the_importer_is_not_hoisted() {
        let graph = hoist_graph();
        let plan = plan_for_root(&graph);
        assert!(!plan.contains_key("z"), "plan: {plan:?}");
        assert!(!plan.contains_key("a"), "plan: {plan:?}");
        let t = hoisted_tree(&graph, &all_nodes(&graph), &entries(&[]));
        assert!(!t.links.contains_key(".pnpm/node_modules/z"));
    }

    /// `deep@1` hangs off `z` (depth 0); `deep@2` off `c` (depth 1). `c`
    /// sorts before `z`, so only depth can make `deep@1` win.
    #[test]
    fn the_shallower_of_two_versions_wins() {
        assert_eq!(
            plan_for_root(&hoist_graph()).get("deep"),
            Some(&"deep@1.0.0".to_string())
        );
    }

    /// `a` and `z` are both depth 0; `a` sorts first, so its `shared@2`
    /// wins over `z`'s `shared@1`. Here the package-directory order and the
    /// snapshot-key order agree; `at_equal_depth_pnpms_directory_order_decides_not_the_key`
    /// is the test that distinguishes them.
    #[test]
    fn at_equal_depth_the_lower_package_directory_wins() {
        assert_eq!(
            plan_for_root(&hoist_graph()).get("shared"),
            Some(&"shared@2.0.0".to_string())
        );
    }

    /// `hoist_plan` is `pub`: a key in `installed` that the graph does not
    /// have is skipped, as `reachable` and `hoist_into` skip it, not indexed.
    #[test]
    fn hoist_plan_ignores_an_installed_key_the_graph_does_not_have() {
        let mut graph = hoist_graph();
        // `c` now depends on a key the graph has no node for.
        graph.nodes.remove("deep@2.0.0");
        let without: BTreeSet<String> = all_nodes(&graph);
        let mut with = without.clone();
        with.insert("ghost@1.0.0".to_string());
        with.insert("deep@2.0.0".to_string());
        let preclaimed = installed_root_names(&graph, ".", ALL_KINDS, &without);
        let expected = hoist_plan(&graph, &without, &["."], ALL_KINDS, &preclaimed);
        assert_eq!(
            hoist_plan(&graph, &with, &["."], ALL_KINDS, &preclaimed),
            expected
        );
    }

    /// pnpm's node id is the package's directory,
    /// `<store dir>/node_modules/<name>`, not its snapshot key. The two
    /// orders disagree when one store directory is a prefix of another:
    /// `p@1.0.0-rc.1/…` sorts before `p@1.0.0/…` because `-` < `/`, while
    /// the key `p@1.0.0` sorts before `p@1.0.0-rc.1`.
    #[test]
    fn at_equal_depth_pnpms_directory_order_decides_not_the_key() {
        let graph = graph_of(
            &[("p", "1.0.0"), ("p-rc", "p@1.0.0-rc.1")],
            &[
                ("p@1.0.0", &[("q", "1.0.0")]),
                ("p@1.0.0-rc.1", &[("q", "2.0.0")]),
                ("q@1.0.0", &[]),
                ("q@2.0.0", &[]),
            ],
        );
        assert_eq!(plan_for_root(&graph).get("q"), Some(&"q@2.0.0".to_string()));
    }

    /// pnpm's walker marks a node visited when its parent's step is
    /// computed, and finishes one subtree's deeper steps before the next
    /// sibling's. `k` is two edges from a root through `y`, but `x`'s
    /// subtree reaches it first, at depth 3, so `s` (depth 2, through `y`)
    /// outranks it and its `w@2` wins. Shortest distance would put `k` and
    /// `s` both at depth 2 and pick `k`'s `w@1`.
    #[test]
    fn depth_is_the_walkers_visiting_order_not_the_shortest_distance() {
        let graph = graph_of(
            &[("r1", "1.0.0"), ("r2", "1.0.0")],
            &[
                ("r1@1.0.0", &[("x", "1.0.0")]),
                ("r2@1.0.0", &[("y", "1.0.0")]),
                ("x@1.0.0", &[("m", "1.0.0")]),
                ("m@1.0.0", &[("k", "1.0.0")]),
                ("y@1.0.0", &[("k", "1.0.0"), ("s", "1.0.0")]),
                ("k@1.0.0", &[("w", "1.0.0")]),
                ("s@1.0.0", &[("w", "2.0.0")]),
                ("w@1.0.0", &[]),
                ("w@2.0.0", &[]),
            ],
        );
        assert_eq!(plan_for_root(&graph).get("w"), Some(&"w@2.0.0".to_string()));
    }

    #[test]
    fn an_npm_alias_is_hoisted_under_the_alias_and_points_at_the_real_name() {
        let graph = Graph::build(&lockfile()).unwrap();
        let t = hoisted_tree(&graph, &all_nodes(&graph), &entries(&[]));
        assert_eq!(
            t.links.get(".pnpm/node_modules/string-width-cjs"),
            Some(&"../string-width@4.2.3/node_modules/string-width".to_string())
        );
        assert!(!t.links.contains_key(".pnpm/node_modules/string-width"));
    }

    /// Review Focus 2: `@jridgewell/set-array` occupies two segments under
    /// `.pnpm/node_modules/`, so its link climbs two levels, not one.
    #[test]
    fn a_scoped_alias_climbs_one_level_further() {
        let graph = Graph::build(&lockfile()).unwrap();
        let t = hoisted_tree(&graph, &all_nodes(&graph), &entries(&[]));
        assert_eq!(
            t.links.get(".pnpm/node_modules/@jridgewell/set-array"),
            Some(
                &"../../@jridgewell+set-array@1.2.1/node_modules/@jridgewell/set-array".to_string()
            )
        );
    }

    /// `deep@1` would win the alias, but it is pruned. pnpm 10.21.0 plans
    /// over the packages it installs, so a skipped package claims nothing
    /// and the runner-up, `deep@2`, takes the alias. This was checked
    /// against a real install (design §5.2); the summary in §1.9 said the
    /// opposite.
    #[test]
    fn a_winner_pruned_on_this_platform_hands_the_alias_to_the_runner_up() {
        let graph = hoist_graph();
        let mut nodes = all_nodes(&graph);
        nodes.remove("deep@1.0.0");
        let t = hoisted_tree(&graph, &nodes, &entries(&[]));
        assert_eq!(
            t.links.get(".pnpm/node_modules/deep"),
            Some(&"../deep@2.0.0/node_modules/deep".to_string())
        );
    }

    /// And a pruned package is not walked through: `c@1.0.0`, reachable
    /// only via `a`, is not hoisted once `a` is gone.
    #[test]
    fn a_pruned_package_is_not_walked_through() {
        let graph = hoist_graph();
        let mut installed = all_nodes(&graph);
        installed.remove("a@1.0.0");
        let preclaimed = installed_root_names(&graph, ".", ALL_KINDS, &installed);
        let plan = hoist_plan(&graph, &installed, &["."], ALL_KINDS, &preclaimed);
        assert!(!plan.contains_key("c"), "plan: {plan:?}");
        assert_eq!(plan.get("deep"), Some(&"deep@1.0.0".to_string()));
    }

    /// `r` depends on `y` and, optionally, on `x`. pnpm walks `y`'s subtree
    /// first because production edges precede optional ones, so `v` is
    /// first reached at depth 4 through `y → m → n`, beside `u`, which sorts
    /// first and wins `w` with `w@2`. Walking `x` first (plain link-name
    /// order) would reach `v` at depth 3 through `x → p`, and `w@1` would
    /// win.
    #[test]
    fn optional_edges_are_walked_after_production_edges() {
        let lock: Lockfile = serde_norway::from_str(
            r#"
lockfileVersion: '9.0'
importers:
  .:
    dependencies:
      r: {specifier: 1.0.0, version: 1.0.0}
packages:
  r@1.0.0: {resolution: {integrity: sha512-x}}
  x@1.0.0: {resolution: {integrity: sha512-x}}
  y@1.0.0: {resolution: {integrity: sha512-x}}
  m@1.0.0: {resolution: {integrity: sha512-x}}
  n@1.0.0: {resolution: {integrity: sha512-x}}
  p@1.0.0: {resolution: {integrity: sha512-x}}
  u@1.0.0: {resolution: {integrity: sha512-x}}
  v@1.0.0: {resolution: {integrity: sha512-x}}
  w@1.0.0: {resolution: {integrity: sha512-x}}
  w@2.0.0: {resolution: {integrity: sha512-x}}
snapshots:
  r@1.0.0:
    dependencies: {y: 1.0.0}
    optionalDependencies: {x: 1.0.0}
  x@1.0.0:
    dependencies: {p: 1.0.0}
  y@1.0.0:
    dependencies: {m: 1.0.0}
  m@1.0.0:
    dependencies: {n: 1.0.0}
  n@1.0.0:
    dependencies: {u: 1.0.0, v: 1.0.0}
  p@1.0.0:
    dependencies: {v: 1.0.0}
  u@1.0.0:
    dependencies: {w: 2.0.0}
  v@1.0.0:
    dependencies: {w: 1.0.0}
  w@1.0.0: {}
  w@2.0.0: {}
"#,
        )
        .unwrap();
        let graph = Graph::build(&lock).unwrap();
        assert_eq!(plan_for_root(&graph).get("w"), Some(&"w@2.0.0".to_string()));
    }

    /// pnpm seeds the claimed set with the root importer's names as written
    /// but compares aliases lowercased, so a direct dependency with an
    /// uppercase name is not protected and hoists to itself. The port keeps
    /// the quirk (design §5.2).
    #[test]
    fn an_uppercase_direct_dependency_is_not_protected_from_hoisting() {
        let graph = graph_of(&[("JSONStream", "1.3.5")], &[("JSONStream@1.3.5", &[])]);
        assert_eq!(
            plan_for_root(&graph).get("JSONStream"),
            Some(&"JSONStream@1.3.5".to_string())
        );
    }

    /// `.` depends on `r`, whose two dependencies both expose the bin `x`.
    /// Both are hoisted and both are in `r`'s own `.bin/`.
    fn bin_conflict_tree(deps: &[(&str, &str)], bins: &[(&str, &str, &str)]) -> Tree {
        let mut snapshots: Vec<(&str, &[(&str, &str)])> = vec![("r@1.0.0", deps)];
        let keys: Vec<String> = deps
            .iter()
            .map(|(alias, value)| {
                if value.contains('@') {
                    value.to_string()
                } else {
                    format!("{alias}@{value}")
                }
            })
            .collect();
        for k in &keys {
            snapshots.push((k.as_str(), &[]));
        }
        let graph = graph_of(&[("r", "1.0.0")], &snapshots);
        hoisted_tree(&graph, &all_nodes(&graph), &entries(bins))
    }

    fn assert_bin_winner(t: &Tree, bin: &str, store_dir: &str, name: &str) {
        assert_eq!(
            t.links.get(&format!(".pnpm/node_modules/.bin/{bin}")),
            Some(&format!("../../{store_dir}/node_modules/{name}/b.js")),
            "hoisted .bin"
        );
        assert_eq!(
            t.links.get(&format!(
                ".pnpm/r@1.0.0/node_modules/r/node_modules/.bin/{bin}"
            )),
            Some(&format!(
                "../../../../../{store_dir}/node_modules/{name}/b.js"
            )),
            "r's own .bin"
        );
    }

    /// pnpm links the bin of the package named like it, even when another
    /// package's alias sorts after it.
    #[test]
    fn a_package_named_like_the_bin_wins_it_over_one_sorting_later() {
        let t = bin_conflict_tree(
            &[("tool", "1.0.0"), ("tool-cli", "1.0.0")],
            &[
                ("tool@1.0.0", "tool", "b.js"),
                ("tool-cli@1.0.0", "tool", "b.js"),
            ],
        );
        assert_bin_winner(&t, "tool", "tool@1.0.0", "tool");
    }

    /// Between packages none of which owns the bin, the package name that
    /// collates last wins: not the first alias, nor the last.
    #[test]
    fn between_non_owners_the_later_package_name_wins_not_the_later_alias() {
        let t = bin_conflict_tree(
            &[
                ("a-alias", "alpha@1.0.0"),
                ("b-alias", "zeta@1.0.0"),
                ("c-alias", "mid@1.0.0"),
            ],
            &[
                ("alpha@1.0.0", "x", "b.js"),
                ("zeta@1.0.0", "x", "b.js"),
                ("mid@1.0.0", "x", "b.js"),
            ],
        );
        assert_bin_winner(&t, "x", "zeta@1.0.0", "zeta");
    }

    /// One package under three aliases: the highest version wins, held by
    /// neither the first alias nor the last.
    #[test]
    fn between_two_versions_of_one_package_the_higher_wins() {
        let t = bin_conflict_tree(
            &[("a", "p@1.0.0"), ("b", "p@2.0.0"), ("c", "p@1.10.0")],
            &[
                ("p@1.0.0", "x", "b.js"),
                ("p@2.0.0", "x", "b.js"),
                ("p@1.10.0", "x", "b.js"),
            ],
        );
        assert_bin_winner(&t, "x", "p@2.0.0", "p");
    }

    /// The importer's own `.bin/` resolves a conflict the same way.
    #[test]
    fn an_importers_own_bin_directory_prefers_the_owner_too() {
        let graph = graph_of(
            &[("tool", "1.0.0"), ("tool-cli", "1.0.0")],
            &[("tool@1.0.0", &[]), ("tool-cli@1.0.0", &[])],
        );
        let t = build_tree(
            &graph,
            &all_nodes(&graph),
            &entries(&[
                ("tool@1.0.0", "tool", "b.js"),
                ("tool-cli@1.0.0", "tool", "b.js"),
            ]),
            ".",
        );
        assert_eq!(
            t.links.get(".bin/tool"),
            Some(&"../.pnpm/tool@1.0.0/node_modules/tool/b.js".to_string())
        );
    }

    #[test]
    fn a_scoped_package_does_not_own_its_unscoped_bin_name() {
        assert_eq!(
            compare_bin_claims(
                "tool",
                &graph_of(&[], &[("@s/tool@1.0.0", &[])]).nodes["@s/tool@1.0.0"],
                &graph_of(&[], &[("a@1.0.0", &[])]).nodes["a@1.0.0"],
            ),
            std::cmp::Ordering::Less,
            "`@s/tool` collates before `a`, and owns nothing"
        );
    }

    /// The character order checked against node's `localeCompare`.
    #[test]
    fn package_names_collate_as_locale_compare_does() {
        use std::cmp::Ordering::*;
        for (a, b, want) in [
            ("a_b", "a-b", Less),
            ("a-b", "a.b", Less),
            ("a.b", "a0", Less),
            ("@s/x", "a", Less),
            ("a9", "aa", Less),
            ("coffee-script", "coffeescript", Less),
            ("ab", "aB", Less),
            ("aB", "ac", Less),
            ("Ab", "aa", Greater),
            ("a", "a-b", Less),
            ("same", "same", Equal),
        ] {
            assert_eq!(collate(a, b), want, "{a} vs {b}");
        }
    }

    #[test]
    fn versions_compare_as_semver_does() {
        use std::cmp::Ordering::*;
        for (a, b, want) in [
            ("1.10.0", "1.9.0", Greater),
            ("1.0.0", "1.0.0-rc.1", Greater),
            ("1.0.0-rc.2", "1.0.0-rc.10", Less),
            ("1.0.0-1", "1.0.0-alpha", Less),
            ("1.0.0-alpha", "1.0.0-alpha.1", Less),
            ("1.0.0+a", "1.0.0+b", Equal),
            ("0.0.1", "file:packages/lib", Greater),
            ("https://x/p.tgz", "1.0.0-rc.1", Less),
            ("file:a", "file:b", Less),
        ] {
            assert_eq!(compare_versions(a, b), want, "{a} vs {b}");
        }
    }

    /// A version that is not semver ranks below every one that is, so the
    /// winner does not depend on the order the candidates are met in.
    #[test]
    fn a_non_semver_version_never_wins_whatever_the_order() {
        let graph = graph_of(
            &[],
            &[
                ("p@1.10.0", &[]),
                ("p@1.9.0", &[]),
                ("p@https://x/p.tgz", &[]),
            ],
        );
        let nodes: Vec<&Node> = ["p@1.10.0", "p@1.9.0", "p@https://x/p.tgz"]
            .iter()
            .map(|k| &graph.nodes[*k])
            .collect();
        assert_eq!(nodes[2].version, "https://x/p.tgz");
        for order in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            let winner = order
                .iter()
                .map(|&i| nodes[i])
                .reduce(|held, next| {
                    if compare_bin_claims("x", next, held) == std::cmp::Ordering::Greater {
                        next
                    } else {
                        held
                    }
                })
                .unwrap();
            assert_eq!(winner.version, "1.10.0", "order {order:?}");
        }
    }

    #[test]
    fn hoisted_bins_are_linked_under_the_hoisted_dot_bin() {
        let graph = Graph::build(&lockfile()).unwrap();
        let t = hoisted_tree(
            &graph,
            &all_nodes(&graph),
            &entries(&[("ms@2.1.2", "ms", "bin/ms.js")]),
        );
        assert_eq!(
            t.links.get(".pnpm/node_modules/.bin/ms"),
            Some(&"../../ms@2.1.2/node_modules/ms/bin/ms.js".to_string())
        );
    }

    #[test]
    fn hoist_false_emits_no_hoisted_directory() {
        let graph = Graph::build(&lockfile()).unwrap();
        let t = build_tree(
            &graph,
            &all_nodes(&graph),
            &entries(&[("ms@2.1.2", "ms", "bin/ms.js")]),
            ".",
        );
        let hoisted: Vec<_> = t
            .links
            .keys()
            .filter(|k| k.starts_with(".pnpm/node_modules/"))
            .collect();
        assert!(hoisted.is_empty(), "hoisted links: {hoisted:?}");
    }

    #[test]
    fn every_reachable_package_is_copied_into_the_virtual_store() {
        let t = tree();
        assert_eq!(
            t.copies.get(".pnpm/debug@4.3.4/node_modules/debug"),
            Some(&"debug@4.3.4".to_string())
        );
        assert_eq!(
            t.copies
                .get(".pnpm/@jridgewell+gen-mapping@0.3.5/node_modules/@jridgewell/gen-mapping"),
            Some(&"@jridgewell/gen-mapping@0.3.5".to_string())
        );
    }

    #[test]
    fn a_peer_instance_is_copied_from_its_package_archive() {
        let lock: Lockfile = serde_norway::from_str(
            r#"
lockfileVersion: '9.0'
importers:
  .:
    dependencies:
      use-sync-external-store:
        specifier: 1.2.0
        version: 1.2.0(react@18.3.1)
      react:
        specifier: 18.3.1
        version: 18.3.1
packages:
  use-sync-external-store@1.2.0:
    resolution: {integrity: sha512-x}
  react@18.3.1:
    resolution: {integrity: sha512-x}
snapshots:
  use-sync-external-store@1.2.0(react@18.3.1):
    dependencies:
      react: 18.3.1
  react@18.3.1: {}
"#,
        )
        .unwrap();
        let graph = Graph::build(&lock).unwrap();
        let nodes: BTreeSet<String> = graph.nodes.keys().cloned().collect();
        let t = build_tree(&graph, &nodes, &entries(&[]), ".");
        assert_eq!(
            t.copies.get(
                ".pnpm/use-sync-external-store@1.2.0_react@18.3.1/node_modules/use-sync-external-store"
            ),
            Some(&"use-sync-external-store@1.2.0".to_string())
        );
    }

    #[test]
    fn an_unscoped_top_level_link_needs_no_parent_prefix() {
        assert_eq!(
            tree().links.get("debug"),
            Some(&".pnpm/debug@4.3.4/node_modules/debug".to_string())
        );
    }

    #[test]
    fn a_scoped_top_level_link_climbs_one_level() {
        assert_eq!(
            tree().links.get("@jridgewell/gen-mapping"),
            Some(
                &"../.pnpm/@jridgewell+gen-mapping@0.3.5/node_modules/@jridgewell/gen-mapping"
                    .to_string()
            )
        );
    }

    #[test]
    fn an_unscoped_sibling_link_climbs_two_levels() {
        assert_eq!(
            tree().links.get(".pnpm/debug@4.3.4/node_modules/ms"),
            Some(&"../../ms@2.1.2/node_modules/ms".to_string())
        );
    }

    /// The case a constant `../../` gets wrong. A scoped sibling sits one
    /// directory deeper, so it needs three levels, not two.
    #[test]
    fn a_scoped_sibling_link_climbs_three_levels() {
        assert_eq!(
            tree()
                .links
                .get(".pnpm/@jridgewell+gen-mapping@0.3.5/node_modules/@jridgewell/set-array"),
            Some(
                &"../../../@jridgewell+set-array@1.2.1/node_modules/@jridgewell/set-array"
                    .to_string()
            )
        );
    }

    /// `a@2.0.0` depends on `a@1.0.0` under its own name. Beside the package
    /// is where `a@2.0.0`'s own copy sits, so pnpm links the dependency one
    /// level in, under the package's own `node_modules/` (pnpm 10.21.0,
    /// `linkAllPkgs`' `selfDep`).
    #[test]
    fn a_self_named_dependency_is_linked_inside_the_package_not_beside_it() {
        let graph = graph_of(
            &[("a", "2.0.0")],
            &[("a@2.0.0", &[("a", "1.0.0")]), ("a@1.0.0", &[])],
        );
        let t = build_tree(&graph, &all_nodes(&graph), &entries(&[]), ".");
        assert!(
            !t.links.contains_key(".pnpm/a@2.0.0/node_modules/a"),
            "that path is a@2.0.0's own copy: {:?}",
            t.links
        );
        assert!(t.copies.contains_key(".pnpm/a@2.0.0/node_modules/a"));
        // The link's directory is `.pnpm/a@2.0.0/node_modules/a/node_modules/`,
        // four levels below `.pnpm/`.
        assert_eq!(
            t.links.get(".pnpm/a@2.0.0/node_modules/a/node_modules/a"),
            Some(&"../../../../a@1.0.0/node_modules/a".to_string())
        );
    }

    /// The same for `@s/a`: its name occupies two segments, at both the
    /// package and the link, so the link's directory is six levels below
    /// `.pnpm/`.
    #[test]
    fn a_scoped_self_named_dependency_climbs_the_extra_levels() {
        let graph = graph_of(
            &[("@s/a", "2.0.0")],
            &[("@s/a@2.0.0", &[("@s/a", "1.0.0")]), ("@s/a@1.0.0", &[])],
        );
        let t = build_tree(&graph, &all_nodes(&graph), &entries(&[]), ".");
        assert!(!t.links.contains_key(".pnpm/@s+a@2.0.0/node_modules/@s/a"));
        assert_eq!(
            t.links
                .get(".pnpm/@s+a@2.0.0/node_modules/@s/a/node_modules/@s/a"),
            Some(&"../../../../../../@s+a@1.0.0/node_modules/@s/a".to_string())
        );
    }

    /// A self-named dependency that is not installed gets no inner link,
    /// as a pruned sibling gets no sibling link.
    #[test]
    fn a_pruned_self_named_dependency_gets_no_inner_link() {
        let graph = graph_of(
            &[("a", "2.0.0")],
            &[("a@2.0.0", &[("a", "1.0.0")]), ("a@1.0.0", &[])],
        );
        let nodes: BTreeSet<String> = ["a@2.0.0".to_string()].into();
        let t = build_tree(&graph, &nodes, &entries(&[]), ".");
        assert!(t.copies.contains_key(".pnpm/a@2.0.0/node_modules/a"));
        assert!(
            !t.links.keys().any(|k| k.starts_with(".pnpm/")),
            "a link to a pruned package would dangle: {:?}",
            t.links
        );
    }

    /// A direct dependency's bin is linked at the importer's top level, one
    /// directory below the tree root.
    #[test]
    fn a_direct_dependencys_bin_is_linked_at_the_top_level() {
        let graph = Graph::build(&lockfile()).unwrap();
        let nodes: BTreeSet<String> = graph.nodes.keys().cloned().collect();
        let t = build_tree(
            &graph,
            &nodes,
            &entries(&[("debug@4.3.4", "debug", "bin/debug.js")]),
            ".",
        );
        assert_eq!(
            t.links.get(".bin/debug"),
            Some(&"../.pnpm/debug@4.3.4/node_modules/debug/bin/debug.js".to_string())
        );
    }

    /// And a dependency's own bin is linked inside the package that depends
    /// on it, five levels below `.pnpm/` for an unscoped name.
    #[test]
    fn a_transitive_bin_is_linked_inside_the_dependent_package() {
        let graph = Graph::build(&lockfile()).unwrap();
        let nodes: BTreeSet<String> = graph.nodes.keys().cloned().collect();
        let t = build_tree(
            &graph,
            &nodes,
            &entries(&[("ms@2.1.2", "ms", "bin/ms.js")]),
            ".",
        );
        assert_eq!(
            t.links
                .get(".pnpm/debug@4.3.4/node_modules/debug/node_modules/.bin/ms"),
            Some(&"../../../../../ms@2.1.2/node_modules/ms/bin/ms.js".to_string())
        );
    }

    /// A scoped dependent's directory is one level deeper, so its bin links
    /// climb one level further.
    #[test]
    fn a_scoped_dependents_bin_link_climbs_one_level_further() {
        let graph = graph_of(
            &[("@s/a", "1.0.0")],
            &[("@s/a@1.0.0", &[("@s/b", "1.0.0")]), ("@s/b@1.0.0", &[])],
        );
        let t = hoisted_tree(
            &graph,
            &all_nodes(&graph),
            &entries(&[("@s/b@1.0.0", "b", "b.js")]),
        );
        assert_eq!(
            t.links
                .get(".pnpm/@s+a@1.0.0/node_modules/@s/a/node_modules/.bin/b"),
            Some(&"../../../../../../@s+b@1.0.0/node_modules/@s/b/b.js".to_string()),
            "{:?}",
            t.links
        );
    }

    /// `a` (a direct dependency) and `.` both depend on a peer-suffixed
    /// `tool`; the package table is keyed by the bare `tool@1.0.0`.
    fn peer_suffixed_tool_tree() -> Tree {
        let lock: Lockfile = serde_norway::from_str(
            r#"
lockfileVersion: '9.0'
importers:
  .:
    dependencies:
      a:
        specifier: 1.0.0
        version: 1.0.0
      tool:
        specifier: 1.0.0
        version: 1.0.0(peer@1.0.0)
packages:
  a@1.0.0:
    resolution: {integrity: sha512-x}
  tool@1.0.0:
    resolution: {integrity: sha512-x}
  peer@1.0.0:
    resolution: {integrity: sha512-x}
snapshots:
  a@1.0.0:
    dependencies:
      tool: 1.0.0(peer@1.0.0)
  tool@1.0.0(peer@1.0.0):
    dependencies:
      peer: 1.0.0
  peer@1.0.0: {}
"#,
        )
        .unwrap();
        let graph = Graph::build(&lock).unwrap();
        let nodes: BTreeSet<String> = graph.nodes.keys().cloned().collect();
        build_tree(
            &graph,
            &nodes,
            &entries(&[("tool@1.0.0", "tool", "cli.js")]),
            ".",
        )
    }

    #[test]
    fn a_direct_dependency_with_a_peer_suffix_gets_its_top_level_bin() {
        let tree = peer_suffixed_tool_tree();
        assert_eq!(
            tree.links.get(".bin/tool"),
            Some(&"../.pnpm/tool@1.0.0_peer@1.0.0/node_modules/tool/cli.js".to_string())
        );
    }

    #[test]
    fn a_dependents_bin_directory_links_a_peer_suffixed_dependencys_bin() {
        let tree = peer_suffixed_tool_tree();
        assert_eq!(
            tree.links
                .get(".pnpm/a@1.0.0/node_modules/a/node_modules/.bin/tool"),
            Some(&"../../../../../tool@1.0.0_peer@1.0.0/node_modules/tool/cli.js".to_string())
        );
    }

    #[test]
    fn a_pruned_package_is_absent_from_copies_and_links() {
        let graph = Graph::build(&lockfile()).unwrap();
        let nodes: BTreeSet<String> = graph
            .nodes
            .keys()
            .filter(|k| *k != "ms@2.1.2")
            .cloned()
            .collect();
        let t = build_tree(&graph, &nodes, &entries(&[]), ".");
        assert!(!t.copies.contains_key(".pnpm/ms@2.1.2/node_modules/ms"));
        assert!(
            !t.links.contains_key(".pnpm/debug@4.3.4/node_modules/ms"),
            "a link to a pruned package would dangle, and a dangling link builds clean"
        );
    }

    #[test]
    fn a_second_importer_gets_only_its_own_top_level_links() {
        let t = tree();
        assert!(t.links.contains_key("debug"));
        assert!(!t.links.contains_key("ms"), "ms is transitive, not direct");
    }

    /// `left-pad` is in `nodes` but nothing links to it, so it must not
    /// appear in the tree at all.
    #[test]
    fn a_package_no_importer_depends_on_is_not_copied_into_the_tree() {
        let graph = Graph::build(&lockfile()).unwrap();
        let mut nodes: BTreeSet<String> = graph.nodes.keys().cloned().collect();
        nodes.insert("left-pad@1.3.0".to_string());
        let t = build_tree(&graph, &nodes, &entries(&[]), ".");
        assert!(!t.copies.values().any(|k| k == "left-pad@1.3.0"));
    }

    /// A workspace whose importer depends on a sibling importer through
    /// `link:`, and on a directory that is no importer. Neither root carries
    /// a snapshot key, so nothing in an unfolded tree can point at it.
    fn workspace_lockfile() -> Lockfile {
        serde_norway::from_str(
            r#"
lockfileVersion: '9.0'
importers:
  packages/app:
    dependencies:
      '@org/lib':
        specifier: link:../lib
        version: link:../lib
      elsewhere:
        specifier: link:../../elsewhere
        version: link:../../elsewhere
      debug:
        specifier: 4.3.4
        version: 4.3.4
  packages/lib: {}
packages:
  debug@4.3.4:
    resolution: {integrity: sha512-x}
  ms@2.1.2:
    resolution: {integrity: sha512-x}
snapshots:
  debug@4.3.4:
    dependencies:
      ms: 2.1.2
  ms@2.1.2: {}
"#,
        )
        .unwrap()
    }

    /// The warning `buckify` prints is only as good as this list: a dropped
    /// `link:` root is a missing top-level symlink, and a missing top-level
    /// symlink builds clean. A link to an importer is folded, not dropped.
    #[test]
    fn only_a_link_to_a_non_importer_is_reported_as_unresolved() {
        let graph = Graph::build(&workspace_lockfile()).unwrap();
        assert_eq!(
            unresolved_links(&graph, "packages/app"),
            vec!["elsewhere".to_string()],
            "only the link: root naming no importer, by its link name"
        );
    }

    #[test]
    fn a_registry_root_is_not_reported_as_unresolved() {
        let graph = Graph::build(&workspace_lockfile()).unwrap();
        assert!(!unresolved_links(&graph, "packages/app").contains(&"debug".to_string()));
        assert!(unresolved_links(&graph, "packages/lib").is_empty());
    }

    /// And the tree really does lack it — the reason the warning exists.
    #[test]
    fn a_link_root_gets_no_top_level_link_in_the_tree() {
        let graph = Graph::build(&workspace_lockfile()).unwrap();
        let nodes: BTreeSet<String> = graph.nodes.keys().cloned().collect();
        let t = build_tree(&graph, &nodes, &entries(&[]), "packages/app");
        assert!(t.links.contains_key("debug"));
        assert!(!t.links.contains_key("@org/lib"));
        assert!(!t.links.contains_key("elsewhere"));
    }

    /// An npm alias is the one case where the directory name under
    /// `node_modules/` and the package's own name differ: the edge is
    /// `string-width-cjs: string-width@4.2.3`, so the link is *named*
    /// `string-width-cjs` and *points at* `string-width`. Swapping the two
    /// yields a link that dangles, and a dangling link builds clean.
    #[test]
    fn an_alias_edge_is_named_for_the_alias_and_points_at_the_real_package() {
        let t = tree();
        let dest = ".pnpm/has-alias@1.0.0/node_modules/string-width-cjs";
        let target = t
            .links
            .get(dest)
            .unwrap_or_else(|| panic!("no link at {dest}; links: {:?}", t.links.keys()));
        assert_eq!(
            target, "../../string-width@4.2.3/node_modules/string-width",
            "link name on the left, real package name on the right"
        );
        assert!(
            !t.links
                .contains_key(".pnpm/has-alias@1.0.0/node_modules/string-width"),
            "the alias must not also appear under the target's own name"
        );
    }

    /// `packages/app` depends on the injected workspace package
    /// `packages/lib`, which depends on `ms` and `react`.
    const INJECTED_LOCK: &str = r#"
lockfileVersion: '9.0'
importers:
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: 'file:packages/lib(react@18.3.1)'}
  packages/lib:
    dependencies:
      react: {specifier: 18.3.1, version: 18.3.1}
packages:
  lib@file:packages/lib:
    resolution: {directory: packages/lib, type: directory}
  react@18.3.1:
    resolution: {integrity: sha512-r}
  ms@2.1.2:
    resolution: {integrity: sha512-m}
snapshots:
  'lib@file:packages/lib(react@18.3.1)':
    dependencies: {ms: 2.1.2, react: 18.3.1}
  react@18.3.1: {}
  ms@2.1.2: {}
"#;

    /// The same, with the workspace package scoped and peer-free.
    const SCOPED_INJECTED_LOCK: &str = r#"
lockfileVersion: '9.0'
importers:
  packages/app:
    dependencies:
      '@scope/lib': {specifier: 'workspace:*', version: 'file:packages/lib'}
  packages/lib:
    dependencies:
      ms: {specifier: 2.1.2, version: 2.1.2}
packages:
  '@scope/lib@file:packages/lib':
    resolution: {directory: packages/lib, type: directory}
  ms@2.1.2:
    resolution: {integrity: sha512-m}
snapshots:
  '@scope/lib@file:packages/lib':
    dependencies: {ms: 2.1.2}
  ms@2.1.2: {}
"#;

    /// `packages/app`'s full tree over `lock`, with `manifests`.
    fn app_tree(lock: &str, manifests: &BTreeMap<String, Manifest>) -> Tree {
        let lock: Lockfile = serde_norway::from_str(lock).unwrap();
        let graph = Graph::build(&lock).unwrap();
        build(
            &graph,
            &entries(&[]),
            &TreeSpec {
                importer: "packages/app",
                nodes: &all_nodes(&graph),
                kinds: ALL_KINDS,
                hoist: false,
                manifests,
                replaced: &BTreeMap::new(),
            },
        )
    }

    #[test]
    fn a_workspace_package_is_placed_in_the_store_and_linked_from_the_top() {
        let t = app_tree(INJECTED_LOCK, &BTreeMap::new());
        let store = ".pnpm/lib@file+packages+lib_react@18.3.1/node_modules/lib";
        assert_eq!(
            t.workspace_copies.get(store),
            Some(&"packages/lib".to_string())
        );
        assert!(!t.copies.contains_key(store), "{:?}", t.copies);
        assert_eq!(t.links.get("lib"), Some(&store.to_string()));
        assert_eq!(
            t.links
                .get(".pnpm/lib@file+packages+lib_react@18.3.1/node_modules/ms"),
            Some(&"../../ms@2.1.2/node_modules/ms".to_string())
        );
        assert_eq!(
            t.links
                .get(".pnpm/lib@file+packages+lib_react@18.3.1/node_modules/react"),
            Some(&"../../react@18.3.1/node_modules/react".to_string())
        );
    }

    #[test]
    fn a_scoped_workspace_package_climbs_one_level_further() {
        let t = app_tree(SCOPED_INJECTED_LOCK, &BTreeMap::new());
        let store = ".pnpm/@scope+lib@file+packages+lib/node_modules/@scope/lib";
        assert_eq!(
            t.workspace_copies.get(store),
            Some(&"packages/lib".to_string())
        );
        // The sibling link is named `ms`, one segment, so it climbs two
        // levels as any unscoped sibling does: the depth that matters is the
        // link's own name, not the name of the package beside it.
        assert_eq!(
            t.links
                .get(".pnpm/@scope+lib@file+packages+lib/node_modules/ms"),
            Some(&"../../ms@2.1.2/node_modules/ms".to_string())
        );
        assert_eq!(t.links.get("@scope/lib"), Some(&format!("../{store}")));
    }

    #[test]
    fn a_workspace_packages_bins_come_from_its_manifest() {
        let manifests = BTreeMap::from([(
            "packages/lib".to_string(),
            Manifest {
                name: "lib".to_string(),
                bin: BTreeMap::from([("libcli".to_string(), "cli.js".to_string())]),
                peer_dependencies: BTreeSet::new(),
                optional_peers: BTreeSet::new(),
            },
        )]);
        let t = app_tree(INJECTED_LOCK, &manifests);
        assert_eq!(
            t.links.get(".bin/libcli"),
            Some(
                &"../.pnpm/lib@file+packages+lib_react@18.3.1/node_modules/lib/cli.js".to_string()
            )
        );
        // With no manifest entry, it has no bins.
        let bare = app_tree(INJECTED_LOCK, &BTreeMap::new());
        assert!(!bare.links.keys().any(|k| k.contains(".bin/")), "{bare:?}");
    }

    /// `app` depends on `lib` (production), `tool` (dev) and `fsev`
    /// (optional). `lib` depends on `shared` and optionally on `native`;
    /// `tool` depends on `dev-only` and `shared`.
    fn kinds_lockfile() -> Lockfile {
        serde_norway::from_str(
            r#"
lockfileVersion: '9.0'
importers:
  .:
    dependencies:
      lib: {specifier: 1.0.0, version: 1.0.0}
    devDependencies:
      tool: {specifier: 1.0.0, version: 1.0.0}
    optionalDependencies:
      fsev: {specifier: 1.0.0, version: 1.0.0}
  empty-prod:
    devDependencies:
      tool: {specifier: 1.0.0, version: 1.0.0}
packages:
  lib@1.0.0: {resolution: {integrity: sha512-x}}
  tool@1.0.0: {resolution: {integrity: sha512-x}}
  fsev@1.0.0: {resolution: {integrity: sha512-x}}
  shared@1.0.0: {resolution: {integrity: sha512-x}}
  native@1.0.0: {resolution: {integrity: sha512-x}}
  dev-only@1.0.0: {resolution: {integrity: sha512-x}}
snapshots:
  lib@1.0.0:
    dependencies: {shared: 1.0.0}
    optionalDependencies: {native: 1.0.0}
  tool@1.0.0:
    dependencies: {dev-only: 1.0.0, shared: 1.0.0}
  fsev@1.0.0: {}
  shared@1.0.0: {}
  native@1.0.0: {}
  dev-only@1.0.0: {}
"#,
        )
        .unwrap()
    }

    fn tree_of_kinds(graph: &Graph, importer: &str, kinds: &[RootKind], hoist: bool) -> Tree {
        build(
            graph,
            &entries(&[]),
            &TreeSpec {
                importer,
                nodes: &all_nodes(graph),
                kinds,
                hoist,
                manifests: &BTreeMap::new(),
                replaced: &BTreeMap::new(),
            },
        )
    }

    fn copied(t: &Tree, name: &str) -> bool {
        t.copies
            .values()
            .any(|k| k.starts_with(&format!("{name}@")))
    }

    #[test]
    fn a_tree_built_from_prod_and_optional_roots_omits_a_dev_only_package() {
        let graph = Graph::build(&kinds_lockfile()).unwrap();
        let full = tree_of_kinds(&graph, ".", ALL_KINDS, false);
        let prod = tree_of_kinds(&graph, ".", &[RootKind::Prod, RootKind::Optional], false);
        assert!(copied(&full, "dev-only") && copied(&full, "tool"));
        assert!(!copied(&prod, "dev-only"), "{:?}", prod.copies);
        assert!(!copied(&prod, "tool"));
        assert!(!prod.links.contains_key("tool"));
        // Shared with a production package, so it stays; so do the optional
        // root and the optional edge.
        for kept in ["lib", "shared", "fsev", "native"] {
            assert!(copied(&prod, kept), "{kept} missing: {:?}", prod.copies);
        }
        assert!(prod.links.contains_key("fsev"));
    }

    #[test]
    fn an_importer_with_no_production_dependencies_yields_an_empty_tree() {
        let graph = Graph::build(&kinds_lockfile()).unwrap();
        let prod = tree_of_kinds(
            &graph,
            "empty-prod",
            &[RootKind::Prod, RootKind::Optional],
            true,
        );
        assert_eq!(prod, Tree::default());
    }

    /// The hoist plan and the copy set must walk the same edges for any
    /// `kinds`: a link to a package that was not copied dangles, and a copy
    /// nothing can link is dead weight. With `[Prod]` the optional edge to
    /// `native` and the optional root `fsev` are both out.
    #[test]
    fn the_hoist_plan_and_the_copy_set_follow_the_same_edges_for_any_kinds() {
        let graph = Graph::build(&kinds_lockfile()).unwrap();
        for kinds in [
            &[RootKind::Prod][..],
            &[RootKind::Prod, RootKind::Optional][..],
            &[RootKind::Dev][..],
            ALL_KINDS,
        ] {
            let t = tree_of_kinds(&graph, ".", kinds, true);
            let copied_keys: BTreeSet<&str> = t.copies.values().map(String::as_str).collect();
            for (dest, target) in &t.links {
                if target.starts_with("../") {
                    let dir = target.split('/').find(|part| *part != "..").unwrap();
                    assert!(
                        t.copies
                            .keys()
                            .any(|c| c.starts_with(&format!(".pnpm/{dir}/"))),
                        "{kinds:?}: {dest} -> {target} dangles"
                    );
                }
            }
            let reached = reachable(&graph, &all_nodes(&graph), ".", kinds);
            let copied_from_reach: BTreeSet<String> = reached
                .iter()
                .map(|k| {
                    let n = &graph.nodes[k];
                    format!("{}@{}", n.name, n.version)
                })
                .collect();
            assert_eq!(
                copied_keys,
                copied_from_reach.iter().map(String::as_str).collect(),
                "{kinds:?}"
            );
        }
        let prod_only = tree_of_kinds(&graph, ".", &[RootKind::Prod], true);
        assert!(!copied(&prod_only, "native"), "{:?}", prod_only.copies);
        assert!(!prod_only.links.keys().any(|l| l.contains("native")));
        assert!(prod_only.links.contains_key(".pnpm/node_modules/shared"));
    }
}
