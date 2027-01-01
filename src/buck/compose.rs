//! How one importer's trees are composed from the lockfile graph.
//!
//! Shared by `pudu buckify` and the oracle tests, so that what is checked
//! against a real pnpm install is what the command emits.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use crate::buck::store::{Tree, TreeSpec, build_without};
use crate::error::WorkspaceError;
use crate::fixup::load::Replacement;
use crate::lock::graph::{Graph, RootKind};
use crate::packages::Entry;
use crate::workspace::{self, Manifest, UnlinkedPeer};

const ALL_KINDS: [RootKind; 3] = [RootKind::Prod, RootKind::Dev, RootKind::Optional];
const PROD_KINDS: [RootKind; 2] = [RootKind::Prod, RootKind::Optional];

/// What every importer's trees are built from.
pub struct Inputs<'a> {
    /// The lockfile's graph, before any folding.
    pub graph: &'a Graph,
    /// The package table, with any fixup's `bin` already applied.
    pub entries: &'a BTreeMap<String, Entry>,
    /// Importer key → its `package.json`, for each workspace package.
    pub manifests: &'a BTreeMap<String, Manifest>,
    /// `<name>@<version>` → what supplies a package a fixup replaces.
    pub replaced: &'a BTreeMap<String, Replacement>,
    /// Whether to emit pnpm's hoisted `.pnpm/node_modules`.
    pub hoist: bool,
}

/// One importer's trees.
pub struct ImporterTrees<'p> {
    /// The peers folding left without a link.
    pub unlinked_peers: Vec<UnlinkedPeer>,
    /// `(platform, production only, tree)`, in the platforms' order, each
    /// platform's full tree before its production one.
    pub trees: Vec<(&'p str, bool, Tree)>,
}

/// `importer`'s full and production-only trees on each of `platforms`, given
/// as `(name, surviving snapshot keys)`. Shared by `pudu buckify` and the
/// oracle tests.
///
/// An importer with link-form workspace dependencies gets its own copy of
/// the graph with them folded in, and the synthetic nodes that adds join
/// every platform's set. `omit` is asked, per platform, for the links of
/// that graph to leave out (`(snapshot key, link name)`).
pub fn importer_trees<'p>(
    inputs: &Inputs,
    importer: &str,
    platforms: impl IntoIterator<Item = (&'p str, &'p BTreeSet<String>)>,
    omit: impl Fn(&Graph, &str) -> BTreeSet<(String, String)>,
) -> Result<ImporterTrees<'p>, WorkspaceError> {
    let links = inputs
        .graph
        .roots
        .iter()
        .any(|r| r.importer == importer && r.link.is_some());
    let folded = links
        .then(|| workspace::fold(inputs.graph, importer, inputs.manifests))
        .transpose()?;
    let (graph, added, unlinked_peers) = match folded {
        Some(f) => (Cow::Owned(f.graph), f.added, f.unlinked_peers),
        None => (Cow::Borrowed(inputs.graph), BTreeSet::new(), Vec::new()),
    };

    let mut trees = Vec::new();
    for (platform, surviving) in platforms {
        let omit = omit(&graph, platform);
        let nodes: Cow<BTreeSet<String>> = if added.is_empty() {
            Cow::Borrowed(surviving)
        } else {
            Cow::Owned(surviving.union(&added).cloned().collect())
        };
        for (prod, kinds) in [(false, &ALL_KINDS[..]), (true, &PROD_KINDS[..])] {
            let spec = TreeSpec {
                importer,
                nodes: &nodes,
                kinds,
                hoist: inputs.hoist,
                manifests: inputs.manifests,
                replaced: inputs.replaced,
            };
            trees.push((
                platform,
                prod,
                build_without(&graph, inputs.entries, &spec, &omit),
            ));
        }
    }
    Ok(ImporterTrees {
        unlinked_peers,
        trees,
    })
}
