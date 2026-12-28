//! `pudu fixups update [--rev <rev>]` — move the registry pin.
//!
//! Resolve the revision to a commit, run the whole of `pudu vendor` with the
//! new commit held in memory, print what changed in the snapshot, and only
//! then write the commit into `pudu.toml`. A failure before the last step
//! leaves `pudu.toml` as it was.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use crate::cli::context::{load_lenient, lockfile_names, registry_value};
use crate::cli::vendor::{self, VendorOpts};
use crate::config::{FixupRegistry, is_commit_hash};
use crate::error::{CliError, ConfigError, render};
use crate::fixup::registry::{self, Endpoints, GithubRegistry};
use crate::fixup::snapshot::{self, Manifest};
use crate::lock::Graph;

/// `pudu fixups update`.
pub fn run(rev: Option<String>, jobs: usize, no_network: bool, verbose: bool) -> Result<()> {
    // 1. Load and validate. The pin is about to be replaced, so a bad one is
    // not an error here; every other validation error still stops us, and is
    // reported as `load_validated` reports it.
    let (config, lockfile) = load_lenient()?;
    let base = std::env::current_dir()?;
    let (errors, warnings) = config.validate(&base);
    for w in &warnings {
        eprint!("{}", render(w));
    }
    let errors: Vec<ConfigError> = errors
        .into_iter()
        .filter(|e| !matches!(e, ConfigError::BadRegistryRev { .. }))
        .collect();
    if !errors.is_empty() {
        for e in &errors {
            eprint!("{}", render(e));
        }
        return Err(CliError::ConfigInvalid {
            count: errors.len(),
        }
        .into());
    }
    let FixupRegistry::Github { owner, repo } = &config.fixups.registry else {
        return Err(CliError::UpdateNeedsGithubRegistry {
            value: registry_value(&config),
        }
        .into());
    };
    let reg = GithubRegistry {
        owner: owner.clone(),
        repo: repo.clone(),
    };
    let value = reg.value();

    // 2. Resolve.
    let agent = crate::fetch::agent();
    let sha = registry::resolve(
        &agent,
        &Endpoints::from_env(),
        &reg,
        rev.as_deref().unwrap_or("HEAD"),
        no_network,
    )?;

    // 3. Nothing to do when the pin is that commit and the snapshot is
    // current. A pin that is not a hash (a tag) counts as no pin.
    let pin = config
        .fixups
        .registry_rev
        .as_deref()
        .filter(|r| is_commit_hash(r));
    let third_party_dir = base.join(&config.third_party_dir);
    if pin == Some(sha.as_str()) {
        let graph = Graph::build(&lockfile)?;
        let reasons =
            snapshot::staleness(&third_party_dir, Some(&value), pin, &lockfile_names(&graph))
                .with_context(|| {
                    format!("reading {}", third_party_dir.join(snapshot::DIR).display())
                })?;
        if reasons.is_empty() {
            println!("{value} is already at {sha}");
            return Ok(());
        }
    }

    // 4. The whole of `pudu vendor` at the new commit. It fetches the commit
    // (a cache hit after the first time) and installs the snapshot only if
    // everything else succeeds.
    let old = read_view(&third_party_dir)
        .with_context(|| format!("reading {}", third_party_dir.join(snapshot::DIR).display()))?;
    let mut next = config.clone();
    next.fixups.registry_rev = Some(sha.clone());
    vendor::run_with(
        &next,
        &lockfile,
        VendorOpts {
            jobs,
            no_network,
            verbose,
        },
    )?;

    // 5. What changed.
    let new = read_view(&third_party_dir)
        .with_context(|| format!("reading {}", third_party_dir.join(snapshot::DIR).display()))?;
    print!("{}", render_diff(&value, &old, &new));

    // 6. The pin.
    write_pin(Path::new("pudu.toml"), &sha)
        .map_err(|source| CliError::PinWriteFailed { sha, source })?;
    Ok(())
}

/// Set `fixups.registry_rev` in `pudu.toml`'s text, changing nothing else.
/// The key is added after `registry` when absent.
pub(crate) fn set_registry_rev(text: &str, sha: &str) -> Result<String, String> {
    use toml_edit::{DocumentMut, Item, Value};

    let mut doc: DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    let fixups = doc
        .get_mut("fixups")
        .and_then(Item::as_table_mut)
        .ok_or("there is no `[fixups]` table")?;

    if let Some(old) = fixups.get_mut("registry_rev") {
        // Keep the comment after the value and the spacing around it.
        let mut value = Value::from(sha);
        if let Some(v) = old.as_value() {
            *value.decor_mut() = v.decor().clone();
        }
        *old = Item::Value(value);
        return Ok(doc.to_string());
    }

    // `Table::insert` appends, so lift what follows `registry`, put the pin
    // in, and set the rest back with its comments.
    let keys: Vec<String> = fixups.iter().map(|(k, _)| k.to_string()).collect();
    let at = keys
        .iter()
        .position(|k| k == "registry")
        .ok_or("`[fixups]` has no `registry`")?;
    let after: Vec<_> = keys[at + 1..]
        .iter()
        .filter_map(|k| fixups.remove_entry(k))
        .collect();
    fixups.insert("registry_rev", Item::Value(Value::from(sha)));
    for (key, item) in after {
        fixups.insert_formatted(&key, item);
    }
    Ok(doc.to_string())
}

/// Rewrite `path` with the pin, through a temporary file beside it.
fn write_pin(path: &Path, sha: &str) -> io::Result<()> {
    let text = std::fs::read_to_string(path)?;
    let new =
        set_registry_rev(&text, sha).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".pudu-toml-")
        .tempfile_in(dir)?;
    io::Write::write_all(&mut tmp, new.as_bytes())?;
    tmp.as_file()
        .set_permissions(std::fs::metadata(path)?.permissions())?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// What a snapshot holds, as far as the diff needs.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SnapshotView {
    /// The manifest's `rev`.
    pub(crate) rev: Option<String>,
    /// How many packages the registry has fixups for.
    pub(crate) index: usize,
    /// Package, then each file under it (relative path) to its SHA-256.
    pub(crate) packages: BTreeMap<String, BTreeMap<String, String>>,
}

/// Read the snapshot under `third_party_dir`. An absent directory, an absent
/// manifest or one that does not parse is an empty view: `update` is about to
/// replace it.
pub(crate) fn read_view(third_party_dir: &Path) -> io::Result<SnapshotView> {
    let dir = third_party_dir.join(snapshot::DIR);
    let manifest = match std::fs::read_to_string(dir.join(snapshot::MANIFEST)) {
        Ok(text) => match Manifest::parse(&text) {
            Ok(m) => m,
            Err(_) => return Ok(SnapshotView::default()),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(SnapshotView::default()),
        Err(e) => return Err(e),
    };
    let mut packages = BTreeMap::new();
    for name in manifest.packages.keys() {
        let pkg = dir.join(name);
        if !pkg.is_dir() {
            continue;
        }
        let mut files = BTreeMap::new();
        for (rel, path) in snapshot::regular_files(&pkg)? {
            let hash = Sha256::digest(std::fs::read(&path)?);
            files.insert(rel, hash.iter().map(|b| format!("{b:02x}")).collect());
        }
        packages.insert(name.clone(), files);
    }
    Ok(SnapshotView {
        rev: manifest.rev,
        index: manifest.index.len(),
        packages,
    })
}

/// The text `update` prints: a header, one line per package that differs
/// (with its files when changed), and the index counts.
pub(crate) fn render_diff(registry: &str, old: &SnapshotView, new: &SnapshotView) -> String {
    let short = |rev: &Option<String>| match rev {
        Some(r) => r.chars().take(7).collect::<String>(),
        None => "(unpinned)".to_string(),
    };
    let mut out = format!("{registry}: {} -> {}\n", short(&old.rev), short(&new.rev));

    // The spec's example lists added, then changed, then removed packages,
    // each group by name; its prose says "one list, by name", which that
    // example does not follow. The example is what the tests pin.
    let mut added = Vec::new();
    let mut changed = Vec::new();
    let mut removed = Vec::new();
    for name in old.packages.keys().chain(new.packages.keys()) {
        match (old.packages.get(name), new.packages.get(name)) {
            (None, Some(_)) => added.push(name),
            (Some(_), None) => removed.push(name),
            (Some(a), Some(b)) if a != b => changed.push(name),
            _ => {}
        }
    }
    for list in [&mut added, &mut changed, &mut removed] {
        list.sort();
        list.dedup();
    }
    let any = !(added.is_empty() && changed.is_empty() && removed.is_empty());
    for name in added {
        out.push_str(&format!("  added    {name}\n"));
    }
    for name in changed {
        out.push_str(&format!("  changed  {name}\n"));
        let (a, b) = (&old.packages[name], &new.packages[name]);
        let mut files: Vec<&String> = a.keys().chain(b.keys()).collect();
        files.sort();
        files.dedup();
        for f in files {
            let note = match (a.get(f), b.get(f)) {
                (None, Some(_)) => " (added)",
                (Some(_), None) => " (removed)",
                (Some(x), Some(y)) if x != y => "",
                _ => continue,
            };
            out.push_str(&format!("             {f}{note}\n"));
        }
    }
    for name in removed {
        out.push_str(&format!("  removed  {name}\n"));
    }
    if !any {
        out.push_str("  no changes to the packages in this lockfile\n");
    }
    out.push_str(&format!(
        "registry fixups: {} -> {}\n",
        old.index, new.index
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "1234567890abcdef1234567890abcdef12345678";

    #[test]
    fn set_registry_rev_replaces_the_value_and_keeps_the_comment() {
        let text = "[fixups]\nregistry = \"github.com/a/b\"\nregistry_rev =   \"v1\"   # the pin\nallow_local_overrides = true\n";
        assert_eq!(
            set_registry_rev(text, SHA).unwrap(),
            format!(
                "[fixups]\nregistry = \"github.com/a/b\"\nregistry_rev =   \"{SHA}\"   # the pin\nallow_local_overrides = true\n"
            )
        );
    }

    #[test]
    fn set_registry_rev_adds_the_key_after_registry() {
        let text = "lockfile_path = \"x\"\n\n[fixups]\n# where\nregistry = \"github.com/a/b\"\n# keep this\nallow_local_overrides = true\n\n[buck]\nx = 1\n";
        assert_eq!(
            set_registry_rev(text, SHA).unwrap(),
            format!(
                "lockfile_path = \"x\"\n\n[fixups]\n# where\nregistry = \"github.com/a/b\"\nregistry_rev = \"{SHA}\"\n# keep this\nallow_local_overrides = true\n\n[buck]\nx = 1\n"
            )
        );
    }

    #[test]
    fn set_registry_rev_ignores_a_commented_out_key_and_odd_spacing() {
        let text = "[fixups]   # fixups\nregistry   =   \"github.com/a/b\"   # here\n# registry_rev = \"abc\"\n\n\n# trailing\n";
        assert_eq!(
            set_registry_rev(text, SHA).unwrap(),
            format!(
                "[fixups]   # fixups\nregistry   =   \"github.com/a/b\"   # here\nregistry_rev = \"{SHA}\"\n# registry_rev = \"abc\"\n\n\n# trailing\n"
            )
        );
    }

    #[test]
    fn set_registry_rev_with_only_registry_in_the_table() {
        assert_eq!(
            set_registry_rev("[fixups]\nregistry = \"github.com/a/b\"\n", SHA).unwrap(),
            format!("[fixups]\nregistry = \"github.com/a/b\"\nregistry_rev = \"{SHA}\"\n")
        );
        assert_eq!(
            set_registry_rev("[fixups]\nregistry = \"github.com/a/b\"", SHA).unwrap(),
            format!("[fixups]\nregistry = \"github.com/a/b\"\nregistry_rev = \"{SHA}\"\n")
        );
    }

    #[test]
    fn set_registry_rev_refuses_a_file_with_no_fixups_table() {
        assert!(set_registry_rev("a = 1\n", SHA).is_err());
    }

    fn view(rev: Option<&str>, index: usize, pkgs: &[(&str, &[(&str, &str)])]) -> SnapshotView {
        SnapshotView {
            rev: rev.map(str::to_string),
            index,
            packages: pkgs
                .iter()
                .map(|(n, files)| {
                    (
                        n.to_string(),
                        files
                            .iter()
                            .map(|(f, h)| (f.to_string(), h.to_string()))
                            .collect(),
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn render_diff_matches_the_spec_example() {
        let old = view(
            Some("1111111aaaa"),
            12,
            &[
                ("isarray", &[("fixups.toml", "a"), ("patches/old.txt", "o")]),
                ("left-pad", &[("fixups.toml", "l")]),
            ],
        );
        let new = view(
            Some("2222222bbbb"),
            14,
            &[
                (
                    "isarray",
                    &[("fixups.toml", "b"), ("patches/marker.txt", "m")],
                ),
                ("sharp", &[("fixups.toml", "s")]),
            ],
        );
        assert_eq!(
            render_diff("github.com/acme/pudu-fixups", &old, &new),
            "github.com/acme/pudu-fixups: 1111111 -> 2222222\n  added    sharp\n  changed  isarray\n             fixups.toml\n             patches/marker.txt (added)\n             patches/old.txt (removed)\n  removed  left-pad\nregistry fixups: 12 -> 14\n"
        );
    }

    #[test]
    fn render_diff_says_when_nothing_differs() {
        let v = view(Some("1111111"), 3, &[("a", &[("fixups.toml", "x")])]);
        let w = view(Some("2222222"), 3, &[("a", &[("fixups.toml", "x")])]);
        assert_eq!(
            render_diff("github.com/o/r", &v, &w),
            "github.com/o/r: 1111111 -> 2222222\n  no changes to the packages in this lockfile\nregistry fixups: 3 -> 3\n"
        );
    }

    #[test]
    fn render_diff_from_no_snapshot_is_unpinned() {
        let new = view(Some("2222222"), 2, &[("a", &[("fixups.toml", "x")])]);
        assert_eq!(
            render_diff("github.com/o/r", &SnapshotView::default(), &new),
            "github.com/o/r: (unpinned) -> 2222222\n  added    a\nregistry fixups: 0 -> 2\n"
        );
    }

    #[test]
    fn read_view_of_a_missing_snapshot_is_empty() {
        let tp = tempfile::tempdir().unwrap();
        assert_eq!(read_view(tp.path()).unwrap(), SnapshotView::default());
    }
}
