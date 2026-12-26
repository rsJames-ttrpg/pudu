//! Workspace packages: reading the `package.json` of a directory the lockfile
//! lists as an importer.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::Value;

use crate::error::WorkspaceError;
use crate::tarball::{command_name, contained_path, is_url_safe};

/// What pudu needs from a workspace package's `package.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    /// Bin name to path within the package.
    pub bin: BTreeMap<String, String>,
    /// Peer dependency names only.
    pub peer_dependencies: BTreeSet<String>,
}

/// Read `<lockfile_dir>/<importer>/package.json`; the importer `.` is the
/// lockfile directory itself.
///
/// `bin` follows the rules `tarball` applies to a registry package: the string
/// form is named after the package without its scope, and a bin whose name
/// pnpm would reject or whose path leaves the package is left out.
pub fn read_manifest(lockfile_dir: &Path, importer: &str) -> Result<Manifest, WorkspaceError> {
    let path = lockfile_dir.join(importer).join("package.json");
    let text =
        std::fs::read_to_string(&path).map_err(|source| WorkspaceError::ManifestUnreadable {
            path: path.clone(),
            source,
        })?;
    let invalid = |reason: String| WorkspaceError::ManifestInvalid {
        path: path.clone(),
        reason,
    };
    let json: Value = serde_json::from_str(&text).map_err(|e| invalid(e.to_string()))?;
    let Some(object) = json.as_object() else {
        return Err(invalid("it is not a JSON object".to_string()));
    };
    let name = match object.get("name").and_then(Value::as_str) {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => return Err(invalid("it has no `name`".to_string())),
    };

    let mut bin = BTreeMap::new();
    let mut add = |bin_name: &str, rel: &str| {
        if is_url_safe(bin_name)
            && let Some(rel) = contained_path(rel)
        {
            bin.insert(bin_name.to_string(), rel);
        }
    };
    match object.get("bin") {
        Some(Value::String(rel)) => add(command_name(&name), rel),
        Some(Value::Object(map)) => {
            for (raw, rel) in map {
                if let Some(rel) = rel.as_str() {
                    add(command_name(raw), rel);
                }
            }
        }
        _ => {}
    }

    let peer_dependencies = object
        .get("peerDependencies")
        .and_then(Value::as_object)
        .map(|peers| peers.keys().cloned().collect())
        .unwrap_or_default();

    Ok(Manifest {
        name,
        bin,
        peer_dependencies,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, importer: &str, json: &str) {
        let d = if importer == "." {
            dir.to_path_buf()
        } else {
            dir.join(importer)
        };
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("package.json"), json).unwrap();
    }

    #[test]
    fn a_manifest_gives_name_bins_and_peer_names() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            "packages/lib",
            r#"{"name":"lib","bin":{"lib":"./bin/lib.js","other":"o.js"},
                "peerDependencies":{"react":"^18","react-dom":"^18"}}"#,
        );
        let m = read_manifest(d.path(), "packages/lib").unwrap();
        assert_eq!(m.name, "lib");
        assert_eq!(
            m.bin,
            BTreeMap::from([
                ("lib".to_string(), "bin/lib.js".to_string()),
                ("other".to_string(), "o.js".to_string()),
            ])
        );
        assert_eq!(
            m.peer_dependencies,
            BTreeSet::from(["react".to_string(), "react-dom".to_string()])
        );
    }

    #[test]
    fn a_string_bin_is_named_after_the_package_without_its_scope() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            "packages/lib",
            r#"{"name":"@scope/lib","bin":"cli.js"}"#,
        );
        let m = read_manifest(d.path(), "packages/lib").unwrap();
        assert_eq!(
            m.bin,
            BTreeMap::from([("lib".to_string(), "cli.js".to_string())])
        );
    }

    #[test]
    fn a_missing_manifest_names_the_file() {
        let d = tempfile::tempdir().unwrap();
        let err = read_manifest(d.path(), "packages/gone").unwrap_err();
        let WorkspaceError::ManifestUnreadable { path, .. } = err else {
            panic!("{err:?}");
        };
        assert_eq!(path, d.path().join("packages/gone/package.json"));
    }

    #[test]
    fn a_manifest_without_a_name_is_invalid() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "packages/lib", r#"{"version":"1.0.0"}"#);
        let err = read_manifest(d.path(), "packages/lib").unwrap_err();
        assert!(
            matches!(err, WorkspaceError::ManifestInvalid { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn the_root_importer_reads_the_lockfile_directorys_manifest() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), ".", r#"{"name":"root"}"#);
        let m = read_manifest(d.path(), ".").unwrap();
        assert_eq!(m.name, "root");
        assert!(m.bin.is_empty() && m.peer_dependencies.is_empty());
    }
}
