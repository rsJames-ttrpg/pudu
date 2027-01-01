//! `pudu buckify` — the generated Buck2 files.
//!
//! Adds no analysis. The package table must be exactly the set `pudu vendor`
//! would fetch (the union of what survives pruning on any configured
//! platform), so `vendor::build_plan` computes it and `packages::staleness`
//! insists the table agrees before anything is rendered. Design §4's "vendor
//! is mandatory before buckify" is that check. Of those packages, only the
//! ones some platform's tree places reach `BUCK` (design §6.4).
//!
//! Workspace packages (spec §5) are placed too: each importer's link-form
//! workspace dependencies are folded into its own copy of the graph, kept
//! only while that importer's trees are built, and an injected-form one is
//! already a node. Their files come from a Buck target
//! per package, and their bins from the package's own `package.json`.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Result;

use crate::buck;
use crate::buck::emit::TreeId;
use crate::cli::context::{load_fixups_checked, load_validated};
use crate::cli::vendor::build_plan;
use crate::error::{CliError, ConfigError, FixupError, VendorError, WorkspaceError, render};
use crate::fixup::load::EnvConflict;
use crate::lock::{Graph, RootKind};
use crate::packages::{self, Loaded};
use crate::platform::prune::prune_with;
use crate::workspace::{self, Folded};

pub fn run(check: bool, verbose: bool) -> Result<()> {
    let (config, lockfile) = load_validated()?;

    let graph = Graph::build(&lockfile)?;

    // Config validation cannot see the lockfile, so this check is here.
    if let Some(importer) = config
        .workspace
        .targets
        .keys()
        .find(|k| !lockfile.importers.contains_key(*k))
    {
        return Err(ConfigError::UnknownWorkspaceImporter {
            importer: importer.clone(),
        }
        .into());
    }
    let fixups = load_fixups_checked(&config, &graph)?;
    let (matrix, warnings) = prune_with(&graph, &config.platforms, &|key, name, platform| {
        fixups.excludes(key, name, platform)
    });
    for w in &warnings {
        eprint!("{}", render(w));
    }

    let plan = build_plan(&graph, &matrix, &config, &fixups)?;

    let base = std::env::current_dir()?;
    let third_party_dir = base.join(&config.third_party_dir);
    let table_path = third_party_dir.join("packages.toml");
    let loaded = packages::load(&table_path)?;

    // Stale or missing table fails here, before a single file is written.
    // That rules out validation failures leaving a half-generated tree, but
    // not a mid-write I/O failure: `Generated::write` renames each file into
    // place only after every temp file for this call has been created, so a
    // failure creating or writing one of them still leaves every target path
    // untouched — see its doc comment for the one remaining, narrower risk.
    let differences = packages::staleness(&plan.expected, &loaded);
    if !differences.is_empty() {
        for d in &differences {
            eprintln!("  {d}");
        }
        return Err(VendorError::Stale {
            differences: differences.iter().map(ToString::to_string).collect(),
        }
        .into());
    }

    // staleness() found no differences against `plan.expected`. When
    // `plan.expected` is non-empty that forces `loaded` to be `Present` with
    // exactly those keys — but `staleness()` iterates `expected`, so an
    // *empty* `expected` reports no differences no matter what `loaded` is,
    // including `Loaded::Absent` (a lockfile with no packages at all, and no
    // packages.toml on disk). That case is reachable, not a bug: there is
    // nothing to vendor and nothing to build, so an empty BUCK is correct.
    let empty = BTreeMap::new();
    let entries = match &loaded {
        Loaded::Present(t) => &t.entries,
        Loaded::Absent | Loaded::WrongVersion(_) => &empty,
    };

    // A fixup's `bin` replaces the table's for the trees and the emitter
    // alike; `packages.toml` itself is untouched. No fixups, no copy.
    let overridden = fixups.with_bin_overrides(entries);

    let table_entries = entries;
    let entries = overridden.as_ref().unwrap_or(entries);

    // Every importer the lockfile lists, including one with no dependencies
    // at all: it has no roots, but still gets its two (empty) trees.
    let importers: std::collections::BTreeSet<&str> =
        lockfile.importers.keys().map(String::as_str).collect();

    // A `link:` to a directory that is not an importer has nothing to point
    // a symlink at. Dropped in silence it would be a tree missing a
    // top-level entry, which builds green and fails only when Node runs, so
    // each one is named here.
    for importer in &importers {
        let unresolved = buck::store::unresolved_links(&graph, importer);
        if !unresolved.is_empty() {
            eprintln!(
                "warning: importer {importer}: {} point(s) at a directory that is not a \
                 workspace package (link:) and are left out of the generated node_modules tree",
                unresolved.join(", ")
            );
        }
    }

    // Every workspace package some importer depends on: its Buck target
    // and its manifest. Both can fail, as can folding below, and all of it
    // is settled before a file is written.
    let package_prefix = config.package_prefix(&base);
    let workspace_importers = workspace::workspace_importers(&graph);
    let workspace_targets = workspace_importers
        .iter()
        .map(|importer| {
            config
                .workspace_target(&package_prefix, importer)
                .map(|label| (importer.clone(), label))
                .map_err(|e| buck::label_error(e, &package_prefix, &config.third_party_dir))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    let lockfile_dir = base.join(config.lockfile_path.parent().unwrap_or(Path::new("")));
    let manifests = workspace_importers
        .iter()
        .map(|importer| {
            workspace::read_manifest(&lockfile_dir, importer).map(|m| (importer.clone(), m))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;

    // Two trees per importer (design §6.2): every root kind, and the
    // production-only one that leaves out dev dependencies. Each is built
    // once per platform from that platform's own surviving set (design
    // §6.1), which is also what the hoist plan sees as installed: pnpm
    // hands a hoisted name to the runner-up when the winner is skipped. A
    // folded importer's synthetic workspace nodes join every platform's set.
    //
    // An importer with link-form workspace dependencies gets its own copy
    // of the graph, which lives for this one pass of the loop: only the
    // trees are kept. Nothing is written until the loop is done, so a fold
    // that fails for any importer still fails before the first file.
    let replaced = fixups.replacements(&graph);
    let all_kinds = [RootKind::Prod, RootKind::Dev, RootKind::Optional];
    let prod_kinds = [RootKind::Prod, RootKind::Optional];
    let no_nodes = BTreeSet::new();
    let mut trees: BTreeMap<TreeId, BTreeMap<String, buck::store::Tree>> = BTreeMap::new();
    // Each distinct conflict once, as first met, with how many more trees
    // have it.
    let mut env_conflicts: Vec<(TreeId, &str, EnvConflict, usize)> = Vec::new();
    for &importer in &importers {
        let folded = fold(&graph, importer, &manifests)?;
        let (tree_graph, added) = match &folded {
            Some(f) => (&f.graph, &f.added),
            None => (&graph, &no_nodes),
        };
        // A peer with no link builds green and fails only when Node runs,
        // like a dropped `link:`, so each one is named.
        for unlinked in folded.iter().flat_map(|f| &f.unlinked_peers) {
            eprintln!(
                "warning: importer {importer}: workspace package {} declares peer {}, which \
                 nothing in this tree provides; it gets no link",
                unlinked.package, unlinked.peer
            );
        }
        for (platform, view) in &matrix.views {
            // `omit_deps` varies by platform: the links it removes here.
            let omit = fixups.omitted_links(tree_graph, platform, &config.platforms[platform]);
            let nodes: Cow<BTreeSet<String>> = if added.is_empty() {
                Cow::Borrowed(&view.nodes)
            } else {
                Cow::Owned(view.nodes.union(added).cloned().collect())
            };
            for (prod, kinds) in [(false, &all_kinds[..]), (true, &prod_kinds[..])] {
                let spec = buck::store::TreeSpec {
                    importer,
                    nodes: &nodes,
                    kinds,
                    hoist: config.store.hoist,
                    manifests: &manifests,
                    replaced: &replaced,
                };
                let id = TreeId {
                    importer: importer.to_string(),
                    prod,
                };
                let mut tree = buck::store::build_without(tree_graph, entries, &spec, &omit);
                // What the packages placed here ask of whatever runs Node
                // with this tree.
                let runtime =
                    fixups.tree_runtime(&tree.packages, platform, &config.platforms[platform]);
                for c in runtime.conflicts {
                    match env_conflicts.iter_mut().find(|(_, _, seen, _)| *seen == c) {
                        Some((_, _, _, more)) => *more += 1,
                        None => env_conflicts.push((id.clone(), platform, c, 0)),
                    }
                }
                tree.runtime_env = runtime.env;
                tree.extra_deps = runtime.extra_deps;
                trees.entry(id).or_default().insert(platform.clone(), tree);
            }
        }
    }

    // Before any write: a package with a lifecycle script that some tree
    // places needs a human's acknowledgement in `[scripts] allow`. One that
    // `omit_deps` or `replace_with` keeps out of every tree does not.
    let placed: BTreeSet<String> = buck::emit::placed_packages(entries, &trees)
        .into_iter()
        .map(|(key, _)| key.clone())
        .collect();
    let report = crate::scripts::gate(table_entries, &placed, &config.scripts.allow)?;
    if verbose {
        for key in &report.allowed {
            eprintln!("note: {key}: lifecycle script not run (allowed in pudu.toml)");
        }
    }
    for name in &report.unused_allow {
        eprintln!(
            "warning: `[scripts] allow` entry `{name}` matches no package with a lifecycle script"
        );
    }

    // Every conflict is reported together, before a file is written.
    if !env_conflicts.is_empty() {
        let count = env_conflicts.len();
        for (id, platform, c, more) in env_conflicts {
            let e = FixupError::RuntimeEnvConflict {
                tree: id.describe(),
                platform: platform.to_string(),
                name: c.name,
                first_package: c.first_package,
                first_value: c.first_value,
                second_package: c.second_package,
                second_value: c.second_value,
                more,
            };
            eprint!("{}", render(&e));
        }
        return Err(CliError::FixupsInvalid { count }.into());
    }

    // The load() label is a Buck cell path (relative to the cell root), not
    // a filesystem path — `third_party_dir` above is absolute (joined with
    // cwd) for reading and writing files, so `config.third_party_dir` (the
    // relative path straight from pudu.toml) is what goes into the label
    // instead. `buck::generate` itself refuses anything that is not a
    // normalized relative path with `BuckError::UnusableThirdPartyDir` —
    // config.rs permits any of those (nothing there requires relative or
    // normalized), so the guarantee that an unparseable label is never
    // emitted lives here, not in validation.
    let package_emit = buck::emit::package_overrides(entries.keys(), &fixups);
    let generated = buck::generate(
        entries,
        &config.platforms,
        &trees,
        &buck::Labels {
            package_prefix: &package_prefix,
            third_party_dir: &config.third_party_dir,
            node_toolchain: &config.buck.node_toolchain,
            toolchain_bzl: config.buck.toolchain_bzl.as_deref(),
            workspace_targets: &workspace_targets,
            package_emit: &package_emit,
        },
    )?;

    // The summary counts what `BUCK` holds: `entries` also has rows no tree
    // places, which get no `npm_package`.
    let emitted = placed.len();

    if check {
        generated.check(&third_party_dir)?;
        eprintln!("generated files are up to date ({emitted} packages)");
        return Ok(());
    }

    generated.write(&third_party_dir)?;
    eprintln!("wrote BUCK, pudu.bzl and config/BUCK ({emitted} packages)");
    Ok(())
}

/// `importer`'s graph with its link-form workspace dependencies folded in;
/// `None` when it has none, so the shared graph serves as it is.
fn fold(
    graph: &Graph,
    importer: &str,
    manifests: &BTreeMap<String, workspace::Manifest>,
) -> Result<Option<Folded>, WorkspaceError> {
    let links = graph
        .roots
        .iter()
        .any(|r| r.importer == importer && r.link.is_some());
    links
        .then(|| workspace::fold(graph, importer, manifests))
        .transpose()
}
