//! `pudu vendor` — the download pass and the `packages.toml` package table.
//!
//! Vendors the union of packages surviving S2's pruning on at least one
//! configured platform. That makes `packages.toml` a function of `pudu.toml`
//! as well as of the lockfile: adding a platform makes the table stale, and
//! `--check` catches it. Intended, not incidental — a config change genuinely
//! changes which tarballs the build needs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::cache::Cache;
use crate::cli::context::{
    load_fixups_checked, load_fixups_counting, load_fixups_with, load_validated, lockfile_names,
    registry_value, require_pin,
};
use crate::config::{Config, FixupRegistry};
use crate::error::{CliError, VendorError, VendorWarning, render};
use crate::fetch::{Fetcher, Request};
use crate::fixup::load::CommunityDir;
use crate::fixup::registry::{self, Endpoints, GithubRegistry};
use crate::fixup::snapshot;
use crate::lock::Graph;
use crate::lock::types::{Lockfile, Resolution};
use crate::packages::{self, Entry, Expected, Loaded, PackageTable};
use crate::platform::prune::prune_with;
use crate::registry::tarball_url;

/// Everything the download pass needs, computed with no network at all.
///
/// `pub(crate)` because `buckify` needs the same expected set: the packages
/// it must find in the table are exactly the packages `vendor` would have
/// fetched. A second implementation would be a second thing to keep in step.
#[derive(Debug)]
pub(crate) struct Plan {
    pub(crate) expected: BTreeMap<String, Expected>,
    requests: BTreeMap<String, Request>,
    /// `hasBin` as the lockfile records it, for the cross-check.
    has_bin: BTreeMap<String, bool>,
}

/// What the download pass needs besides the config and the lockfile.
#[derive(Debug, Clone, Copy)]
pub(crate) struct VendorOpts {
    pub jobs: usize,
    pub no_network: bool,
    pub verbose: bool,
}

pub fn run(check: bool, jobs: usize, no_network: bool, verbose: bool) -> Result<()> {
    // No empty-platforms guard here: `load_validated()` runs
    // `Config::validate`, which already rejects an empty `[platforms]` table
    // with `ConfigError::NoPlatforms` (exit 3). A second, unreachable check
    // was only a second thing to keep in step.
    let (config, lockfile) = load_validated()?;
    let opts = VendorOpts {
        jobs,
        no_network,
        verbose,
    };
    if check {
        body(&config, &lockfile, true, opts)
    } else {
        run_with(&config, &lockfile, opts)
    }
}

/// The non-`--check` body of `pudu vendor`, for a caller that already holds
/// the loaded configuration.
pub(crate) fn run_with(config: &Config, lockfile: &Lockfile, opts: VendorOpts) -> Result<()> {
    body(config, lockfile, false, opts)
}

fn body(config: &Config, lockfile: &Lockfile, check: bool, opts: VendorOpts) -> Result<()> {
    let graph = Graph::build(lockfile)?;
    let base = std::env::current_dir()?;
    let third_party_dir = base.join(&config.third_party_dir);

    // `--check` reads only the committed snapshot, after checking it is
    // current. A real run stages the registry first, so the plan sees the
    // community layer, and installs the snapshot only after the downloads.
    let mut snapshot = Snapshot::Remove;
    let fixups = if check {
        load_fixups_checked(config, &graph)?
    } else {
        snapshot = stage_snapshot(config, &graph, &third_party_dir, opts.no_network)?;
        // The staged copy is read; diagnostics name where it will be.
        let shown = third_party_dir.join(snapshot::DIR);
        let community = match &snapshot {
            Snapshot::Install(dir) => Some(CommunityDir {
                read: dir.path(),
                shown: &shown,
            }),
            Snapshot::Remove => None,
        };
        load_fixups_with(config, &graph, community)?
    };
    let (matrix, warnings) = prune_with(&graph, &config.platforms, &|key, name, platform| {
        fixups.excludes(key, name, platform)
    });
    for w in &warnings {
        eprint!("{}", render(w));
    }

    let plan = build_plan(&graph, &matrix, config, &fixups)?;

    let table_path = third_party_dir.join("packages.toml");
    let loaded = packages::load(&table_path)?;

    if check {
        return run_check(&plan, &loaded);
    }
    run_vendor(plan, loaded, &table_path, snapshot, opts)
}

/// What `vendor` does to `<third_party_dir>/community-fixups` once the
/// downloads have succeeded.
enum Snapshot {
    /// Registry `none`: remove the directory if there is one.
    Remove,
    /// Replace the directory with this staged one.
    Install(tempfile::TempDir),
}

/// Copy the registry's applicable fixups into a fresh directory beside the
/// final one (so installing is a rename), or `Remove` when there is no
/// registry. Fixup errors are all printed, and nothing is left behind.
fn stage_snapshot(
    config: &Config,
    graph: &Graph,
    third_party_dir: &Path,
    no_network: bool,
) -> Result<Snapshot> {
    let value = registry_value(config).unwrap_or_default();
    // `registry` is where the files are read; `shown` is how a diagnostic
    // names them, which for GitHub is never a path inside the cache.
    let (registry, shown, rev) = match &config.fixups.registry {
        FixupRegistry::None => return Ok(Snapshot::Remove),
        FixupRegistry::File(path) => (path.clone(), path.clone(), None),
        FixupRegistry::Github { owner, repo } => {
            let sha = require_pin(config)?
                .expect("a pinned GitHub registry has a commit")
                .to_string();
            let reg = GithubRegistry {
                owner: owner.clone(),
                repo: repo.clone(),
            };
            let dir = registry::fetch(
                &crate::fetch::agent(),
                &Endpoints::from_env(),
                &Cache::open()?,
                &reg,
                &sha,
                no_network,
            )?;
            let shown = reg.shown(&sha);
            (dir, shown, Some(sha))
        }
    };
    std::fs::create_dir_all(third_party_dir)
        .with_context(|| format!("creating {}", third_party_dir.display()))?;
    let staging = tempfile::Builder::new()
        .prefix(".pudu-community-")
        .tempdir_in(third_party_dir)
        .with_context(|| {
            format!(
                "creating a temporary directory in {}",
                third_party_dir.display()
            )
        })?;
    match snapshot::stage(
        &registry,
        &shown,
        &value,
        rev.as_deref(),
        &lockfile_names(graph),
        staging.path(),
    ) {
        Ok(_) => Ok(Snapshot::Install(staging)),
        Err(errors) => {
            for e in &errors {
                eprint!("{}", render(e));
            }
            // A bad registry should not hide a bad local file until the next
            // run: read the local layer alone and report that too.
            let local = load_fixups_counting(config, graph, None).err().unwrap_or(0);
            Err(CliError::FixupsInvalid {
                count: errors.len() + local,
            }
            .into())
        }
    }
}

/// What `install_snapshot` moved, so the outcome can be kept or undone.
#[derive(Debug)]
struct Installed {
    dest: PathBuf,
    /// The previous `community-fixups`, renamed to a dot-prefixed sibling.
    aside: Option<PathBuf>,
}

impl Installed {
    /// The table is written: drop the old snapshot. Failing to is only a
    /// warning; the new one is already in place.
    fn keep(self) {
        if let Some(aside) = self.aside
            && let Err(e) = remove_any(&aside)
        {
            eprintln!(
                "warning: could not remove {}: {e}; it is safe to delete",
                aside.display()
            );
        }
    }

    /// The table was not written: put the old snapshot (or its absence)
    /// back, as it was.
    fn undo(self) {
        if let Err(e) = remove_any(&self.dest) {
            eprintln!("warning: could not remove {}: {e}", self.dest.display());
            return;
        }
        if let Some(aside) = &self.aside
            && let Err(e) = std::fs::rename(aside, &self.dest)
        {
            eprintln!(
                "warning: could not restore {} from {}: {e}",
                self.dest.display(),
                aside.display()
            );
        }
    }
}

/// Remove a file, symlink or directory; absent is fine.
fn remove_any(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

type Rename<'a> = &'a dyn Fn(&Path, &Path) -> std::io::Result<()>;

/// Move the old snapshot aside and the staged one in. A failure here puts the
/// old one back. Nothing is deleted until `Installed::keep`.
fn install_snapshot(
    third_party_dir: &Path,
    snapshot: Snapshot,
    rename: Rename<'_>,
) -> Result<Installed> {
    let dest = third_party_dir.join(snapshot::DIR);
    let aside = match std::fs::symlink_metadata(&dest) {
        Ok(_) => {
            let aside = third_party_dir.join(format!(
                ".pudu-community-old-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos())
            ));
            rename(&dest, &aside).with_context(|| format!("moving {} aside", dest.display()))?;
            Some(aside)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {}", dest.display())),
    };
    let installed = Installed { dest, aside };
    if let Snapshot::Install(staged) = snapshot {
        // A temporary directory is private to its owner; the snapshot should
        // look like any other directory the user's umask would create.
        #[cfg(unix)]
        if let Some(mode) = crate::fsutil::probe_umask_mode(third_party_dir) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(
                staged.path(),
                std::fs::Permissions::from_mode(mode | 0o111),
            );
        }
        if let Err(e) = rename(staged.path(), &installed.dest) {
            let dest = installed.dest.clone();
            installed.undo();
            return Err(e).with_context(|| format!("installing {}", dest.display()));
        }
    }
    Ok(installed)
}

/// Install the snapshot, run `write_table`, and keep the result only when
/// both succeed: otherwise the previous snapshot is restored.
fn install_then(
    third_party_dir: &Path,
    snapshot: Snapshot,
    rename: Rename<'_>,
    write_table: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let installed = install_snapshot(third_party_dir, snapshot, rename)?;
    match write_table() {
        Ok(()) => {
            installed.keep();
            Ok(())
        }
        Err(e) => {
            installed.undo();
            Err(e)
        }
    }
}

/// Resolve every surviving package to a URL and an integrity, with no
/// network access. `--check` needs exactly this and nothing more.
pub(crate) fn build_plan(
    graph: &Graph,
    matrix: &crate::platform::prune::Matrix,
    config: &crate::config::Config,
    fixups: &crate::fixup::FixupSet,
) -> Result<Plan> {
    let mut plan = Plan {
        expected: BTreeMap::new(),
        requests: BTreeMap::new(),
        has_bin: BTreeMap::new(),
    };
    // Sorted, so the reported list is stable run to run.
    let mut unsupported: BTreeSet<String> = BTreeSet::new();

    for snapshot_key in matrix.platforms_by_node.keys() {
        let node = &graph.nodes[snapshot_key];
        // An injected workspace package is built from the importer's own
        // sources: nothing to fetch, and not an unsupported resolution.
        if node.workspace.is_some() {
            continue;
        }
        // A package a fixup replaces is supplied by a Buck target: no row,
        // no download, and nothing for the script gate to see.
        if fixups.replaced(snapshot_key).is_some() {
            continue;
        }
        let key = format!("{}@{}", node.name, node.version);
        // Peer instances of one package share a tarball, so the first
        // snapshot key to reach a given name@version settles it.
        if plan.expected.contains_key(&key) {
            continue;
        }

        let (url, integrity) = match &node.meta.resolution {
            Resolution::Integrity { integrity } => (
                tarball_url(&node.name, &node.version, &config.registry)?.to_string(),
                integrity.clone(),
            ),
            // The private-registry shape: an absolute URL that pnpm recorded,
            // with a hash to check it against. Fetched verbatim.
            Resolution::Tarball {
                tarball,
                integrity: Some(i),
            } => (tarball.clone(), i.clone()),
            // The `github:` shape: no hash exists for these bytes anywhere.
            Resolution::Tarball { .. } => {
                unsupported.insert(format!("{key} (url, no integrity)"));
                continue;
            }
            Resolution::Git { .. } => {
                unsupported.insert(format!("{key} (git)"));
                continue;
            }
            Resolution::Directory { .. } => {
                unsupported.insert(format!("{key} (directory)"));
                continue;
            }
        };

        plan.expected.insert(
            key.clone(),
            Expected {
                url: url.clone(),
                sha512: integrity.clone(),
            },
        );
        plan.has_bin.insert(key.clone(), node.meta.has_bin);
        plan.requests.insert(
            key.clone(),
            Request {
                key,
                name: node.name.clone(),
                url,
                integrity,
            },
        );
    }

    // Reported together rather than raced, so a repo with four git
    // dependencies learns about all four in one run.
    if !unsupported.is_empty() {
        return Err(VendorError::UnsupportedResolution {
            packages: unsupported.into_iter().collect(),
        }
        .into());
    }
    Ok(plan)
}

/// Whether an existing table entry already reflects `req`, so no fetch is
/// needed.
///
/// Both fields must match. The URL alone is not enough: a package can move
/// registries (or an alternate mirror is configured) without pnpm's recorded
/// hash changing, and carrying that over would silently keep serving the old
/// bytes. The hash alone is not enough either — that is the same mistake in
/// the other direction, keeping a stale URL forever merely because the bytes
/// it once fetched happen to coincide with what is wanted now.
fn is_carried_over(existing: Option<&Entry>, req: &Request) -> bool {
    existing.is_some_and(|e| e.url == req.url && e.sha512 == req.integrity)
}

fn run_check(plan: &Plan, loaded: &Loaded) -> Result<()> {
    let differences = packages::staleness(&plan.expected, loaded);
    if differences.is_empty() {
        eprintln!(
            "packages.toml is up to date ({} packages)",
            plan.expected.len()
        );
        return Ok(());
    }
    // The error carries the count; the detail goes out here so the user sees
    // every difference, not just how many there were.
    for d in &differences {
        eprintln!("  {d}");
    }
    Err(VendorError::Stale {
        differences: differences.iter().map(ToString::to_string).collect(),
    }
    .into())
}

fn run_vendor(
    plan: Plan,
    loaded: Loaded,
    table_path: &Path,
    snapshot: Snapshot,
    opts: VendorOpts,
) -> Result<()> {
    let VendorOpts {
        jobs,
        no_network,
        verbose,
    } = opts;
    let existing = match &loaded {
        Loaded::Present(s) => s.entries.clone(),
        Loaded::Absent | Loaded::WrongVersion(_) => BTreeMap::new(),
    };

    // Carry over anything already recorded at the same URL and hash. A
    // one-package version bump costs one download. The trade is explicit: a
    // recorded sha256 is never re-checked against upstream once written,
    // which is also what makes `packages.toml` an audit artifact.
    let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
    let mut todo: Vec<Request> = Vec::new();
    let mut unchanged = 0usize;
    for (key, req) in plan.requests {
        match existing
            .get(&key)
            .filter(|e| is_carried_over(Some(e), &req))
        {
            Some(e) => {
                entries.insert(key, e.clone());
                unchanged += 1;
            }
            None => todo.push(req),
        }
    }

    let fetcher = Fetcher::new(jobs, no_network, verbose, Cache::open()?);
    let (results, stats) = fetcher.run(todo);

    let mut failures: Vec<VendorError> = Vec::new();
    for (key, outcome) in results {
        match outcome {
            Ok((verified, warnings)) => {
                for w in &warnings {
                    eprint!("{}", render(w));
                }
                let lockfile_says = plan.has_bin[&key];
                let found = verified.inspection.bin.len();
                // A cross-check, never a source of truth: `hasBin` is a flag
                // pnpm derives from registry metadata, and the archive is what
                // the build will actually consume.
                if lockfile_says != (found > 0) {
                    eprint!(
                        "{}",
                        render(&VendorWarning::HasBinDisagreement {
                            key: key.clone(),
                            lockfile: lockfile_says,
                            found,
                        })
                    );
                }
                let want = &plan.expected[&key];
                entries.insert(
                    key,
                    Entry {
                        url: want.url.clone(),
                        sha512: want.sha512.clone(),
                        sha256: verified.sha256,
                        size: verified.size,
                        root: verified.inspection.root,
                        bin: verified.inspection.bin,
                        has_install_script: verified.inspection.has_install_script,
                    },
                );
            }
            Err(e) => failures.push(e),
        }
    }

    if !failures.is_empty() {
        // `main` renders the returned error, so printing it here too would
        // say the same thing twice. Everything after the first is printed
        // here, under a line that says so.
        if failures.len() > 1 {
            eprintln!(
                "{} packages failed; the first is reported at the end, the rest follow:",
                failures.len()
            );
            for e in failures.iter().skip(1) {
                eprint!("{}", render(e));
            }
        }
        return Err(failures.swap_remove(0).into());
    }

    // Downloads done: the snapshot goes in first, the old one kept aside,
    // then the table; if the table cannot be written the old snapshot comes
    // back.
    let table = PackageTable { entries };
    install_then(
        table_path.parent().unwrap_or(Path::new(".")),
        snapshot,
        &|from, to| std::fs::rename(from, to),
        || write_atomic(table_path, &table.render()),
    )?;
    eprintln!(
        "vendored {} packages ({} downloaded, {} cached, {} unchanged)",
        table.entries.len(),
        stats.downloaded,
        stats.cached,
        unchanged
    );
    Ok(())
}

/// Write via a temporary file and rename, so an interrupted run leaves the
/// previous table intact rather than a half-written one.
fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)
        .with_context(|| format!("creating a temporary file in {}", dir.display()))?;
    std::io::Write::write_all(&mut tmp, text.as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    crate::fsutil::apply_probed_mode(&tmp, crate::fsutil::probe_umask_mode(dir));
    tmp.persist(path)
        .with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use url::Url;

    use super::*;
    use crate::config::{
        BuckConfig, Config, FixupRegistry, FixupsConfig, Platform, RegistryConfig, ScriptsConfig,
        StoreConfig, WorkspaceConfig,
    };
    use crate::lock::graph::{Graph, Node};
    use crate::lock::types::{PackageMeta, Resolution};
    use crate::platform::prune::Matrix;
    use crate::platform::{Cpu, Os};

    // --- Fixture builders ---------------------------------------------

    fn registry_config(default: &str, scopes: &[(&str, &str)]) -> RegistryConfig {
        RegistryConfig {
            default: Url::parse(default).unwrap(),
            scopes: scopes
                .iter()
                .map(|(k, v)| (k.to_string(), Url::parse(v).unwrap()))
                .collect(),
        }
    }

    /// A minimal but complete `Config`. `build_plan` reads only `.registry`,
    /// so every other field is a placeholder — but a placeholder that type
    /// checks, so a future field added to `Config` fails this file to
    /// compile rather than silently defaulting.
    fn config(registry: RegistryConfig) -> Config {
        Config {
            lockfile_path: "pnpm-lock.yaml".into(),
            third_party_dir: "third-party/node".into(),
            platforms: BTreeMap::from([(
                "linux-x64-gnu".to_string(),
                Platform {
                    os: Os::Linux,
                    cpu: Cpu::X64,
                    libc: None,
                    constraints: None,
                },
            )]),
            registry,
            fixups: FixupsConfig {
                registry: FixupRegistry::None,
                registry_rev: None,
                allow_local_overrides: false,
            },
            scripts: ScriptsConfig::default(),
            buck: BuckConfig {
                file_name: "BUCK".to_string(),
                node_toolchain: "toolchains//:node".to_string(),
                package_prefix: None,
                toolchain_bzl: None,
            },
            store: StoreConfig { hoist: true },
            workspace: WorkspaceConfig {
                package_target: "pkg".to_string(),
                targets: BTreeMap::new(),
            },
        }
    }

    fn meta(resolution: Resolution) -> PackageMeta {
        PackageMeta {
            resolution,
            engines: Default::default(),
            os: None,
            cpu: None,
            libc: None,
            has_bin: false,
            deprecated: None,
            peer_dependencies: Default::default(),
            peer_dependencies_meta: Default::default(),
            bundled_dependencies: Vec::new(),
        }
    }

    fn node(name: &str, version: &str, m: PackageMeta) -> Node {
        Node {
            name: name.into(),
            version: version.into(),
            peers: Vec::new(),
            target_name: format!("{name}@{version}").replace('/', "+"),
            optional: false,
            meta: m,
            edges: Vec::new(),
            workspace: None,
        }
    }

    fn graph(nodes: Vec<(&str, Node)>) -> Graph {
        Graph {
            nodes: nodes.into_iter().map(|(k, n)| (k.to_string(), n)).collect(),
            roots: Vec::new(),
            cycles: Vec::new(),
        }
    }

    /// A `Matrix` naming exactly `snapshot_keys` as survivors, on one
    /// nominal platform. `build_plan` reads only `platforms_by_node`, so
    /// `views` is left empty — real pruning is S2's own tests' job.
    fn matrix(snapshot_keys: &[&str]) -> Matrix {
        Matrix {
            views: BTreeMap::new(),
            platforms_by_node: snapshot_keys
                .iter()
                .map(|k| (k.to_string(), BTreeSet::from(["linux-x64-gnu".to_string()])))
                .collect(),
        }
    }

    fn integrity(s: &str) -> Resolution {
        Resolution::Integrity {
            integrity: s.to_string(),
        }
    }

    fn as_vendor_error(err: &anyhow::Error) -> &VendorError {
        err.downcast_ref::<VendorError>()
            .unwrap_or_else(|| panic!("expected a VendorError, got: {err:#}"))
    }

    // --- Resolution dispatch --------------------------------------------

    #[test]
    fn integrity_resolution_derives_the_url_via_tarball_url_and_honours_scope() {
        let g = graph(vec![(
            "@scope/pkg@1.0.0",
            node("@scope/pkg", "1.0.0", meta(integrity("sha512-abc"))),
        )]);
        let m = matrix(&["@scope/pkg@1.0.0"]);
        let cfg = config(registry_config(
            "https://registry.npmjs.org",
            &[("@scope", "https://npm.mycorp.example")],
        ));

        let plan = build_plan(&g, &m, &cfg, &crate::fixup::FixupSet::default()).unwrap();
        let req = &plan.requests["@scope/pkg@1.0.0"];
        assert_eq!(
            req.url,
            "https://npm.mycorp.example/@scope/pkg/-/pkg-1.0.0.tgz"
        );
        assert_eq!(req.integrity, "sha512-abc");
        assert_eq!(plan.expected["@scope/pkg@1.0.0"].url, req.url);
    }

    #[test]
    fn tarball_with_integrity_is_fetched_at_the_recorded_url_verbatim() {
        // The registry-derived URL would be
        // `https://registry.npmjs.org/pkg/-/pkg-1.0.0.tgz` — deliberately
        // different from the recorded one below, so a regression that
        // re-derives instead of trusting the recorded URL is caught.
        let g = graph(vec![(
            "pkg@1.0.0",
            node(
                "pkg",
                "1.0.0",
                meta(Resolution::Tarball {
                    tarball: "https://mirror.example/pkg-1.0.0.tgz".to_string(),
                    integrity: Some("sha512-def".to_string()),
                }),
            ),
        )]);
        let m = matrix(&["pkg@1.0.0"]);
        let cfg = config(registry_config("https://registry.npmjs.org", &[]));

        let plan = build_plan(&g, &m, &cfg, &crate::fixup::FixupSet::default()).unwrap();
        let req = &plan.requests["pkg@1.0.0"];
        assert_eq!(req.url, "https://mirror.example/pkg-1.0.0.tgz");
        assert_eq!(req.integrity, "sha512-def");
    }

    #[test]
    fn tarball_without_integrity_is_unsupported() {
        let g = graph(vec![(
            "pkg@1.0.0",
            node(
                "pkg",
                "1.0.0",
                meta(Resolution::Tarball {
                    tarball: "https://mirror.example/pkg-1.0.0.tgz".to_string(),
                    integrity: None,
                }),
            ),
        )]);
        let m = matrix(&["pkg@1.0.0"]);
        let cfg = config(registry_config("https://registry.npmjs.org", &[]));

        let err = build_plan(&g, &m, &cfg, &crate::fixup::FixupSet::default()).unwrap_err();
        match as_vendor_error(&err) {
            VendorError::UnsupportedResolution { packages } => {
                assert_eq!(packages, &["pkg@1.0.0 (url, no integrity)".to_string()]);
            }
            other => panic!("expected UnsupportedResolution, got {other:?}"),
        }
    }

    #[test]
    fn git_resolution_is_unsupported() {
        let g = graph(vec![(
            "pkg@1.0.0",
            node(
                "pkg",
                "1.0.0",
                meta(Resolution::Git {
                    repo: "https://example.com/pkg.git".to_string(),
                    commit: "abc123".to_string(),
                }),
            ),
        )]);
        let m = matrix(&["pkg@1.0.0"]);
        let cfg = config(registry_config("https://registry.npmjs.org", &[]));

        let err = build_plan(&g, &m, &cfg, &crate::fixup::FixupSet::default()).unwrap_err();
        match as_vendor_error(&err) {
            VendorError::UnsupportedResolution { packages } => {
                assert_eq!(packages, &["pkg@1.0.0 (git)".to_string()]);
            }
            other => panic!("expected UnsupportedResolution, got {other:?}"),
        }
    }

    #[test]
    fn directory_resolution_is_unsupported() {
        let g = graph(vec![(
            "pkg@1.0.0",
            node(
                "pkg",
                "1.0.0",
                meta(Resolution::Directory {
                    directory: "../lib".to_string(),
                    kind: "directory".to_string(),
                }),
            ),
        )]);
        let m = matrix(&["pkg@1.0.0"]);
        let cfg = config(registry_config("https://registry.npmjs.org", &[]));

        let err = build_plan(&g, &m, &cfg, &crate::fixup::FixupSet::default()).unwrap_err();
        match as_vendor_error(&err) {
            VendorError::UnsupportedResolution { packages } => {
                assert_eq!(packages, &["pkg@1.0.0 (directory)".to_string()]);
            }
            other => panic!("expected UnsupportedResolution, got {other:?}"),
        }
    }

    #[test]
    fn a_workspace_package_is_neither_fetched_nor_reported_unsupported() {
        let mut n = node(
            "lib",
            "file:packages/lib",
            meta(Resolution::Directory {
                directory: "packages/lib".to_string(),
                kind: "directory".to_string(),
            }),
        );
        n.workspace = Some("packages/lib".to_string());
        let g = graph(vec![("lib@file:packages/lib(react@18.3.1)", n)]);
        let m = matrix(&["lib@file:packages/lib(react@18.3.1)"]);
        let cfg = config(registry_config("https://registry.npmjs.org", &[]));

        let plan = build_plan(&g, &m, &cfg, &crate::fixup::FixupSet::default())
            .expect("a workspace package is not unsupported");
        assert!(plan.expected.is_empty());
    }

    #[test]
    fn a_directory_package_outside_the_workspace_is_still_unsupported() {
        let g = graph(vec![(
            "lib@file:elsewhere/lib",
            node(
                "lib",
                "file:elsewhere/lib",
                meta(Resolution::Directory {
                    directory: "elsewhere/lib".to_string(),
                    kind: "directory".to_string(),
                }),
            ),
        )]);
        let m = matrix(&["lib@file:elsewhere/lib"]);
        let cfg = config(registry_config("https://registry.npmjs.org", &[]));

        let err = build_plan(&g, &m, &cfg, &crate::fixup::FixupSet::default()).unwrap_err();
        match as_vendor_error(&err) {
            VendorError::UnsupportedResolution { packages } => {
                assert_eq!(
                    packages,
                    &["lib@file:elsewhere/lib (directory)".to_string()]
                );
            }
            other => panic!("expected UnsupportedResolution, got {other:?}"),
        }
    }

    /// Three unsupported packages of three different kinds are all named in
    /// one error, sorted — not the first one raced to the front.
    #[test]
    fn unsupported_resolutions_are_collected_together_not_raced() {
        let g = graph(vec![
            (
                "zgit@1.0.0",
                node(
                    "zgit",
                    "1.0.0",
                    meta(Resolution::Git {
                        repo: "https://example.com/zgit.git".to_string(),
                        commit: "abc".to_string(),
                    }),
                ),
            ),
            (
                "adir@1.0.0",
                node(
                    "adir",
                    "1.0.0",
                    meta(Resolution::Directory {
                        directory: "../lib".to_string(),
                        kind: "directory".to_string(),
                    }),
                ),
            ),
            (
                "murl@1.0.0",
                node(
                    "murl",
                    "1.0.0",
                    meta(Resolution::Tarball {
                        tarball: "https://mirror.example/m.tgz".to_string(),
                        integrity: None,
                    }),
                ),
            ),
        ]);
        let m = matrix(&["zgit@1.0.0", "adir@1.0.0", "murl@1.0.0"]);
        let cfg = config(registry_config("https://registry.npmjs.org", &[]));

        let err = build_plan(&g, &m, &cfg, &crate::fixup::FixupSet::default()).unwrap_err();
        match as_vendor_error(&err) {
            VendorError::UnsupportedResolution { packages } => {
                assert_eq!(
                    packages,
                    &[
                        "adir@1.0.0 (directory)".to_string(),
                        "murl@1.0.0 (url, no integrity)".to_string(),
                        "zgit@1.0.0 (git)".to_string(),
                    ]
                );
            }
            other => panic!("expected UnsupportedResolution, got {other:?}"),
        }
    }

    // --- Peer-instance dedup ---------------------------------------------

    /// Two snapshot keys for the same `name@version` collapse to one
    /// request. The second instance is deliberately given a resolution
    /// `build_plan` cannot handle (`Git`) rather than a matching
    /// `Integrity`: if the first-settles guard were ever removed, the
    /// second instance would be processed too, hit the `Git` arm, and turn
    /// this into an `UnsupportedResolution` error — so this test can tell
    /// the dedup guard apart from "the map happens to collapse duplicate
    /// keys anyway."
    #[test]
    fn two_snapshot_keys_for_the_same_name_at_version_share_one_request() {
        let g = graph(vec![
            (
                "pkg@1.0.0(peer@1.0.0)",
                node("pkg", "1.0.0", meta(integrity("sha512-abc"))),
            ),
            (
                "pkg@1.0.0(peer@2.0.0)",
                node(
                    "pkg",
                    "1.0.0",
                    meta(Resolution::Git {
                        repo: "https://example.com/pkg.git".to_string(),
                        commit: "abc".to_string(),
                    }),
                ),
            ),
        ]);
        let m = matrix(&["pkg@1.0.0(peer@1.0.0)", "pkg@1.0.0(peer@2.0.0)"]);
        let cfg = config(registry_config("https://registry.npmjs.org", &[]));

        let plan = build_plan(&g, &m, &cfg, &crate::fixup::FixupSet::default()).unwrap();
        assert_eq!(plan.requests.len(), 1);
        assert_eq!(plan.expected.len(), 1);
        assert!(plan.requests.contains_key("pkg@1.0.0"));
        assert_eq!(plan.requests["pkg@1.0.0"].integrity, "sha512-abc");
    }

    // --- Carry-over --------------------------------------------------------

    fn entry(url: &str, sha512: &str) -> Entry {
        Entry {
            url: url.to_string(),
            sha512: sha512.to_string(),
            sha256: "deadbeef".to_string(),
            size: 1,
            root: "package".to_string(),
            bin: BTreeMap::new(),
            has_install_script: false,
        }
    }

    fn request(url: &str, integrity: &str) -> Request {
        Request {
            key: "pkg@1.0.0".to_string(),
            name: "pkg".to_string(),
            url: url.to_string(),
            integrity: integrity.to_string(),
        }
    }

    #[test]
    fn matching_url_and_sha512_is_carried_over() {
        let existing = entry("https://x/pkg.tgz", "sha512-abc");
        let req = request("https://x/pkg.tgz", "sha512-abc");
        assert!(is_carried_over(Some(&existing), &req));
    }

    #[test]
    fn matching_url_but_different_sha512_is_not_carried_over() {
        let existing = entry("https://x/pkg.tgz", "sha512-abc");
        let req = request("https://x/pkg.tgz", "sha512-different");
        assert!(!is_carried_over(Some(&existing), &req));
    }

    /// The case that would silently keep a stale URL if the check were ever
    /// loosened to compare the hash alone.
    #[test]
    fn matching_sha512_but_different_url_is_not_carried_over() {
        let existing = entry("https://old.example/pkg.tgz", "sha512-abc");
        let req = request("https://new.example/pkg.tgz", "sha512-abc");
        assert!(!is_carried_over(Some(&existing), &req));
    }

    #[test]
    fn no_existing_entry_is_not_carried_over() {
        let req = request("https://x/pkg.tgz", "sha512-abc");
        assert!(!is_carried_over(None, &req));
    }
}

#[cfg(test)]
mod install_tests {
    use super::*;

    /// `<tp>/community-fixups/snapshot.toml` holding `old`.
    fn third_party_with_old() -> tempfile::TempDir {
        let tp = tempfile::tempdir().unwrap();
        let d = tp.path().join(snapshot::DIR);
        std::fs::create_dir_all(d.join("a")).unwrap();
        std::fs::write(d.join("snapshot.toml"), "old manifest").unwrap();
        std::fs::write(d.join("a/fixups.toml"), "labels = [\"old\"]\n").unwrap();
        tp
    }

    fn staged(tp: &Path) -> Snapshot {
        let dir = tempfile::Builder::new()
            .prefix(".pudu-community-")
            .tempdir_in(tp)
            .unwrap();
        std::fs::create_dir_all(dir.path().join("a")).unwrap();
        std::fs::write(dir.path().join("snapshot.toml"), "new manifest").unwrap();
        std::fs::write(dir.path().join("a/fixups.toml"), "labels = [\"new\"]\n").unwrap();
        Snapshot::Install(dir)
    }

    fn real(from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::rename(from, to)
    }

    fn dot_entries(tp: &Path) -> Vec<String> {
        std::fs::read_dir(tp)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with('.'))
            .collect()
    }

    fn assert_old_intact(tp: &Path) {
        let d = tp.join(snapshot::DIR);
        assert_eq!(
            std::fs::read_to_string(d.join("snapshot.toml")).unwrap(),
            "old manifest"
        );
        assert_eq!(
            std::fs::read_to_string(d.join("a/fixups.toml")).unwrap(),
            "labels = [\"old\"]\n"
        );
        assert_eq!(dot_entries(tp), Vec::<String>::new());
    }

    fn deny_install(from: &Path, to: &Path) -> std::io::Result<()> {
        if to.ends_with(snapshot::DIR) && from.to_string_lossy().contains(".pudu-community-") {
            return Err(std::io::Error::other("injected"));
        }
        real(from, to)
    }

    #[test]
    fn a_failed_rename_in_restores_the_old_snapshot() {
        let tp = third_party_with_old();
        let snap = staged(tp.path());
        let err = install_then(tp.path(), snap, &deny_install, || Ok(())).unwrap_err();
        assert!(format!("{err:#}").contains("injected"), "{err:#}");
        assert_old_intact(tp.path());
    }

    #[test]
    fn a_failed_table_write_restores_the_old_snapshot() {
        let tp = third_party_with_old();
        let snap = staged(tp.path());
        let err = install_then(tp.path(), snap, &real, || {
            // By now the new snapshot is in place, the old one aside.
            assert_eq!(
                std::fs::read_to_string(tp.path().join("community-fixups/snapshot.toml")).unwrap(),
                "new manifest"
            );
            Err(anyhow::anyhow!("table write failed"))
        })
        .unwrap_err();
        assert!(format!("{err:#}").contains("table write failed"));
        assert_old_intact(tp.path());
    }

    #[test]
    fn a_failed_table_write_with_no_old_snapshot_leaves_none() {
        let tp = tempfile::tempdir().unwrap();
        let snap = staged(tp.path());
        install_then(tp.path(), snap, &real, || Err(anyhow::anyhow!("no"))).unwrap_err();
        assert!(!tp.path().join(snapshot::DIR).exists());
        assert_eq!(dot_entries(tp.path()), Vec::<String>::new());
    }

    #[test]
    fn success_replaces_the_snapshot_and_removes_the_aside_copy() {
        let tp = third_party_with_old();
        let snap = staged(tp.path());
        install_then(tp.path(), snap, &real, || Ok(())).unwrap();
        let d = tp.path().join(snapshot::DIR);
        assert_eq!(
            std::fs::read_to_string(d.join("snapshot.toml")).unwrap(),
            "new manifest"
        );
        assert_eq!(dot_entries(tp.path()), Vec::<String>::new());
    }

    #[test]
    fn removing_the_snapshot_waits_for_the_table() {
        let tp = third_party_with_old();
        install_then(tp.path(), Snapshot::Remove, &real, || {
            Err(anyhow::anyhow!("no"))
        })
        .unwrap_err();
        assert_old_intact(tp.path());

        install_then(tp.path(), Snapshot::Remove, &real, || Ok(())).unwrap();
        assert!(!tp.path().join(snapshot::DIR).exists());
        assert_eq!(dot_entries(tp.path()), Vec::<String>::new());
    }
}
