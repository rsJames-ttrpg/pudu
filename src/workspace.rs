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
    /// The names `peerDependenciesMeta` marks `optional: true`.
    pub optional_peers: BTreeSet<String>,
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

    let optional_peers = object
        .get("peerDependenciesMeta")
        .and_then(Value::as_object)
        .map(|meta| {
            meta.iter()
                .filter(|(_, m)| m.get("optional").and_then(Value::as_bool) == Some(true))
                .map(|(peer, _)| peer.clone())
                .collect()
        })
        .unwrap_or_default();

    Ok(Manifest {
        name,
        bin,
        peer_dependencies,
        optional_peers,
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
    /// The declared, non-optional peers of synthetic nodes that nothing in
    /// the tree provides, sorted. Each is a link the tree lacks.
    pub unlinked_peers: Vec<UnlinkedPeer>,
}

/// A peer a folded workspace package declares and gets no link for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnlinkedPeer {
    /// The workspace package's importer key.
    pub package: String,
    pub peer: String,
}

/// Turn `importer`'s link-form workspace dependencies into the nodes the
/// injected form would have recorded, so a tree can be built from the result
/// exactly as from an injected lockfile.
///
/// Each workspace package reachable from `importer` becomes one node,
/// `<manifest name>@file:<importer path>`, with no peer suffix. Its edges are
/// its own importer entry's production and optional dependencies, except
/// for the names in its manifest's `peerDependencies`. Such a peer is
/// linked to what the package would find by looking up from where it is
/// linked, as pnpm resolves a peer:
///
/// 1. each package that links it shows it that package's own link of that
///    name (a production or optional dependency, or a peer resolved by
///    these rules); a linking package with none shows what it is shown
///    itself, and `importer`, at the top, shows its root of that name, of
///    any kind;
/// 2. with nothing shown, the package's own production or optional entry
///    stands;
/// 3. with neither, there is no link, and unless the manifest marks the
///    peer optional it is listed in [`Folded::unlinked_peers`].
///
/// Only `importer`'s own roots are retargeted; the graph's other importers
/// are left as they are.
///
/// When the graph already has a node under the key fold would synthesize and
/// that node is the same workspace package (a lockfile mixing the forms,
/// where an injected snapshot depends on it), that node is used as pnpm
/// recorded it: the link targets it and nothing is added for it.
///
/// Fails when a package is shown two different things for one peer
/// ([`WorkspaceError::PeerProvidersDisagree`]), when the tree would hold
/// two versions of one peer ([`WorkspaceError::PeerDisagreement`]), when a
/// reached workspace package has no entry in `manifests`, or when a
/// synthetic node would take a key or store directory another node already
/// has.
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
        order: Vec::new(),
        linkers: BTreeMap::new(),
        peers: BTreeMap::new(),
    };
    folder.discover()?;
    let unlinked_peers = folder.resolve_peers()?;
    for &package in &folder.order {
        folder.check_peers(package)?;
    }
    let added: BTreeMap<String, Node> = folder
        .order
        .iter()
        .map(|&package| (folder.keys[package].clone(), folder.synthesize(package)))
        .collect();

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
        unlinked_peers,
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

/// Where a folded workspace package is linked from, and so where a peer of
/// its is looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Scope<'g> {
    /// The tree's importer, at the top of the tree.
    Tree,
    /// Another folded workspace package, by importer key.
    Package(&'g str),
}

/// For one peer name: each folded package, with what its linkers show it
/// and, for each such dependency, the lowest scope that provides it.
type Shown<'g> = BTreeMap<&'g str, BTreeMap<Dep<'g>, Scope<'g>>>;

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
    /// Workspace importer → its node's key: synthetic, or one pnpm recorded.
    keys: BTreeMap<&'g str, String>,
    /// Store directory name → the key that has it, for collision checks.
    target_names: BTreeMap<String, String>,
    /// The workspace importers that get a synthetic node, nearest the
    /// tree's importer first (breadth first, in root order).
    order: Vec<&'g str>,
    /// Each of `order` → where it is linked from.
    linkers: BTreeMap<&'g str, BTreeSet<Scope<'g>>>,
    /// Each of `order` → its declared peers that a linker provides, with
    /// what is provided and by whom.
    peers: BTreeMap<&'g str, BTreeMap<&'g str, (Dep<'g>, Scope<'g>)>>,
}

impl<'g> Folder<'g> {
    /// Find every workspace package the tree reaches, and who links each:
    /// the importer's `link:` roots of any kind, then the production and
    /// optional ones of each package found. Each package is visited once,
    /// so a cycle of workspace packages terminates.
    fn discover(&mut self) -> Result<(), WorkspaceError> {
        let graph = self.graph;
        for root in roots_of(graph, self.importer) {
            if let Some(linked) = &root.link {
                self.reach_package(linked, Scope::Tree)?;
            }
        }
        let mut next = 0;
        while let Some(&package) = self.order.get(next) {
            next += 1;
            for root in roots_of(graph, package).filter(|r| installs(r).is_some()) {
                if let Some(Dep::Importer(linked)) = Dep::of(root) {
                    self.reach_package(linked, Scope::Package(package))?;
                }
            }
        }
        Ok(())
    }

    /// Record that `from` links workspace importer `package`, giving it a
    /// key the first time it is reached.
    fn reach_package(&mut self, package: &'g str, from: Scope<'g>) -> Result<(), WorkspaceError> {
        if !self.keys.contains_key(package) {
            self.assign_key(package)?;
        }
        // A node pnpm recorded has no entry: it is used as written.
        if let Some(linkers) = self.linkers.get_mut(package) {
            linkers.insert(from);
        }
        Ok(())
    }

    fn assign_key(&mut self, package: &'g str) -> Result<(), WorkspaceError> {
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
            self.keys.insert(package, key);
            return Ok(());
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
        self.keys.insert(package, key);
        self.order.push(package);
        self.linkers.insert(package, BTreeSet::new());
        Ok(())
    }

    /// The key of the node `dep` is placed as. Every importer a `Dep` of
    /// this tree names was given its key by `discover`.
    fn key(&self, dep: Dep<'g>) -> String {
        match dep {
            Dep::Node(key) => key.to_string(),
            Dep::Importer(importer) => self.keys[importer].clone(),
        }
    }

    fn scope_name(&self, scope: Scope<'g>) -> &'g str {
        match scope {
            Scope::Tree => self.importer,
            Scope::Package(package) => package,
        }
    }

    fn declares(&self, package: &str, peer: &str) -> bool {
        self.manifests[package].peer_dependencies.contains(peer)
    }

    /// `package`'s own production or optional entry named `name`.
    fn own(&self, package: &'g str, name: &str) -> Option<Dep<'g>> {
        roots_of(self.graph, package)
            .filter(|r| r.link_name == name && installs(r).is_some())
            .find_map(Dep::of)
    }

    /// Settle every declared peer of every package in `order` (see
    /// [`fold`]), filling `peers`. Returns the peers left without a link.
    fn resolve_peers(&mut self) -> Result<Vec<UnlinkedPeer>, WorkspaceError> {
        let manifests = self.manifests;
        let names: BTreeSet<&'g str> = self
            .order
            .iter()
            .flat_map(|&package| &manifests[package].peer_dependencies)
            .map(String::as_str)
            .collect();
        let mut unlinked = Vec::new();
        for name in names {
            let (shown, own_stands) = self.provided(name);
            for &package in &self.order {
                if !self.declares(package, name) || own_stands.contains(package) {
                    continue;
                }
                let mut answers = shown[package].iter();
                match (answers.next(), answers.next()) {
                    (None, _) => {
                        if !manifests[package].optional_peers.contains(name) {
                            unlinked.push(UnlinkedPeer {
                                package: package.to_string(),
                                peer: name.to_string(),
                            });
                        }
                    }
                    (Some((&dep, &from)), None) => {
                        self.peers
                            .entry(package)
                            .or_default()
                            .insert(name, (dep, from));
                    }
                    (Some(_), Some(_)) => {
                        let mut providers: Vec<(String, String)> = shown[package]
                            .iter()
                            .map(|(dep, from)| {
                                (self.scope_name(*from).to_string(), dep.shown(name))
                            })
                            .collect();
                        providers.sort();
                        return Err(WorkspaceError::PeerProvidersDisagree {
                            importer: self.importer.to_string(),
                            package: package.to_string(),
                            peer: name.to_string(),
                            providers,
                        });
                    }
                }
            }
        }
        unlinked.sort();
        Ok(unlinked)
    }

    /// What each package's linkers show it under `name`, and the packages
    /// that declare `name` a peer but whose own entry stands because they
    /// are shown nothing.
    ///
    /// The second depends on the first and feeds back into it: a package
    /// whose own entry stands shows that entry to what it links. So they
    /// are settled one package at a time, nearest the importer first,
    /// which is also what makes a cycle of such packages come out the same
    /// way every time.
    fn provided(&self, name: &str) -> (Shown<'g>, BTreeSet<&'g str>) {
        let mut own_stands = BTreeSet::new();
        loop {
            let shown = self.provided_given(name, &own_stands);
            let next = self.order.iter().copied().find(|&package| {
                !own_stands.contains(package)
                    && self.declares(package, name)
                    && shown[package].is_empty()
                    && self.own(package, name).is_some()
            });
            match next {
                Some(package) => own_stands.insert(package),
                None => return (shown, own_stands),
            };
        }
    }

    /// [`Folder::provided`]'s first half, given the second: the least fixed
    /// point of "a package is shown what each of its linkers has under
    /// `name`, or, from a linker with nothing of its own, what that linker
    /// is shown".
    fn provided_given(&self, name: &str, own_stands: &BTreeSet<&'g str>) -> Shown<'g> {
        let top = roots_of(self.graph, self.importer)
            .filter(|r| r.link_name == name)
            .find_map(Dep::of);
        // What `linker` has of its own to show: its entry. If it declares
        // `name` a peer, that entry counts only where it stands; otherwise
        // the linker passes on what it is shown, which is its resolved peer.
        let has = |linker: &'g str| {
            let peer = self.declares(linker, name) && !own_stands.contains(linker);
            self.own(linker, name).filter(|_| !peer)
        };
        let mut shown: Shown<'g> = self
            .order
            .iter()
            .map(|&package| (package, BTreeMap::new()))
            .collect();
        loop {
            let mut changed = false;
            for &package in &self.order {
                let mut found: Vec<(Dep<'g>, Scope<'g>)> = Vec::new();
                for &linker in &self.linkers[package] {
                    match linker {
                        Scope::Tree => found.extend(top.map(|dep| (dep, linker))),
                        Scope::Package(from) => match has(from) {
                            Some(dep) => found.push((dep, linker)),
                            None => found.extend(shown[from].iter().map(|(d, s)| (*d, *s))),
                        },
                    }
                }
                let answers = shown.entry(package).or_default();
                for (dep, from) in found {
                    match answers.get_mut(&dep) {
                        Some(provider) if *provider <= from => {}
                        Some(provider) => {
                            *provider = from;
                            changed = true;
                        }
                        None => {
                            answers.insert(dep, from);
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                return shown;
            }
        }
    }

    /// The node for workspace importer `package`, one of `order`.
    fn synthesize(&self, package: &'g str) -> Node {
        let manifest = &self.manifests[package];

        let mut edges: BTreeMap<String, Edge> = BTreeMap::new();
        for root in roots_of(self.graph, package) {
            let (Some(kind), Some(dep)) = (installs(root), Dep::of(root)) else {
                continue;
            };
            edges.insert(
                root.link_name.clone(),
                Edge {
                    link_name: root.link_name.clone(),
                    target: self.key(dep),
                    kind,
                },
            );
        }
        for (&peer, &(dep, _)) in self.peers.get(package).into_iter().flatten() {
            edges.insert(
                peer.to_string(),
                Edge {
                    link_name: peer.to_string(),
                    target: self.key(dep),
                    kind: EdgeKind::Prod,
                },
            );
        }

        Node {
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
        }
    }

    /// The peer check (spec §5.2): for each peer a linker provides,
    /// `package`'s own entry for that name (dev included) must be the same
    /// one, or else out of reach of what `package` installs.
    ///
    /// The walk starts from `package`'s production and optional roots less
    /// the peers being replaced: those links will point at the provided
    /// copies, so `package`'s own entries for them are not placed on their
    /// account.
    fn check_peers(&self, package: &'g str) -> Result<(), WorkspaceError> {
        let graph = self.graph;
        let mut reachable: Option<BTreeSet<Dep<'g>>> = None;
        for (&peer, &(theirs, from)) in self.peers.get(package).into_iter().flatten() {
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
                    consumer: self.scope_name(from).to_string(),
                    package: package.to_string(),
                    peer: peer.to_string(),
                    consumer_version: theirs.shown(peer),
                    package_version: own.shown(peer),
                });
            }
        }
        Ok(())
    }

    /// What workspace importer `package`'s own entry still links once
    /// folded: its production and optional roots, less the peers a linker
    /// provides (those links point at the provided copies, so `package`'s
    /// own entries for them are not placed on their account).
    fn installed(&self, package: &'g str) -> impl Iterator<Item = Dep<'g>> + use<'_, 'g> {
        let provided = self.peers.get(package);
        roots_of(self.graph, package)
            .filter(|r| installs(r).is_some())
            .filter(move |r| !provided.is_some_and(|p| p.contains_key(r.link_name.as_str())))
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
        assert!(m.optional_peers.is_empty());
    }

    #[test]
    fn a_manifest_gives_the_peers_marked_optional() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            "packages/lib",
            r#"{"name":"lib","peerDependencies":{"a":"*","b":"*","c":"*"},
                "peerDependenciesMeta":{"a":{"optional":true},"b":{"optional":false},"c":{}}}"#,
        );
        let m = read_manifest(d.path(), "packages/lib").unwrap();
        assert_eq!(m.optional_peers, BTreeSet::from(["a".to_string()]));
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
            optional_peers: BTreeSet::new(),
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
        assert_eq!(f.unlinked_peers, vec![unlinked("packages/lib", "left-pad")]);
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

    // --- peers of a workspace package reached through another -------------
    //
    // Each rule below is what pnpm 10.21.0 recorded for the same workspace
    // with `injectWorkspacePackages: true` and `dedupeInjectedDeps: false`.

    /// app → lib; lib depends on `ms` and links util; util declares `ms` a
    /// peer and develops against it. `APP_DEPS` and `LIB_DEPS` are extra
    /// dependency lines.
    const NESTED: &str = r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
APP_DEPS  packages/lib:
    dependencies:
LIB_DEPS      util: {specifier: 'workspace:*', version: link:../util}
  packages/util:
    devDependencies:
      ms: {specifier: 2.1.2, version: 2.1.2}
"#;

    const MS: &str = "      ms: {specifier: 2.1.2, version: 2.1.2}\n";

    fn nested(app_deps: &str, lib_deps: &str) -> Graph {
        graph(
            &NESTED
                .replace("APP_DEPS", app_deps)
                .replace("LIB_DEPS", lib_deps),
        )
    }

    fn lib_and_util(util_peers: &[&str]) -> BTreeMap<String, Manifest> {
        manifests(&[
            ("packages/lib", manifest("lib", &[])),
            ("packages/util", manifest("util", util_peers)),
        ])
    }

    fn unlinked(package: &str, peer: &str) -> UnlinkedPeer {
        UnlinkedPeer {
            package: package.to_string(),
            peer: peer.to_string(),
        }
    }

    #[test]
    fn a_nested_packages_peer_comes_from_the_package_that_links_it() {
        let g = nested("", MS);
        let f = fold(&g, "packages/app", &lib_and_util(&["ms"])).unwrap();
        assert_eq!(f.graph.nodes[UTIL].edges, vec![edge("ms", "ms@2.1.2")]);
        assert_eq!(
            f.graph.nodes[LIB].edges,
            vec![edge("ms", "ms@2.1.2"), edge("util", UTIL)]
        );
        assert_eq!(f.unlinked_peers, vec![]);
    }

    #[test]
    fn a_nested_packages_peer_can_be_a_workspace_package_its_linker_depends_on() {
        let g = graph(
            r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib:
    dependencies:
      peerpkg: {specifier: 'workspace:*', version: link:../peerpkg}
      util: {specifier: 'workspace:*', version: link:../util}
  packages/peerpkg: {}
  packages/util:
    devDependencies:
      peerpkg: {specifier: 'workspace:*', version: link:../peerpkg}
"#,
        );
        let ms = manifests(&[
            ("packages/lib", manifest("lib", &[])),
            ("packages/peerpkg", manifest("peerpkg", &[])),
            ("packages/util", manifest("util", &["peerpkg"])),
        ]);
        let f = fold(&g, "packages/app", &ms).unwrap();
        assert_eq!(
            f.graph.nodes[UTIL].edges,
            vec![edge("peerpkg", "peerpkg@file:packages/peerpkg")]
        );
        assert_eq!(f.unlinked_peers, vec![]);
    }

    #[test]
    fn the_nearest_provider_wins_over_the_trees_importer() {
        // app has react 18.3.1 and lib its own 18.2.0: util, linked by lib,
        // sees lib's, as it would in lib's `node_modules`.
        let g = nested(
            "      react: {specifier: 18.3.1, version: 18.3.1}\n",
            "      react: {specifier: 18.2.0, version: 18.2.0}\n",
        );
        let f = fold(&g, "packages/app", &lib_and_util(&["react"])).unwrap();
        assert_eq!(
            f.graph.nodes[UTIL].edges,
            vec![edge("react", "react@18.2.0")]
        );
    }

    #[test]
    fn a_peer_is_found_past_a_package_that_neither_has_nor_declares_it() {
        // lib links util and has no `ms`; app does.
        let g = nested(MS, "");
        let f = fold(&g, "packages/app", &lib_and_util(&["ms"])).unwrap();
        assert_eq!(f.graph.nodes[UTIL].edges, vec![edge("ms", "ms@2.1.2")]);
        assert_eq!(f.graph.nodes[LIB].edges, vec![edge("util", UTIL)]);
    }

    #[test]
    fn a_peer_nothing_provides_gets_no_link_and_is_reported() {
        let g = nested("", "");
        let f = fold(&g, "packages/app", &lib_and_util(&["ms"])).unwrap();
        assert_eq!(f.graph.nodes[UTIL].edges, vec![]);
        assert_eq!(f.unlinked_peers, vec![unlinked("packages/util", "ms")]);
    }

    #[test]
    fn an_optional_peer_nothing_provides_is_not_reported() {
        let g = nested("", "");
        let mut ms = lib_and_util(&["ms"]);
        let util = ms.get_mut("packages/util").unwrap();
        util.optional_peers.insert("ms".to_string());
        let f = fold(&g, "packages/app", &ms).unwrap();
        assert_eq!(f.graph.nodes[UTIL].edges, vec![]);
        assert_eq!(f.unlinked_peers, vec![]);
    }

    /// app links `a` and `b`, which both link util; util declares `react`
    /// a peer. `A_DEPS` and `B_DEPS` are their own dependency lines.
    const TWO_LINKERS: &str = r#"
  packages/a:
    dependencies:
A_DEPS      util: {specifier: 'workspace:*', version: link:../util}
  packages/app:
    dependencies:
      a: {specifier: 'workspace:*', version: link:../a}
      b: {specifier: 'workspace:*', version: link:../b}
  packages/b:
    dependencies:
B_DEPS      util: {specifier: 'workspace:*', version: link:../util}
  packages/util: {}
"#;

    const REACT_2: &str = "      react: {specifier: 18.2.0, version: 18.2.0}\n";
    const REACT_3: &str = "      react: {specifier: 18.3.1, version: 18.3.1}\n";

    fn two_linkers(a_deps: &str, b_deps: &str) -> Result<Folded, WorkspaceError> {
        let g = graph(
            &TWO_LINKERS
                .replace("A_DEPS", a_deps)
                .replace("B_DEPS", b_deps),
        );
        let ms = manifests(&[
            ("packages/a", manifest("a", &[])),
            ("packages/b", manifest("b", &[])),
            ("packages/util", manifest("util", &["react"])),
        ]);
        fold(&g, "packages/app", &ms)
    }

    #[test]
    fn linking_packages_that_provide_different_versions_of_a_peer_are_an_error() {
        let err = two_linkers(REACT_2, REACT_3).unwrap_err();
        let WorkspaceError::PeerProvidersDisagree {
            importer,
            package,
            peer,
            providers,
        } = &err
        else {
            panic!("{err:?}");
        };
        assert_eq!(importer, "packages/app");
        assert_eq!(package, "packages/util");
        assert_eq!(peer, "react");
        assert_eq!(
            providers,
            &vec![
                ("packages/a".to_string(), "18.2.0".to_string()),
                ("packages/b".to_string(), "18.3.1".to_string()),
            ]
        );
        let message = err.to_string();
        assert!(
            message.contains("`packages/a` provides 18.2.0, `packages/b` provides 18.3.1"),
            "{message}"
        );
        let help = miette::Diagnostic::help(&err).unwrap().to_string();
        assert!(help.contains("injectWorkspacePackages: true"), "{help}");
    }

    #[test]
    fn linking_packages_that_agree_or_have_nothing_to_say_are_fine() {
        let util = "util@file:packages/util";
        let f = two_linkers(REACT_2, REACT_2).unwrap();
        assert_eq!(
            f.graph.nodes[util].edges,
            vec![edge("react", "react@18.2.0")]
        );
        let f = two_linkers(REACT_2, "").unwrap();
        assert_eq!(
            f.graph.nodes[util].edges,
            vec![edge("react", "react@18.2.0")]
        );
        assert_eq!(f.unlinked_peers, vec![]);
    }

    #[test]
    fn the_trees_importer_and_a_linking_package_can_disagree_too() {
        // app links util itself and provides react 18.3.1; lib links util
        // and provides 18.2.0.
        let g = nested(
            "      react: {specifier: 18.3.1, version: 18.3.1}\n      \
             util: {specifier: 'workspace:*', version: link:../util}\n",
            REACT_2,
        );
        let err = fold(&g, "packages/app", &lib_and_util(&["react"])).unwrap_err();
        let WorkspaceError::PeerProvidersDisagree { providers, .. } = &err else {
            panic!("{err:?}");
        };
        assert_eq!(
            providers,
            &vec![
                ("packages/app".to_string(), "18.3.1".to_string()),
                ("packages/lib".to_string(), "18.2.0".to_string()),
            ]
        );
    }

    /// app → lib → util. lib provides react 18.3.1; util declares it a
    /// peer, develops against 18.2.0, and (`UTIL_DEPS`) may depend on it
    /// through `react-dom`.
    const NESTED_DISAGREEING: &str = r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib:
    dependencies:
      react: {specifier: 18.3.1, version: 18.3.1}
      util: {specifier: 'workspace:*', version: link:../util}
  packages/util:
UTIL_DEPS    devDependencies:
      react: {specifier: 18.2.0, version: 18.2.0}
"#;

    #[test]
    fn a_nested_package_that_keeps_its_own_version_of_a_peer_is_an_error() {
        let g = graph(&NESTED_DISAGREEING.replace(
            "UTIL_DEPS",
            "    dependencies:\n      \
             react-dom: {specifier: 18.2.0, version: 18.2.0(react@18.2.0)}\n",
        ));
        let err = fold(&g, "packages/app", &lib_and_util(&["react"])).unwrap_err();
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
        // The provider is the package whose copy util is linked to.
        assert_eq!(consumer, "packages/lib");
        assert_eq!(package, "packages/util");
        assert_eq!(peer, "react");
        assert_eq!(consumer_version, "18.3.1");
        assert_eq!(package_version, "18.2.0");
    }

    #[test]
    fn a_nested_package_that_only_develops_against_another_version_is_fine() {
        let g = graph(&NESTED_DISAGREEING.replace("UTIL_DEPS", ""));
        let f = fold(&g, "packages/app", &lib_and_util(&["react"])).unwrap();
        assert_eq!(
            f.graph.nodes[UTIL].edges,
            vec![edge("react", "react@18.3.1")]
        );
    }

    /// lib and util link each other and both declare `react` a peer.
    /// `LIB_DEPS` and `UTIL_DEPS` are their own dependency lines.
    const PEER_CYCLE: &str = r#"
  packages/app:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
  packages/lib:
    dependencies:
LIB_DEPS      util: {specifier: 'workspace:*', version: link:../util}
  packages/util:
    dependencies:
      lib: {specifier: 'workspace:*', version: link:../lib}
UTIL_DEPS"#;

    #[test]
    fn a_cycle_of_packages_that_all_lack_a_peer_terminates_with_both_reported() {
        let g = graph(&PEER_CYCLE.replace("LIB_DEPS", "").replace("UTIL_DEPS", ""));
        let ms = manifests(&[
            ("packages/lib", manifest("lib", &["react"])),
            ("packages/util", manifest("util", &["react"])),
        ]);
        let f = fold(&g, "packages/app", &ms).unwrap();
        assert_eq!(f.graph.nodes[LIB].edges, vec![edge("util", UTIL)]);
        assert_eq!(f.graph.nodes[UTIL].edges, vec![edge("lib", LIB)]);
        assert_eq!(
            f.unlinked_peers,
            vec![
                unlinked("packages/lib", "react"),
                unlinked("packages/util", "react")
            ]
        );
    }

    #[test]
    fn in_a_cycle_the_package_nearest_the_importer_provides_its_own_entry() {
        // Both list `react` as a dependency and a peer, at different
        // versions, and nothing outside the cycle provides it. lib is
        // reached first, so its own entry stands and util is linked to it.
        let g = graph(
            &PEER_CYCLE
                .replace("LIB_DEPS", REACT_2)
                .replace("UTIL_DEPS", REACT_3),
        );
        let ms = manifests(&[
            ("packages/lib", manifest("lib", &["react"])),
            ("packages/util", manifest("util", &["react"])),
        ]);
        let f = fold(&g, "packages/app", &ms).unwrap();
        assert_eq!(
            f.graph.nodes[LIB].edges,
            vec![edge("react", "react@18.2.0"), edge("util", UTIL)]
        );
        assert_eq!(
            f.graph.nodes[UTIL].edges,
            vec![edge("lib", LIB), edge("react", "react@18.2.0")]
        );
        assert_eq!(f.unlinked_peers, vec![]);
        assert_eq!(fold(&g, "packages/app", &ms).unwrap(), f);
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
                replaced: &BTreeMap::new(),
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
            replaced_copies: BTreeMap::new(),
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
