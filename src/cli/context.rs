//! Loading the two files every command starts from.
//!
//! Two variants deliberately. `pudu debug` predates config validation and
//! reads whatever parses, so a developer can inspect a half-finished config;
//! `pudu vendor` fetches over the network from `[registry]`, so an invalid
//! registry URL has to be rejected before it is used.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result};

use crate::config::{Config, FixupRegistry};
use crate::error::{CliError, ConfigError, VendorError, render};
use crate::fixup::FixupSet;
use crate::fixup::load::CommunityDir;
use crate::lock::Graph;
use crate::lock::parse_lockfile;
use crate::lock::types::Lockfile;

fn read_config() -> Result<Config> {
    let config_path = Path::new("pudu.toml");
    let config_text =
        std::fs::read_to_string(config_path).map_err(|source| CliError::ConfigUnreadable {
            path: config_path.to_path_buf(),
            source,
        })?;
    Ok(Config::from_str(&config_text, config_path)?)
}

fn read_lockfile(config: &Config) -> Result<Lockfile> {
    let base = std::env::current_dir()?;
    let lockfile_path = base.join(&config.lockfile_path);
    // Distinguish "not found" from "found but unreadable" (e.g. permissions):
    // the latter is not a missing-file problem, and telling the user to edit
    // `lockfile_path` when the path is already correct is actively wrong
    // advice.
    let lock_text = std::fs::read_to_string(&lockfile_path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            ConfigError::LockfileNotFound {
                path: lockfile_path.clone(),
            }
        } else {
            ConfigError::LockfileUnreadable {
                path: lockfile_path.clone(),
                source,
            }
        }
    })?;

    let (lockfile, warnings) = parse_lockfile(&lock_text, &lockfile_path)?;
    for w in &warnings {
        eprint!("{}", render(w));
    }
    Ok(lockfile)
}

/// Load without validating `pudu.toml`. Used by `pudu debug`.
pub fn load_lenient() -> Result<(Config, Lockfile)> {
    let config = read_config()?;
    let lockfile = read_lockfile(&config)?;
    Ok((config, lockfile))
}

/// Load and validate. Validation errors are printed here, so the returned
/// `CliError::ConfigInvalid` is `already_reported` and `main` does not repeat
/// them.
pub fn load_validated() -> Result<(Config, Lockfile)> {
    let config = read_config()?;

    let base = std::env::current_dir()?;
    let (errors, warnings) = config.validate(&base);
    for w in &warnings {
        eprint!("{}", render(w));
    }
    if !errors.is_empty() {
        for e in &errors {
            eprint!("{}", render(e));
        }
        return Err(CliError::ConfigInvalid {
            count: errors.len(),
        }
        .into());
    }

    let lockfile = read_lockfile(&config)?;
    Ok((config, lockfile))
}

/// The `[fixups] registry` value as the user wrote it; `None` for `none`.
pub fn registry_value(config: &Config) -> Option<String> {
    match &config.fixups.registry {
        FixupRegistry::None => None,
        FixupRegistry::File(path) => Some(format!("file://{}", path.display())),
        FixupRegistry::Github { owner, repo } => Some(format!("github.com/{owner}/{repo}")),
    }
}

/// Names of the non-workspace packages in the lockfile, before platform
/// pruning: the packages a community fixup can apply to.
pub fn lockfile_names(graph: &Graph) -> BTreeSet<String> {
    graph
        .nodes
        .values()
        .filter(|n| n.workspace.is_none())
        .map(|n| n.name.clone())
        .collect()
}

/// A GitHub registry must be pinned to a commit before anything reads it.
/// Returns the pinned commit for a GitHub registry, and `None` (a no-op) for
/// `none` and `file://`.
pub fn require_pin(config: &Config) -> Result<Option<&str>> {
    match (
        &config.fixups.registry,
        config.fixups.registry_rev.as_deref(),
    ) {
        (FixupRegistry::Github { .. }, None) => Err(CliError::RegistryUnpinned {
            value: registry_value(config).unwrap_or_default(),
        }
        .into()),
        (FixupRegistry::Github { .. }, Some(sha)) => Ok(Some(sha)),
        _ => Ok(None),
    }
}

/// Why the committed snapshot under `third_party_dir` is out of date; empty
/// when it is current. Reads neither the registry nor the network, and does
/// not require a pin.
pub fn snapshot_staleness(
    config: &Config,
    graph: &Graph,
    third_party_dir: &Path,
) -> std::io::Result<Vec<String>> {
    crate::fixup::snapshot::staleness(
        third_party_dir,
        registry_value(config).as_deref(),
        match config.fixups.registry {
            FixupRegistry::Github { .. } => config.fixups.registry_rev.as_deref(),
            _ => None,
        },
        &lockfile_names(graph),
    )
}

/// `load_fixups` for the commands that read only the committed snapshot
/// (`buckify`, `buckify --check`, `vendor --check`): the snapshot is checked
/// against `pudu.toml` and the lockfile first, without reading the registry,
/// and every reason it is out of date is reported together (exit 5).
pub fn load_fixups_checked(config: &Config, graph: &Graph) -> Result<FixupSet> {
    require_pin(config)?;
    let third_party_dir = std::env::current_dir()?.join(&config.third_party_dir);
    let reasons = snapshot_staleness(config, graph, &third_party_dir).with_context(|| {
        format!(
            "reading {}",
            third_party_dir.join(crate::fixup::snapshot::DIR).display()
        )
    })?;
    if !reasons.is_empty() {
        for r in &reasons {
            eprintln!("  {r}");
        }
        return Err(VendorError::SnapshotStale { reasons }.into());
    }
    load_fixups(config, graph)
}

/// Load `<third_party_dir>/fixups/` and, when it exists,
/// `<third_party_dir>/community-fixups/`. Warnings are printed; every error is
/// printed, together, and a summary that `main` does not repeat is returned.
pub fn load_fixups(config: &Config, graph: &Graph) -> Result<FixupSet> {
    let community = std::env::current_dir()?
        .join(&config.third_party_dir)
        .join(crate::fixup::snapshot::DIR);
    load_fixups_with(
        config,
        graph,
        community.is_dir().then(|| CommunityDir::at(&community)),
    )
}

/// `load_fixups` with the community directory given: `None` loads local
/// fixups only.
pub fn load_fixups_with(
    config: &Config,
    graph: &Graph,
    community_dir: Option<CommunityDir<'_>>,
) -> Result<FixupSet> {
    load_fixups_counting(config, graph, community_dir).map_err(|count| {
        // The errors were printed already.
        CliError::FixupsInvalid { count }.into()
    })
}

/// `load_fixups_with` that returns the number of errors, all printed, rather
/// than an error: the caller may have more of its own to add.
pub fn load_fixups_counting(
    config: &Config,
    graph: &Graph,
    community_dir: Option<CommunityDir<'_>>,
) -> Result<FixupSet, usize> {
    let third_party_dir = match std::env::current_dir() {
        Ok(d) => d.join(&config.third_party_dir),
        Err(_) => std::path::PathBuf::from(&config.third_party_dir),
    };
    match FixupSet::load(&third_party_dir, community_dir, config, graph) {
        Ok((set, warnings)) => {
            for w in &warnings {
                eprint!("{}", render(w));
            }
            Ok(set)
        }
        Err(errors) => {
            for e in &errors {
                eprint!("{}", render(e));
            }
            Err(errors.len())
        }
    }
}
