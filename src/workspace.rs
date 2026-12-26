//! Workspace packages: reading the `package.json` of a directory the lockfile
//! lists as an importer.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::Value;

use crate::error::WorkspaceError;
use crate::lock::graph::{Edge, EdgeKind, Graph, Node, Root, RootKind};
use crate::lock::snapshot_key::target_name;
use crate::lock::types::{PackageMeta, Resolution};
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
/// form is named after the package without its scope. Where `tarball` leaves
/// out a bin whose name pnpm would reject or whose path leaves the package,
/// this is the user's own source, so such a bin (or one whose path is not a
/// string) is [`WorkspaceError::ManifestInvalid`] instead.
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
    let mut add = |bin_name: &str, rel: &Value| -> Result<(), WorkspaceError> {
        let Some(rel) = rel.as_str() else {
            return Err(invalid(format!(
                "bin `{bin_name}`: its path is not a string"
            )));
        };
        if !is_url_safe(bin_name) {
            return Err(invalid(format!(
                "bin `{bin_name}`: the name is not one pnpm can link"
            )));
        }
        let Some(contained) = contained_path(rel) else {
            return Err(invalid(format!(
                "bin `{bin_name}`: the path `{rel}` leaves the package"
            )));
        };
        bin.insert(bin_name.to_string(), contained);
        Ok(())
    };
    match object.get("bin") {
        None => {}
        Some(rel @ Value::String(_)) => add(command_name(&name), rel)?,
        Some(Value::Object(map)) => {
            for (raw, rel) in map {
                add(command_name(raw), rel)?;
            }
        }
        Some(_) => {
            return Err(invalid(
                "`bin` is neither a path nor an object of paths".to_string(),
            ));
        }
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

/// The importers that some importer or injected node depends on as a
/// workspace package: every `Root::link` value and every `Node::workspace`.
pub fn workspace_importers(graph: &Graph) -> BTreeSet<String> {
    let links = graph.roots.iter().filter_map(|r| r.link.clone());
    let injected = graph.nodes.values().filter_map(|n| n.workspace.clone());
    links.chain(injected).collect()
}

/// One importer's view of the graph with its link-form workspace
/// dependencies folded in (spec §5.2, link form).
///
/// `graph.cycles` is the input graph's, not recomputed: nothing downstream of
/// `fold` reads it (only `pudu debug print-graph`, from the unfolded graph).
#[derive(Debug, Clone, PartialEq)]
pub struct Folded {
    /// The input graph plus one synthetic node per workspace package the
    /// importer reaches; the importer's `link:` roots now have targets.
    pub graph: Graph,
    /// Keys of the synthetic nodes.
    pub added: BTreeSet<String>,
}

/// Turn `importer`'s link-form workspace dependencies into the nodes the
/// injected form would have recorded, so a tree can be built from the result
/// exactly as from an injected lockfile.
///
/// Each workspace package reachable from `importer` becomes one node,
/// `<manifest name>@file:<importer path>`, with no peer suffix. Its edges are
/// its own importer entry's production and optional dependencies, except
/// that each name in its manifest's `peerDependencies` that `importer` has a
/// root for links to `importer`'s copy instead. Only `importer`'s own roots
/// are retargeted; the graph's other importers are left as they are.
///
/// When the graph already has a node under the key fold would synthesize and
/// that node is the same workspace package (a lockfile mixing the forms,
/// where an injected snapshot depends on it), that node is used as pnpm
/// recorded it: the link targets it and nothing is added for it.
///
/// Fails when the tree would hold two versions of one peer
/// ([`WorkspaceError::PeerDisagreement`]), when a reached workspace package
/// has no entry in `manifests`, or when a synthetic node would take a key or
/// store directory another node already has.
pub fn fold(
    graph: &Graph,
    importer: &str,
    manifests: &BTreeMap<String, Manifest>,
) -> Result<Folded, WorkspaceError> {
    let mut folder = Folder {
        graph,
        importer,
        manifests,
        keys: BTreeMap::new(),
        target_names: graph
            .nodes
            .iter()
            .map(|(key, node)| (node.target_name.clone(), key.clone()))
            .collect(),
        pending: Vec::new(),
    };
    for root in roots_of(graph, importer) {
        if let Some(linked) = &root.link {
            folder.key_of(linked)?;
        }
    }
    let mut added: BTreeMap<String, Node> = BTreeMap::new();
    while let Some(package) = folder.pending.pop() {
        let node = folder.synthesize(package)?;
        added.insert(folder.keys[package].clone(), node);
    }

    let mut out = graph.clone();
    for root in out.roots.iter_mut().filter(|r| r.importer == importer) {
        if let Some(linked) = &root.link {
            root.target = Some(folder.keys[linked.as_str()].clone());
        }
    }
    let added_keys = added.keys().cloned().collect();
    out.nodes.extend(added);
    Ok(Folded {
        graph: out,
        added: added_keys,
    })
}

/// What a root resolves to: a snapshot key, or (link form) an importer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Dep<'g> {
    Node(&'g str),
    Importer(&'g str),
}

impl<'g> Dep<'g> {
    fn of(root: &'g Root) -> Option<Self> {
        match (&root.target, &root.link) {
            (Some(key), _) => Some(Dep::Node(key)),
            (None, Some(importer)) => Some(Dep::Importer(importer)),
            (None, None) => None,
        }
    }

    /// How an error message shows this dependency under the name `name`:
    /// the version alone when the key is plain `<name>@<version>`.
    fn shown(self, name: &str) -> String {
        match self {
            Dep::Node(key) => key
                .strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('@'))
                .unwrap_or(key)
                .to_string(),
            Dep::Importer(importer) => format!("link:{importer}"),
        }
    }
}

fn roots_of<'g>(graph: &'g Graph, importer: &'g str) -> impl Iterator<Item = &'g Root> {
    graph.roots.iter().filter(move |r| r.importer == importer)
}

/// The edge kind a workspace package's node gets for one of its own roots:
/// production and optional dependencies are linked, dev ones are not.
fn installs(root: &Root) -> Option<EdgeKind> {
    match root.kind {
        RootKind::Prod => Some(EdgeKind::Prod),
        RootKind::Optional => Some(EdgeKind::Optional),
        RootKind::Dev => None,
    }
}

struct Folder<'g> {
    graph: &'g Graph,
    /// The tree's importer.
    importer: &'g str,
    manifests: &'g BTreeMap<String, Manifest>,
    /// Workspace importer → its synthetic node's key, assigned on first use
    /// so a cycle of workspace packages terminates.
    keys: BTreeMap<&'g str, String>,
    /// Store directory name → the key that has it, for collision checks.
    target_names: BTreeMap<String, String>,
    /// Workspace importers with a key but no node yet.
    pending: Vec<&'g str>,
}

impl<'g> Folder<'g> {
    /// The synthetic key for workspace importer `package`, queuing its node
    /// the first time it is asked for.
    fn key_of(&mut self, package: &'g str) -> Result<String, WorkspaceError> {
        if let Some(key) = self.keys.get(package) {
            return Ok(key.clone());
        }
        let manifest =
            self.manifests
                .get(package)
                .ok_or_else(|| WorkspaceError::MissingManifest {
                    importer: package.to_string(),
                })?;
        let key = format!("{}@file:{package}", manifest.name);
        // A lockfile can mix the forms: with pnpm's default
        // `dedupeInjectedDeps`, an injected snapshot can depend on
        // `<name>@file:<package>` while another importer links the same
        // package. That node is the one fold would synthesize, written by
        // pnpm: reuse it, edges and all, rather than add a second.
        if self
            .graph
            .nodes
            .get(&key)
            .is_some_and(|n| n.workspace.as_deref() == Some(package))
        {
            self.keys.insert(package, key.clone());
            return Ok(key);
        }
        let target = target_name(&key);
        let other = if self.graph.nodes.contains_key(&key) {
            Some(key.clone())
        } else {
            self.target_names.get(&target).cloned()
        };
        if let Some(other) = other {
            return Err(WorkspaceError::StoreCollision {
                importer: package.to_string(),
                key,
                other,
            });
        }
        self.target_names.insert(target, key.clone());
        self.keys.insert(package, key.clone());
        self.pending.push(package);
        Ok(key)
    }

    fn resolve(&mut self, dep: Dep<'g>) -> Result<String, WorkspaceError> {
        match dep {
            Dep::Node(key) => Ok(key.to_string()),
            Dep::Importer(importer) => self.key_of(importer),
        }
    }

    /// The node for workspace importer `package`, whose key is assigned.
    fn synthesize(&mut self, package: &'g str) -> Result<Node, WorkspaceError> {
        let graph = self.graph;
        let manifest = &self.manifests[package];

        let mut edges: BTreeMap<String, Edge> = BTreeMap::new();
        for root in roots_of(graph, package) {
            let (Some(kind), Some(dep)) = (installs(root), Dep::of(root)) else {
                continue;
            };
            let target = self.resolve(dep)?;
            edges.insert(
                root.link_name.clone(),
                Edge {
                    link_name: root.link_name.clone(),
                    target,
                    kind,
                },
            );
        }

        let provided = self.provided(package);
        self.check_peers(package, &provided)?;
        for (peer, dep) in provided {
            let target = self.resolve(dep)?;
            edges.insert(
                peer.to_string(),
                Edge {
                    link_name: peer.to_string(),
                    target,
                    kind: EdgeKind::Prod,
                },
            );
        }

        Ok(Node {
            name: manifest.name.clone(),
            version: format!("file:{package}"),
            peers: Vec::new(),
            target_name: target_name(&self.keys[package]),
            optional: false,
            meta: PackageMeta {
                resolution: Resolution::Directory {
                    directory: package.to_string(),
                    kind: "directory".to_string(),
                },
                engines: BTreeMap::new(),
                os: None,
                cpu: None,
                libc: None,
                has_bin: false,
                deprecated: None,
                peer_dependencies: BTreeMap::new(),
                peer_dependencies_meta: BTreeMap::new(),
                bundled_dependencies: Vec::new(),
            },
            edges: edges.into_values().collect(),
            workspace: Some(package.to_string()),
        })
    }

    /// The peer check (spec §5.2): for each peer the tree's importer
    /// provides, `package`'s own entry for that name (dev included) must be
    /// the same one, or else out of reach of what `package` installs.
    ///
    /// The walk starts from `package`'s production and optional roots less
    /// the peers being replaced: those links will point at the importer's
    /// copies, so `package`'s own entries for them are not placed on their
    /// account.
    fn check_peers(
        &self,
        package: &'g str,
        provided: &BTreeMap<&'g str, Dep<'g>>,
    ) -> Result<(), WorkspaceError> {
        let graph = self.graph;
        let mut reachable: Option<BTreeSet<Dep<'g>>> = None;
        for (&peer, &theirs) in provided {
            let Some(own) = roots_of(graph, package)
                .filter(|r| r.link_name == peer)
                .find_map(Dep::of)
            else {
                continue;
            };
            if own == theirs {
                continue;
            }
            let reachable =
                reachable.get_or_insert_with(|| self.reach(self.installed(package).collect()));
            if reachable.contains(&own) {
                return Err(WorkspaceError::PeerDisagreement {
                    consumer: self.importer.to_string(),
                    package: package.to_string(),
                    peer: peer.to_string(),
                    consumer_version: theirs.shown(peer),
                    package_version: own.shown(peer),
                });
            }
        }
        Ok(())
    }

    /// The peers of workspace importer `package` that the tree's importer
    /// provides, under a root of any kind, with what it provides.
    fn provided(&self, package: &str) -> BTreeMap<&'g str, Dep<'g>> {
        let (graph, manifests) = (self.graph, self.manifests);
        let Some(manifest) = manifests.get(package) else {
            return BTreeMap::new();
        };
        manifest
            .peer_dependencies
            .iter()
            .filter_map(|peer| {
                let dep = roots_of(graph, self.importer)
                    .filter(|r| r.link_name == *peer)
                    .find_map(Dep::of)?;
                Some((peer.as_str(), dep))
            })
            .collect()
    }

    /// What workspace importer `package`'s own entry still links once
    /// folded: its production and optional roots, less the peers the tree's
    /// importer provides (those links point at the importer's copies, so
    /// `package`'s own entries for them are not placed on their account).
    fn installed(&self, package: &'g str) -> impl Iterator<Item = Dep<'g>> + use<'g> {
        let provided = self.provided(package);
        roots_of(self.graph, package)
            .filter(|r| installs(r).is_some())
            .filter(move |r| !provided.contains_key(r.link_name.as_str()))
            .filter_map(Dep::of)
    }

    /// Everything reachable from `start` in the folded tree: through
    /// snapshot edges, and into a workspace package through what it
    /// `installed`.
    fn reach(&self, start: Vec<Dep<'g>>) -> BTreeSet<Dep<'g>> {
        let mut seen: BTreeSet<Dep<'g>> = BTreeSet::new();
        let mut stack = start;
        while let Some(dep) = stack.pop() {
            if !seen.insert(dep) {
                continue;
            }
            match dep {
                Dep::Node(key) => {
                    if let Some(node) = self.graph.nodes.get(key) {
                        stack.extend(node.edges.iter().map(|e| Dep::Node(&e.target)));
                    }
                }
                Dep::Importer(importer) => stack.extend(self.installed(importer)),
            }
        }
        seen
    }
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

    /// `read_manifest`'s error reason for `json` at `packages/lib`, which
    /// must be `ManifestInvalid` naming that file.
    fn invalid_reason(json: &str) -> String {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "packages/lib", json);
        match read_manifest(d.path(), "packages/lib").unwrap_err() {
            WorkspaceError::ManifestInvalid { path, reason } => {
                assert_eq!(path, d.path().join("packages/lib/package.json"));
                reason
            }
            err => panic!("{err:?}"),
        }
    }

    #[test]
    fn a_bin_name_pnpm_would_reject_is_invalid_and_named() {
        let reason = invalid_reason(r#"{"name":"lib","bin":{"bad name":"cli.js"}}"#);
        assert!(reason.contains("bin `bad name`"), "{reason}");
    }

    #[test]
    fn a_string_bin_whose_derived_name_is_unsafe_is_invalid() {
        let reason = invalid_reason(r#"{"name":"@scope/bad name","bin":"cli.js"}"#);
        assert!(reason.contains("bin `bad name`"), "{reason}");
    }

    #[test]
    fn a_bin_path_that_leaves_the_package_is_invalid_and_named() {
        let reason = invalid_reason(r#"{"name":"lib","bin":{"lib":"../outside.js"}}"#);
        assert!(reason.contains("bin `lib`"), "{reason}");
        assert!(reason.contains("../outside.js"), "{reason}");
    }

    #[test]
    fn a_bin_path_that_is_not_a_string_is_invalid_and_named() {
        let reason = invalid_reason(r#"{"name":"lib","bin":{"lib":3}}"#);
        assert!(reason.contains("bin `lib`"), "{reason}");
    }

    #[test]
    fn a_bin_that_is_neither_a_path_nor_an_object_is_invalid() {
        let reason = invalid_reason(r#"{"name":"lib","bin":["cli.js"]}"#);
        assert!(reason.contains("`bin`"), "{reason}");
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

#[cfg(test)]
mod fold_tests {
    use super::*;
    use crate::buck::store::{Tree, TreeSpec, build};
    use crate::lock::graph::{Edge, EdgeKind, RootKind};
    use crate::lock::parse_lockfile;
    use crate::lock::types::Resolution;

    /// Registry packages every test lockfile may use.
    const TABLES: &str = r#"
packages:
  js-tokens@4.0.0: {resolution: {integrity: sha512-j}}
  left-pad@1.3.0: {resolution: {integrity: sha512-l}}
  loose-envify@1.4.0: {resolution: {integrity: sha512-e}}
  ms@2.1.2: {resolution: {integrity: sha512-m}}
  react-dom@18.2.0:
    resolution: {integrity: sha512-d}
    peerDependencies: {react: ^18.2.0}
  react@18.2.0: {resolution: {integrity: sha512-r2}}
  react@18.3.1: {resolution: {integrity: sha512-r3}}
  scheduler@0.23.2: {resolution: {integrity: sha512-s}}
snapshots:
  js-tokens@4.0.0: {}
  left-pad@1.3.0: {}
  loose-envify@1.4.0: {dependencies: {js-tokens: 4.0.0}}
  ms@2.1.2: {}
  react-dom@18.2.0(react@18.2.0):
    dependencies: {loose-envify: 1.4.0, react: 18.2.0, scheduler: 0.23.2}
  react-dom@18.2.0(react@18.3.1):
    dependencies: {loose-envify: 1.4.0, react: 18.3.1, scheduler: 0.23.2}
  react@18.2.0: {dependencies: {loose-envify: 1.4.0}}
  react@18.3.1: {dependencies: {loose-envify: 1.4.0}}
  scheduler@0.23.2: {dependencies: {loose-envify: 1.4.0}}
"#;

    /// A link-form graph: `importers` is the body of the `importers:` table.
    fn graph(importers: &str) -> Graph {
        let yaml = format!("lockfileVersion: '9.0'\nimporters:\n{importers}{TABLES}");
        let (lf, _) = parse_lockfile(&yaml, Path::new("/x/pnpm-lock.yaml")).expect("parses");
        Graph::build(&lf).expect("builds")
    }

    fn manifest(name: &str, peers: &[&str]) -> Manifest {
        Manifest {
            name: name.to_string(),
            bin: BTreeMap::new(),
            peer_dependencies: peers.iter().map(|p| p.to_string()).collect(),
        }
    }

    fn manifests(entries: &[(&str, Manifest)]) -> BTreeMap<String, Manifest> {
        entries
            .iter()
            .map(|(k, m)| (k.to_string(), m.clone()))
            .collect()
    }

    fn edge(link_name: &str, target: &str) -> Edge {
        Edge {
            link_name: link_name.to_string(),
            target: target.to_string(),
            kind: EdgeKind::Prod,
        }
    }

    fn root_target<'g>(g: &'g Graph, importer: &str, link_name: &str) -> Option<&'g str> {
        g.roots
            .iter()
            .find(|r| r.importer == importer && r.link_name == link_name)
            .unwrap_or_else(|| panic!("{importer} has no root {link_name}"))
            .target
            .as_deref()
    }

    const LIB: &str = "lib@file:packages/lib";
    const UTIL: &str = "util@file:packages/util";

    #[test]
    fn a_link_root_becomes_a_node_with_the_packages_production_dependencies() {
        let g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib:
    dependencies:
      ms: {specifier: 2.1.2, version: 2.1.2}
    devDependencies:
      left-pad: {specifier: 1.3.0, version: 1.3.0}
"#,
        );
        let f = fold(
            &g,
            "packages/app",
            &manifests(&[("packages/lib", manifest("lib", &[]))]),
        )
        .unwrap();
        let n = &f.graph.nodes[LIB];
        assert_eq!(n.edges, vec![edge("ms", "ms@2.1.2")]);
        assert_eq!(n.name, "lib");
        assert_eq!(n.version, "file:packages/lib");
        assert!(n.peers.is_empty());
        assert_eq!(n.target_name, "lib@file+packages+lib");
        assert_eq!(n.workspace.as_deref(), Some("packages/lib"));
        assert!(!n.optional);
        assert_eq!(
            n.meta.resolution,
            Resolution::Directory {
                directory: "packages/lib".to_string(),
                kind: "directory".to_string(),
            }
        );
        assert_eq!(root_target(&f.graph, "packages/app", "lib"), Some(LIB));
        assert_eq!(f.added, BTreeSet::from([LIB.to_string()]));
    }

    #[test]
    fn a_workspace_package_reached_through_another_is_folded_too() {
        let g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib:
    dependencies:
      util: {specifier: 'workspace:*', version: link:../util}
  packages/util:
    dependencies:
      ms: {specifier: 2.1.2, version: 2.1.2}
"#,
        );
        let f = fold(
            &g,
            "packages/app",
            &manifests(&[
                ("packages/lib", manifest("lib", &[])),
                ("packages/util", manifest("util", &[])),
            ]),
        )
        .unwrap();
        assert_eq!(f.graph.nodes[LIB].edges, vec![edge("util", UTIL)]);
        assert_eq!(f.graph.nodes[UTIL].edges, vec![edge("ms", "ms@2.1.2")]);
        assert_eq!(f.added, BTreeSet::from([LIB.to_string(), UTIL.to_string()]));
    }

    #[test]
    fn two_workspace_packages_that_depend_on_each_other_fold_once_each() {
        let g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib:
    dependencies:
      util: {specifier: 'workspace:*', version: link:../util}
  packages/util:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
"#,
        );
        let f = fold(
            &g,
            "packages/app",
            &manifests(&[
                ("packages/lib", manifest("lib", &[])),
                ("packages/util", manifest("util", &[])),
            ]),
        )
        .unwrap();
        assert_eq!(f.added, BTreeSet::from([LIB.to_string(), UTIL.to_string()]));
        assert_eq!(f.graph.nodes.len(), g.nodes.len() + 2);
        assert_eq!(f.graph.nodes[LIB].edges, vec![edge("util", UTIL)]);
        assert_eq!(f.graph.nodes[UTIL].edges, vec![edge("lib", LIB)]);
    }

    #[test]
    fn a_declared_peer_is_linked_to_the_consumers_copy() {
        let g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
      react: {specifier: 18.3.1, version: 18.3.1}
  packages/lib:
    dependencies:
      ms: {specifier: 2.1.2, version: 2.1.2}
    devDependencies:
      react: {specifier: 18.3.1, version: 18.3.1}
"#,
        );
        let f = fold(
            &g,
            "packages/app",
            &manifests(&[("packages/lib", manifest("lib", &["react"]))]),
        )
        .unwrap();
        assert_eq!(
            f.graph.nodes[LIB].edges,
            vec![edge("ms", "ms@2.1.2"), edge("react", "react@18.3.1")]
        );
    }

    #[test]
    fn a_peer_the_consumer_lacks_keeps_the_packages_own_production_entry() {
        // `react` is a production dependency of lib's; `left-pad`, also a
        // peer, only a dev one, so it gets no link at all.
        let g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib:
    dependencies:
      react: {specifier: 18.2.0, version: 18.2.0}
    devDependencies:
      left-pad: {specifier: 1.3.0, version: 1.3.0}
"#,
        );
        let f = fold(
            &g,
            "packages/app",
            &manifests(&[("packages/lib", manifest("lib", &["left-pad", "react"]))]),
        )
        .unwrap();
        assert_eq!(
            f.graph.nodes[LIB].edges,
            vec![edge("react", "react@18.2.0")]
        );
    }

    /// The design spike's link-form workspace: app provides react 18.3.1;
    /// lib develops against 18.2.0 and, through `react-dom`, depends on it.
    const DISAGREEING: &str = r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
      react: {specifier: 18.3.1, version: 18.3.1}
  packages/lib:
    dependencies:
      ms: {specifier: 2.1.2, version: 2.1.2}
      react-dom: {specifier: 18.2.0, version: 18.2.0(react@18.2.0)}
    devDependencies:
      react: {specifier: 18.2.0, version: 18.2.0}
"#;

    #[test]
    fn disagreeing_peers_reachable_through_the_package_are_an_error() {
        let g = graph(DISAGREEING);
        let err = fold(
            &g,
            "packages/app",
            &manifests(&[("packages/lib", manifest("lib", &["react"]))]),
        )
        .unwrap_err();
        let WorkspaceError::PeerDisagreement {
            consumer,
            package,
            peer,
            consumer_version,
            package_version,
        } = &err
        else {
            panic!("{err:?}");
        };
        assert_eq!(consumer, "packages/app");
        assert_eq!(package, "packages/lib");
        assert_eq!(peer, "react");
        assert_eq!(consumer_version, "18.3.1");
        assert_eq!(package_version, "18.2.0");
        let help = miette::Diagnostic::help(&err).unwrap().to_string();
        assert!(
            help.contains("agree") && help.contains("injectWorkspacePackages: true"),
            "{help}"
        );
    }

    #[test]
    fn disagreeing_peers_the_package_only_develops_against_are_fine() {
        let g = graph(&DISAGREEING.replace(
            "      react-dom: {specifier: 18.2.0, version: 18.2.0(react@18.2.0)}\n",
            "",
        ));
        let f = fold(
            &g,
            "packages/app",
            &manifests(&[("packages/lib", manifest("lib", &["react"]))]),
        )
        .unwrap();
        assert_eq!(
            f.graph.nodes[LIB].edges,
            vec![edge("ms", "ms@2.1.2"), edge("react", "react@18.3.1")]
        );
    }

    #[test]
    fn a_peer_the_package_also_lists_as_a_dependency_is_replaced_without_complaint() {
        // lib's own production `react` is the very link the peer rule
        // replaces, so 18.2.0 never enters app's tree through lib.
        let g = graph(&DISAGREEING.replace(
            "      react-dom: {specifier: 18.2.0, version: 18.2.0(react@18.2.0)}\n    devDependencies:\n",
            "",
        ));
        let f = fold(
            &g,
            "packages/app",
            &manifests(&[("packages/lib", manifest("lib", &["react"]))]),
        )
        .unwrap();
        assert_eq!(
            f.graph.nodes[LIB].edges,
            vec![edge("ms", "ms@2.1.2"), edge("react", "react@18.3.1")]
        );
    }

    #[test]
    fn a_peer_replaced_in_a_workspace_package_further_down_is_not_a_disagreement() {
        // lib develops against react 18.2.0 and links util, which lists
        // react 18.2.0 as a production dependency. Both peer `react`, so in
        // the folded tree both link app's 18.3.1 and 18.2.0 is never placed.
        let g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
      react: {specifier: 18.3.1, version: 18.3.1}
  packages/lib:
    dependencies:
      util: {specifier: 'workspace:*', version: link:../util}
    devDependencies:
      react: {specifier: 18.2.0, version: 18.2.0}
  packages/util:
    dependencies:
      react: {specifier: 18.2.0, version: 18.2.0}
"#,
        );
        let f = fold(
            &g,
            "packages/app",
            &manifests(&[
                ("packages/lib", manifest("lib", &["react"])),
                ("packages/util", manifest("util", &["react"])),
            ]),
        )
        .unwrap();
        assert_eq!(
            f.graph.nodes[LIB].edges,
            vec![edge("react", "react@18.3.1"), edge("util", UTIL)]
        );
        assert_eq!(
            f.graph.nodes[UTIL].edges,
            vec![edge("react", "react@18.3.1")]
        );
    }

    #[test]
    fn an_aliased_workspace_dependency_keeps_the_alias_at_the_top_and_the_real_name_in_the_store() {
        let g = graph(
            r#"
  packages/app:
    dependencies:
      my-lib: {specifier: 'workspace:lib@*', version: link:../lib}
  packages/lib: {}
"#,
        );
        let f = fold(
            &g,
            "packages/app",
            &manifests(&[("packages/lib", manifest("lib", &[]))]),
        )
        .unwrap();
        assert_eq!(root_target(&f.graph, "packages/app", "my-lib"), Some(LIB));
        assert_eq!(f.graph.nodes[LIB].name, "lib");
    }

    #[test]
    fn other_importers_roots_are_left_alone() {
        let g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/other:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib: {}
"#,
        );
        let f = fold(
            &g,
            "packages/app",
            &manifests(&[("packages/lib", manifest("lib", &[]))]),
        )
        .unwrap();
        assert_eq!(root_target(&f.graph, "packages/other", "lib"), None);
        let others = |g: &Graph| {
            g.roots
                .iter()
                .filter(|r| r.importer != "packages/app")
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(others(&f.graph), others(&g));
    }

    #[test]
    fn an_importer_with_no_links_is_returned_unchanged() {
        let g = graph(
            r#"
  packages/app:
    dependencies:
      ms: {specifier: 2.1.2, version: 2.1.2}
  packages/other:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib: {}
"#,
        );
        let f = fold(&g, "packages/app", &BTreeMap::new()).unwrap();
        assert_eq!(f.graph, g);
        assert!(f.added.is_empty());
    }

    #[test]
    fn a_reachable_workspace_package_without_a_manifest_is_an_error() {
        let g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib: {}
"#,
        );
        let err = fold(&g, "packages/app", &BTreeMap::new()).unwrap_err();
        assert!(
            matches!(&err, WorkspaceError::MissingManifest { importer } if importer == "packages/lib"),
            "{err:?}"
        );
    }

    #[test]
    fn a_workspace_package_named_like_an_existing_node_is_an_error() {
        // A manifest name that, with the importer path, spells a key the
        // graph already has.
        let g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib: {}
"#,
        );
        let mut g = g;
        let ms = g.nodes["ms@2.1.2"].clone();
        g.nodes.insert(LIB.to_string(), ms);
        let err = fold(
            &g,
            "packages/app",
            &manifests(&[("packages/lib", manifest("lib", &[]))]),
        )
        .unwrap_err();
        assert!(
            matches!(&err, WorkspaceError::StoreCollision { importer, key, .. }
                if importer == "packages/lib" && key == LIB),
            "{err:?}"
        );
    }

    /// The link-form app → lib graph, plus a node with lib's synthetic key
    /// (as an injected snapshot elsewhere would give it) whose `workspace`
    /// is `owner`, and ms's edges standing in for pnpm's.
    fn graph_with_existing_lib(owner: &str) -> Graph {
        let mut g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib:
    dependencies:
      ms: {specifier: 2.1.2, version: 2.1.2}
"#,
        );
        let mut node = g.nodes["loose-envify@1.4.0"].clone();
        node.name = "lib".to_string();
        node.version = "file:packages/lib".to_string();
        node.target_name = target_name(LIB);
        node.workspace = Some(owner.to_string());
        g.nodes.insert(LIB.to_string(), node);
        g
    }

    #[test]
    fn a_node_pnpm_already_recorded_for_the_package_is_reused() {
        // Mixed forms: an injected snapshot depends on `lib@file:packages/lib`
        // while this importer links lib.
        let g = graph_with_existing_lib("packages/lib");
        let f = fold(
            &g,
            "packages/app",
            &manifests(&[("packages/lib", manifest("lib", &[]))]),
        )
        .expect("folds");
        assert!(f.added.is_empty(), "{:?}", f.added);
        assert_eq!(root_target(&f.graph, "packages/app", "lib"), Some(LIB));
        // pnpm's edges stand: the recorded node is not replaced by one
        // built from lib's importer entry.
        assert_eq!(f.graph.nodes[LIB], g.nodes[LIB]);
        assert_eq!(
            f.graph.nodes[LIB].edges,
            vec![edge("js-tokens", "js-tokens@4.0.0")]
        );
    }

    #[test]
    fn a_node_with_the_packages_key_but_another_workspace_is_still_a_collision() {
        let g = graph_with_existing_lib("packages/other");
        let err = fold(
            &g,
            "packages/app",
            &manifests(&[("packages/lib", manifest("lib", &[]))]),
        )
        .unwrap_err();
        assert!(
            matches!(&err, WorkspaceError::StoreCollision { importer, key, other }
                if importer == "packages/lib" && key == LIB && other == LIB),
            "{err:?}"
        );
    }

    #[test]
    fn workspace_importers_are_every_link_and_every_injected_package() {
        let mut g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib: {}
  packages/other: {}
"#,
        );
        g.nodes.get_mut("ms@2.1.2").unwrap().workspace = Some("packages/other".to_string());
        assert_eq!(
            workspace_importers(&g),
            BTreeSet::from(["packages/lib".to_string(), "packages/other".to_string()])
        );
    }

    /// One workspace where peers agree, in both lockfile forms (adapted from
    /// a pnpm 10.21.0 capture: lib's dev `react` raised to 18.3.1).
    const AGREEING_IMPORTERS: &str = r#"
  .: {}
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: LIB_VERSION}
      ms: {specifier: 2.1.2, version: 2.1.2}
      react: {specifier: 18.3.1, version: 18.3.1}
  packages/lib:
    dependencies:
      ms: {specifier: 2.1.2, version: 2.1.2}
      react-dom: {specifier: 18.2.0, version: 18.2.0(react@18.3.1)}
    devDependencies:
      left-pad: {specifier: 1.3.0, version: 1.3.0}
      react: {specifier: 18.3.1, version: 18.3.1}
"#;

    const INJECTED_TABLES: &str = r#"
  lib@file:packages/lib:
    resolution: {directory: packages/lib, type: directory}
    hasBin: true
    peerDependencies: {react: ^18}
"#;

    const INJECTED_SNAPSHOT: &str = r#"
  lib@file:packages/lib(react@18.3.1):
    dependencies: {ms: 2.1.2, react: 18.3.1, react-dom: 18.2.0(react@18.3.1)}
"#;

    fn tree(
        graph: &Graph,
        nodes: &BTreeSet<String>,
        manifests: &BTreeMap<String, Manifest>,
    ) -> Tree {
        build(
            graph,
            &BTreeMap::new(),
            &TreeSpec {
                importer: "packages/app",
                nodes,
                kinds: &[RootKind::Prod, RootKind::Dev, RootKind::Optional],
                hoist: true,
                manifests,
            },
        )
    }

    fn placeholder(t: Tree) -> Tree {
        let fix = |s: &String| {
            s.replace("lib@file+packages+lib_react@18.3.1", "LIB")
                .replace("lib@file+packages+lib", "LIB")
        };
        let map = |m: BTreeMap<String, String>| -> BTreeMap<String, String> {
            m.iter().map(|(k, v)| (fix(k), fix(v))).collect()
        };
        Tree {
            copies: map(t.copies),
            links: map(t.links),
            workspace_copies: map(t.workspace_copies),
        }
    }

    #[test]
    fn a_folded_tree_matches_the_injected_tree_but_for_the_store_directory() {
        let mut lib = manifest("lib", &["react"]);
        lib.bin.insert("lib".to_string(), "cli.js".to_string());
        let ms = manifests(&[("packages/lib", lib)]);

        let link = graph(&AGREEING_IMPORTERS.replace("LIB_VERSION", "link:../lib"));
        let folded = fold(&link, "packages/app", &ms).unwrap();
        let link_nodes: BTreeSet<String> = link
            .nodes
            .keys()
            .cloned()
            .chain(folded.added.iter().cloned())
            .collect();
        let link_tree = tree(&folded.graph, &link_nodes, &ms);

        let injected_yaml = format!(
            "lockfileVersion: '9.0'\nimporters:\n{}{}",
            AGREEING_IMPORTERS.replace("LIB_VERSION", "'file:packages/lib(react@18.3.1)'"),
            TABLES
                .replace("packages:\n", &format!("packages:{INJECTED_TABLES}"))
                .replace("snapshots:\n", &format!("snapshots:{INJECTED_SNAPSHOT}")),
        );
        let (lf, _) = parse_lockfile(&injected_yaml, Path::new("/x/pnpm-lock.yaml")).unwrap();
        let injected = Graph::build(&lf).unwrap();
        let injected_nodes: BTreeSet<String> = injected.nodes.keys().cloned().collect();
        let injected_tree = tree(&injected, &injected_nodes, &ms);

        assert!(
            injected_tree
                .workspace_copies
                .contains_key(".pnpm/lib@file+packages+lib_react@18.3.1/node_modules/lib"),
            "sanity: the injected tree places lib: {injected_tree:?}"
        );
        assert_eq!(placeholder(link_tree), placeholder(injected_tree));
    }
}
