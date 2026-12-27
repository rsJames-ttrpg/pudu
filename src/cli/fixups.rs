//! `pudu fixups show <pkg>` — the effective fixup of each version of a
//! package, as TOML. Read-only: no network, no writes.

use std::collections::BTreeSet;

use anyhow::Result;
use semver::Version;

use crate::cli::context::{load_fixups, load_validated};
use crate::error::CliError;
use crate::lock::Graph;

pub fn show(package: &str) -> Result<()> {
    let (config, lockfile) = load_validated()?;
    let graph = Graph::build(&lockfile)?;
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
    versions.sort_by(|a, b| match (Version::parse(a.0), Version::parse(b.0)) {
        (Ok(x), Ok(y)) => x.cmp(&y).then_with(|| a.0.cmp(b.0)),
        _ => a.0.cmp(b.0),
    });

    if fixups.fixup_dir(package).is_none() {
        println!("# no fixup for {package}");
        return Ok(());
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
    println!("{}", blocks.join("\n").trim_end_matches('\n'));
    Ok(())
}
