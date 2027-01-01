//! The lifecycle-script gate.
//!
//! pudu never runs a lifecycle script, so a package that declares one
//! (`has_install_script = true` in `packages.toml`) is a decision for a
//! human: most native packages get their binary from a platform
//! `optionalDependency` and do not need the script at all. `buckify` refuses
//! such a package until its name is acknowledged in `[scripts] allow`.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::ScriptGateError;
use crate::lock::SnapshotKey;
use crate::packages::Entry;

/// What the gate saw when it let a table through.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GateReport {
    /// Sorted `name@version` keys with a script whose name is allowed.
    pub allowed: Vec<String>,
    /// Sorted allow entries that match no package with a script.
    pub unused_allow: Vec<String>,
}

/// The package name of a table key (`name@version`, peer suffix tolerated).
fn name_of(key: &str) -> String {
    SnapshotKey::parse(key).map_or_else(|_| key.to_string(), |k| k.name)
}

/// Refuse every script-bearing package whose name is not in `allow`.
///
/// `placed` holds the keys some tree on some configured platform holds. A row
/// outside it is never installed, so it is not a decision for anyone.
pub fn gate(
    entries: &BTreeMap<String, Entry>,
    placed: &BTreeSet<String>,
    allow: &BTreeSet<String>,
) -> Result<GateReport, ScriptGateError> {
    let mut allowed = Vec::new();
    let mut refused = Vec::new();
    let mut seen_names = BTreeSet::new();
    for (key, entry) in entries {
        if !placed.contains(key) || !entry.has_install_script {
            continue;
        }
        let name = name_of(key);
        if allow.contains(&name) {
            allowed.push(key.clone());
        } else {
            refused.push(key.clone());
        }
        seen_names.insert(name);
    }

    if !refused.is_empty() {
        let mut names: BTreeSet<String> = allow.clone();
        names.extend(refused.iter().map(|k| name_of(k)));
        return Err(ScriptGateError {
            packages: refused,
            allow_line: names.into_iter().collect(),
        });
    }

    Ok(GateReport {
        allowed,
        unused_allow: allow
            .iter()
            .filter(|n| !seen_names.contains(*n))
            .cloned()
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(script: bool) -> Entry {
        Entry {
            url: String::new(),
            sha512: String::new(),
            sha256: String::new(),
            size: 0,
            root: "package".into(),
            bin: BTreeMap::new(),
            has_install_script: script,
        }
    }

    fn table(rows: &[(&str, bool)]) -> BTreeMap<String, Entry> {
        rows.iter()
            .map(|(k, s)| (k.to_string(), entry(*s)))
            .collect()
    }

    fn allow(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    /// `gate` with every row of the table placed in some tree.
    fn gate_all(
        entries: &BTreeMap<String, Entry>,
        allow: &BTreeSet<String>,
    ) -> Result<GateReport, ScriptGateError> {
        gate(entries, &entries.keys().cloned().collect(), allow)
    }

    #[test]
    fn no_script_packages_pass_with_an_empty_report() {
        let r = gate_all(&table(&[("ms@2.1.2", false)]), &allow(&[])).unwrap();
        assert_eq!(r, GateReport::default());
    }

    #[test]
    fn an_unlisted_script_package_is_an_error_naming_it() {
        let e = gate_all(&table(&[("esbuild@0.23.0", true)]), &allow(&[])).unwrap_err();
        assert_eq!(e.packages, ["esbuild@0.23.0"]);
        assert_eq!(e.allow_line, ["esbuild"]);
    }

    #[test]
    fn two_versions_of_one_package_are_both_listed_and_named_once() {
        let t = table(&[("esbuild@0.23.0", true), ("esbuild@0.21.5", true)]);
        let e = gate_all(&t, &allow(&[])).unwrap_err();
        assert_eq!(e.packages, ["esbuild@0.21.5", "esbuild@0.23.0"]);
        assert_eq!(e.allow_line, ["esbuild"]);
    }

    #[test]
    fn a_scoped_package_is_named_whole() {
        let e = gate_all(&table(&[("@prisma/client@6.0.0", true)]), &allow(&[])).unwrap_err();
        assert_eq!(e.allow_line, ["@prisma/client"]);
    }

    #[test]
    fn the_allow_line_keeps_names_already_allowed() {
        let t = table(&[("sharp@0.33.5", true), ("esbuild@0.23.0", true)]);
        let e = gate_all(&t, &allow(&["zzz", "esbuild"])).unwrap_err();
        assert_eq!(e.packages, ["sharp@0.33.5"]);
        assert_eq!(e.allow_line, ["esbuild", "sharp", "zzz"]);
    }

    #[test]
    fn an_allowed_package_is_reported_not_refused() {
        let r = gate_all(&table(&[("esbuild@0.23.0", true)]), &allow(&["esbuild"])).unwrap();
        assert_eq!(r.allowed, ["esbuild@0.23.0"]);
        assert!(r.unused_allow.is_empty());
    }

    #[test]
    fn an_allow_entry_with_no_script_package_is_unused() {
        let t = table(&[("ms@2.1.2", false)]);
        let r = gate_all(&t, &allow(&["ms", "left-pad"])).unwrap();
        assert_eq!(r.unused_allow, ["left-pad", "ms"]);
        assert!(r.allowed.is_empty());
    }

    #[test]
    fn a_package_without_a_script_is_never_listed() {
        let t = table(&[("ms@2.1.2", false), ("esbuild@0.23.0", true)]);
        let r = gate_all(&t, &allow(&["esbuild"])).unwrap();
        assert_eq!(r.allowed, ["esbuild@0.23.0"]);
    }

    #[test]
    fn every_name_the_gate_prints_passes_allow_validation() {
        let t = table(&[
            ("JSONStream@1.3.5", true),
            ("@prisma/client@6.0.0", true),
            ("esbuild@0.23.0", true),
        ]);
        let e = gate_all(&t, &allow(&[])).unwrap_err();
        assert_eq!(e.allow_line.len(), 3);
        for n in &e.allow_line {
            assert!(crate::config::is_script_allow_name(n), "{n}");
        }
    }

    #[test]
    fn an_unplaced_script_package_is_not_gated() {
        let t = table(&[("esbuild@0.23.0", true)]);
        let r = gate(&t, &BTreeSet::new(), &allow(&[])).unwrap();
        assert_eq!(r, GateReport::default());
        let r = gate(&t, &BTreeSet::new(), &allow(&["esbuild"])).unwrap();
        assert!(r.allowed.is_empty());
        assert_eq!(r.unused_allow, ["esbuild"]);
    }

    #[test]
    fn a_script_package_placed_on_one_platform_is_gated() {
        let t = table(&[("esbuild@0.23.0", true), ("sharp@0.33.5", true)]);
        let placed = BTreeSet::from(["esbuild@0.23.0".to_string()]);
        let e = gate(&t, &placed, &allow(&[])).unwrap_err();
        assert_eq!(e.packages, ["esbuild@0.23.0"]);
        assert_eq!(e.allow_line, ["esbuild"]);
    }
}
