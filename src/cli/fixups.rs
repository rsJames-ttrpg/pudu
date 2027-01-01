//! `pudu fixups show <pkg>` — the effective fixup of each version of a
//! package, as TOML. Read-only: no network, no writes.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result};
use semver::Version;

use crate::cli::context::{load_fixups, load_validated, snapshot_staleness};
use crate::config::Config;
use crate::error::CliError;
use crate::lock::Graph;

/// Semver versions ascending, then versions that are not semver by string.
fn version_order(a: &str, b: &str) -> std::cmp::Ordering {
    let key = |v: &str| {
        let parsed = Version::parse(v).ok();
        (parsed.is_none(), parsed, v.to_string())
    };
    key(a).cmp(&key(b))
}

/// `# <heading>: <path relative to pudu.toml's directory>`, the file's text
/// with trailing whitespace trimmed, and one blank line.
fn layer_block(heading: &str, path: &Path, base: &Path) -> Result<String> {
    let rel: Vec<_> = path
        .strip_prefix(base)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(format!(
        "# {heading}: {}\n{}\n\n",
        rel.join("/"),
        text.trim_end()
    ))
}

/// Say on stderr that the snapshot shown is out of date, or that it could not
/// be checked. Advisory only: `show` goes on either way.
fn warn_if_stale(config: &Config, graph: &Graph) {
    let Ok(base) = std::env::current_dir() else {
        return;
    };
    let third_party_dir = base.join(&config.third_party_dir);
    let reasons = match snapshot_staleness(config, graph, &third_party_dir) {
        Ok(reasons) => reasons,
        Err(e) => {
            eprintln!("warning: could not check the community snapshot: {e}");
            return;
        }
    };
    if reasons.is_empty() {
        return;
    }
    // A parse error's reason spans several lines; the first says what is wrong.
    let reasons: Vec<&str> = reasons
        .iter()
        .filter_map(|r| r.lines().map(str::trim).find(|l| !l.is_empty()))
        .collect();
    eprintln!(
        "warning: the community snapshot is stale: {}; run `pudu vendor`",
        reasons.join("; ")
    );
}

pub fn show(package: &str) -> Result<()> {
    let (config, lockfile) = load_validated()?;
    let graph = Graph::build(&lockfile)?;
    // Before loading, so it also explains errors a stale snapshot causes.
    warn_if_stale(&config, &graph);
    let fixups = load_fixups(&config, &graph)?;

    // One entry per distinct version; peer-suffixed instances of a version
    // are the same version. Workspace packages are never fixup targets.
    let mut versions: Vec<(&str, &str)> = Vec::new();
    let mut seen = BTreeSet::new();
    for (key, node) in &graph.nodes {
        if node.name == package && node.workspace.is_none() && seen.insert(node.version.as_str()) {
            versions.push((node.version.as_str(), key.as_str()));
        }
    }
    if versions.is_empty() {
        return Err(CliError::PackageNotInLockfile {
            name: package.to_string(),
        }
        .into());
    }
    versions.sort_by(|a, b| version_order(a.0, b.0));

    if fixups.fixup_dir(package).is_none() {
        println!("# no fixup for {package}");
        return Ok(());
    }

    // With a community layer, each layer's file as it is on disk comes first.
    let mut out = String::new();
    let (community, local, replaced) = fixups.layers(package);
    if let Some(community) = community {
        let base = std::env::current_dir()?;
        let heading = if replaced {
            "community (replaced by the local fixup)"
        } else {
            "community"
        };
        out.push_str(&layer_block(heading, community, &base)?);
        if let Some(local) = local {
            out.push_str(&layer_block("local", local, &base)?);
        }
    }

    let mut blocks = Vec::new();
    for (version, key) in versions {
        // `validate` requires at least one platform; names iterate sorted.
        let per_platform: Vec<(&str, String)> = config
            .platforms
            .iter()
            .map(|(name, p)| {
                let toml = fixups.effective(key, Some((name, p))).to_toml();
                (name.as_str(), toml)
            })
            .collect();
        if per_platform.iter().all(|(_, t)| *t == per_platform[0].1) {
            blocks.push(format!("# {package}@{version}\n{}", per_platform[0].1));
        } else {
            for (name, toml) in &per_platform {
                blocks.push(format!("# {package}@{version} on {name}\n{toml}"));
            }
        }
    }
    println!("{out}{}", blocks.join("\n").trim_end_matches('\n'));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_ascending_then_the_rest_by_string() {
        let mut v = vec!["5x", "10.0.0", "9.0.0", "1.0.0-rc.1", "1.0.0", "4x"];
        v.sort_by(|a, b| version_order(a, b));
        assert_eq!(v, ["1.0.0-rc.1", "1.0.0", "9.0.0", "10.0.0", "4x", "5x"]);
    }
}
