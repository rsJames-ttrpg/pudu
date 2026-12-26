//! `pudu buckify` — the generated Buck2 files.
//!
//! Adds no analysis. The package table must be exactly the set `pudu vendor`
//! would fetch (the union of what survives pruning on any configured
//! platform), so `vendor::build_plan` computes it and `packages::staleness`
//! insists the table agrees before anything is rendered. Design §4's "vendor
//! is mandatory before buckify" is that check. Of those packages, only the
//! ones some platform's tree places reach `BUCK` (design §6.4).

use std::collections::BTreeMap;

use anyhow::Result;

use crate::buck;
use crate::buck::emit::TreeId;
use crate::cli::context::load_validated;
use crate::cli::vendor::build_plan;
use crate::error::{VendorError, render};
use crate::lock::{Graph, RootKind};
use crate::packages::{self, Loaded};
use crate::platform::prune::prune;

pub fn run(check: bool) -> Result<()> {
    let (config, lockfile) = load_validated()?;

    let graph = Graph::build(&lockfile)?;
    let (matrix, warnings) = prune(&graph, &config.platforms);
    for w in &warnings {
        eprint!("{}", render(w));
    }

    let plan = build_plan(&graph, &matrix, &config)?;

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

    // Every importer the lockfile lists, including one with no dependencies
    // at all: it has no roots, but still gets its two (empty) trees.
    let importers: std::collections::BTreeSet<&str> =
        lockfile.importers.keys().map(String::as_str).collect();

    // `link:`, `file:` and `workspace:` roots point at another importer, not
    // at a registry package, and S5's store layout has nothing to point a
    // symlink at. S5.6 resolves them. Dropped in silence they would be this
    // branch's defining hazard — a tree missing a top-level entry builds
    // green and fails only when Node runs — so each one is named here.
    for importer in &importers {
        let unresolved = buck::store::unresolved_links(&graph, importer);
        if !unresolved.is_empty() {
            eprintln!(
                "warning: importer {importer}: {} depend(s) on another workspace \
                 package (link:/file:/workspace:) and are not yet materialized \
                 in the generated node_modules tree (S5.6)",
                unresolved.join(", ")
            );
        }
    }

    // Workspace packages' manifests and Buck targets are not read yet; with
    // both empty, a tree that places a workspace package is an error.
    let manifests = BTreeMap::new();
    let workspace_targets = BTreeMap::new();

    // Two trees per importer (design §6.2): every root kind, and the
    // production-only one that leaves out dev dependencies. Each is built
    // once per platform from that platform's own surviving set (design
    // §6.1), which is also what the hoist plan sees as installed: pnpm
    // hands a hoisted name to the runner-up when the winner is skipped.
    let all_kinds = [RootKind::Prod, RootKind::Dev, RootKind::Optional];
    let prod_kinds = [RootKind::Prod, RootKind::Optional];
    let trees: BTreeMap<TreeId, BTreeMap<String, buck::store::Tree>> = importers
        .into_iter()
        .flat_map(|importer| {
            [(false, &all_kinds[..]), (true, &prod_kinds[..])].map(|(prod, kinds)| {
                let per_platform = matrix
                    .views
                    .iter()
                    .map(|(platform, view)| {
                        let spec = buck::store::TreeSpec {
                            importer,
                            nodes: &view.nodes,
                            kinds,
                            hoist: config.store.hoist,
                            manifests: &manifests,
                        };
                        (platform.clone(), buck::store::build(&graph, entries, &spec))
                    })
                    .collect();
                let id = TreeId {
                    importer: importer.to_string(),
                    prod,
                };
                (id, per_platform)
            })
        })
        .collect();

    // The load() label is a Buck cell path (relative to the cell root), not
    // a filesystem path — `third_party_dir` above is absolute (joined with
    // cwd) for reading and writing files, so `config.third_party_dir` (the
    // relative path straight from pudu.toml) is what goes into the label
    // instead. `buck::generate` itself refuses anything that is not a
    // normalized relative path with `BuckError::UnusableThirdPartyDir` —
    // config.rs permits any of those (nothing there requires relative or
    // normalized), so the guarantee that an unparseable label is never
    // emitted lives here, not in validation.
    let package_prefix = config.package_prefix(&std::env::current_dir()?);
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
        },
    )?;

    // The summary counts what `BUCK` holds: `entries` also has rows no tree
    // places, which get no `npm_package`.
    let emitted = buck::emit::placed_packages(entries, &trees).len();

    if check {
        generated.check(&third_party_dir)?;
        eprintln!("generated files are up to date ({emitted} packages)");
        return Ok(());
    }

    generated.write(&third_party_dir)?;
    eprintln!("wrote BUCK, pudu.bzl and config/BUCK ({emitted} packages)");
    Ok(())
}
