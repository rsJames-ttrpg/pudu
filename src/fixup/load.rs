//! Reading `<third_party_dir>/fixups/` and checking it against the lockfile
//! and `pudu.toml`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::schema::{Fields, FixupFile, Layer, community_problems};
use crate::config::{Config, Platform, is_buck_label, is_visibility_pattern};
use crate::error::{FixupError, FixupWarning};
use crate::lock::Graph;
use crate::lock::snapshot_key::SnapshotKey;
use crate::packages::Entry;

/// One package's fixup file, and where it was read from.
#[derive(Debug, Clone)]
struct Loaded {
    dir: PathBuf,
    /// `dir/fixups.toml`.
    path: PathBuf,
    file: FixupFile,
}

/// A package a fixup's `replace_with` supplies from a Buck target: the label,
/// and the fixup's `bin` map (the target's `package.json` is never read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacement {
    pub label: String,
    pub bin: BTreeMap<String, String>,
}

/// What the packages placed in one tree on one platform ask of the processes
/// that run Node with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TreeRuntime {
    /// The merged `runtime_env`.
    pub env: BTreeMap<String, String>,
    /// The union of `extra_deps`, sorted.
    pub extra_deps: BTreeSet<String>,
    /// Two packages giving one variable different values.
    pub conflicts: Vec<EnvConflict>,
}

/// A variable two packages in one tree give different values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvConflict {
    pub name: String,
    pub first_package: String,
    pub first_value: String,
    pub second_package: String,
    pub second_value: String,
}

/// Every fixup file under `<third_party_dir>/fixups/` and
/// `<third_party_dir>/community-fixups/`, keyed by package name.
#[derive(Debug, Clone, Default)]
pub struct FixupSet {
    files: BTreeMap<String, Package>,
    /// Snapshot keys of workspace packages, which no fixup applies to.
    workspace_keys: BTreeSet<String>,
}

/// One package's fixup in each layer.
#[derive(Debug, Clone, Default)]
struct Package {
    community: Option<Loaded>,
    local: Option<Loaded>,
}

impl Package {
    /// A local `replace_community = true` over an existing community fixup.
    fn community_replaced(&self) -> bool {
        self.community.is_some()
            && self
                .local
                .as_ref()
                .is_some_and(|l| l.file.replace_community)
    }

    /// The layers in force, community first.
    fn active(&self) -> impl Iterator<Item = (Layer, &Loaded)> {
        let community = if self.community_replaced() {
            None
        } else {
            self.community.as_ref()
        };
        community
            .map(|l| (Layer::Community, l))
            .into_iter()
            .chain(self.local.as_ref().map(|l| (Layer::Local, l)))
    }

    fn effective(&self, version: &str, platform: Option<&Platform>) -> Fields {
        let mut out = Fields::default();
        for (layer, loaded) in self.active() {
            let fields = loaded.file.effective(version, platform);
            out.merge(&fields);
            if fields.overlay.is_some() {
                out.overlay_layer = Some(layer);
            }
        }
        out
    }
}

/// Where the community layer is read from, and where it is said to be in
/// diagnostics. They differ while `pudu vendor` reads a staged copy that is
/// about to be renamed to `shown`.
#[derive(Debug, Clone, Copy)]
pub struct CommunityDir<'a> {
    pub read: &'a Path,
    pub shown: &'a Path,
}

impl<'a> CommunityDir<'a> {
    /// A directory read and named at the same place.
    pub fn at(dir: &'a Path) -> Self {
        CommunityDir {
            read: dir,
            shown: dir,
        }
    }
}

impl FixupSet {
    /// Read and validate every fixup file: the local ones under
    /// `third_party_dir/fixups`, and, when `community_dir` is given, the
    /// snapshot there (`<package>/fixups.toml`; `snapshot.toml` and anything
    /// else at its top level is not a package and is ignored). Every problem
    /// found is returned, not just the first.
    pub fn load(
        third_party_dir: &Path,
        community_dir: Option<CommunityDir<'_>>,
        config: &Config,
        graph: &Graph,
    ) -> Result<(FixupSet, Vec<FixupWarning>), Vec<FixupError>> {
        let root = third_party_dir.join("fixups");
        let mut set = FixupSet::default();
        let mut errors = Vec::new();
        let mut warnings = Vec::new();

        set.workspace_keys = graph
            .nodes
            .iter()
            .filter(|(_, n)| n.workspace.is_some())
            .map(|(k, _)| k.clone())
            .collect();

        if let Some(community_dir) = community_dir {
            for (name, loaded) in read_layer(
                community_dir.read,
                community_dir.shown,
                Layer::Community,
                config,
                graph,
                &mut errors,
                &mut warnings,
            ) {
                set.files.entry(name).or_default().community = Some(loaded);
            }
        }
        for (name, loaded) in read_layer(
            &root,
            &root,
            Layer::Local,
            config,
            graph,
            &mut errors,
            &mut warnings,
        ) {
            set.files.entry(name).or_default().local = Some(loaded);
        }

        for (name, package) in &set.files {
            check_layers(name, package, config, graph, &mut errors, &mut warnings);
        }

        if errors.is_empty() {
            Ok((set, warnings))
        } else {
            Err(errors)
        }
    }

    /// `name`'s community file, its local file, and whether the local one
    /// drops the community one with `replace_community`.
    pub fn layers(&self, name: &str) -> (Option<&Path>, Option<&Path>, bool) {
        match self.files.get(name) {
            Some(p) => (
                p.community.as_ref().map(|l| l.path.as_path()),
                p.local.as_ref().map(|l| l.path.as_path()),
                p.community_replaced(),
            ),
            None => (None, None, false),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The `replace_with` label in force for this snapshot key's version;
    /// `None` for a workspace package or one without the key.
    pub fn replaced(&self, snapshot_key: &str) -> Option<&str> {
        if self.workspace_keys.contains(snapshot_key) {
            return None;
        }
        let key = SnapshotKey::parse(snapshot_key).ok()?;
        self.files
            .get(&key.name)?
            .active()
            .filter_map(|(_, l)| l.file.replace_with(&key.version))
            .last()
    }

    /// Each replaced package, keyed `<name>@<version>` as the package table
    /// is (peer instances share one).
    pub fn replacements(&self, graph: &Graph) -> BTreeMap<String, Replacement> {
        let mut out = BTreeMap::new();
        if self.is_empty() {
            return out;
        }
        for (key, node) in &graph.nodes {
            if let Some(label) = self.replaced(key) {
                out.insert(
                    format!("{}@{}", node.name, node.version),
                    Replacement {
                        label: label.to_string(),
                        bin: self.effective(key, None).bin.unwrap_or_default(),
                    },
                );
            }
        }
        out
    }

    /// The merged fixup for one snapshot key on one platform. A package with
    /// no file gets the default, empty `Fields`.
    pub fn effective(&self, snapshot_key: &str, platform: Option<(&str, &Platform)>) -> Fields {
        if self.files.is_empty() {
            return Fields::default();
        }
        if self.workspace_keys.contains(snapshot_key) {
            return Fields::default();
        }
        let Ok(key) = SnapshotKey::parse(snapshot_key) else {
            return Fields::default();
        };
        match self.files.get(&key.name) {
            Some(p) => p.effective(&key.version, platform.map(|(_, p)| p)),
            None => Fields::default(),
        }
    }

    /// The `runtime_env` and `extra_deps` of `packages` (each `<name>@<version>`,
    /// in order), as they apply on one platform.
    pub fn tree_runtime(
        &self,
        packages: &BTreeSet<String>,
        platform_name: &str,
        platform: &Platform,
    ) -> TreeRuntime {
        let mut out = TreeRuntime::default();
        if self.is_empty() {
            return out;
        }
        // The package that first gave each variable its value.
        let mut owner: BTreeMap<String, String> = BTreeMap::new();
        for package in packages {
            let fields = self.effective(package, Some((platform_name, platform)));
            out.extra_deps.extend(fields.extra_deps);
            for (name, value) in fields.runtime_env.unwrap_or_default() {
                match out.env.get(&name) {
                    Some(have) if *have != value => out.conflicts.push(EnvConflict {
                        first_package: owner[&name].clone(),
                        first_value: have.clone(),
                        second_package: package.clone(),
                        second_value: value,
                        name,
                    }),
                    Some(_) => {}
                    None => {
                        owner.insert(name.clone(), package.clone());
                        out.env.insert(name, value);
                    }
                }
            }
        }
        out
    }

    /// Whether a fixup removes this package from `platform_name`.
    pub fn excludes(&self, snapshot_key: &str, platform_name: &str, platform: &Platform) -> bool {
        self.effective(snapshot_key, Some((platform_name, platform)))
            .exclude_platforms
            .iter()
            .any(|p| p == platform_name)
    }

    /// The directory holding `name`'s `fixups.toml`: the local one, else the
    /// community one.
    pub fn fixup_dir(&self, name: &str) -> Option<&Path> {
        let p = self.files.get(name)?;
        p.local
            .as_ref()
            .or(p.community.as_ref())
            .map(|l| l.dir.as_path())
    }

    /// `(dependent snapshot key, link name)` for each sibling link a fixup's
    /// `omit_deps` removes on `platform`. The edge is removed from the tree
    /// build, so a dependency that is reachable no other way leaves that tree.
    pub fn omitted_links(
        &self,
        graph: &Graph,
        platform_name: &str,
        platform: &Platform,
    ) -> BTreeSet<(String, String)> {
        let mut out = BTreeSet::new();
        if self.is_empty() {
            return out;
        }
        for (key, node) in &graph.nodes {
            // Fixups never apply to workspace packages, folded ones included.
            if node.workspace.is_some() {
                continue;
            }
            let omit = self
                .effective(key, Some((platform_name, platform)))
                .omit_deps;
            out.extend(
                node.edges
                    .iter()
                    .filter(|e| omit.contains(&e.link_name))
                    .map(|e| (key.clone(), e.link_name.clone())),
            );
        }
        out
    }

    /// The package table with each fixup's `bin` map in place of the
    /// lockfile-derived one; `None` when no entry changes. Bins cannot vary
    /// by platform, so the platform-less merge is the answer.
    pub fn with_bin_overrides(
        &self,
        entries: &BTreeMap<String, Entry>,
    ) -> Option<BTreeMap<String, Entry>> {
        if self.is_empty() {
            return None;
        }
        let mut out: Option<BTreeMap<String, Entry>> = None;
        for (key, entry) in entries {
            let Some(bin) = self.effective(key, None).bin else {
                continue;
            };
            if bin != entry.bin
                && let Some(e) = out.get_or_insert_with(|| entries.clone()).get_mut(key)
            {
                e.bin = bin;
            }
        }
        out
    }
}

/// `(package name, directory)` for each `fixups/<name>/` and
/// `fixups/@scope/<name>/`, in name order. A problem reading a directory is an
/// error; a stray `fixups.toml` or a package directory without one is a
/// warning; other files and dot-names are skipped.
pub(crate) fn package_dirs(
    root: &Path,
    errors: &mut Vec<FixupError>,
    warnings: &mut Vec<FixupWarning>,
) -> Vec<(String, PathBuf)> {
    /// Sorted `(name, path, is_dir)` of a directory's entries, no dot-names.
    fn entries(dir: &Path, errors: &mut Vec<FixupError>) -> Vec<(String, PathBuf, bool)> {
        let read = match std::fs::read_dir(dir) {
            Ok(r) => r,
            Err(source) => {
                errors.push(FixupError::UnreadableDir {
                    path: dir.to_path_buf(),
                    source,
                });
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        for entry in read {
            let entry = match entry {
                Ok(e) => e,
                Err(source) => {
                    errors.push(FixupError::UnreadableDir {
                        path: dir.to_path_buf(),
                        source,
                    });
                    continue;
                }
            };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let is_dir = path.is_dir();
            out.push((name, path, is_dir));
        }
        out.sort();
        out
    }

    match std::fs::metadata(root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(source) => {
            errors.push(FixupError::UnreadableDir {
                path: root.to_path_buf(),
                source,
            });
            return Vec::new();
        }
        Ok(m) if !m.is_dir() => {
            errors.push(FixupError::NotADirectory {
                path: root.to_path_buf(),
            });
            return Vec::new();
        }
        Ok(_) => {}
    }

    let mut out = Vec::new();
    for (name, path, is_dir) in entries(root, errors) {
        if !is_dir {
            if name == "fixups.toml" {
                warnings.push(FixupWarning::MisplacedFixupFile { path });
            }
        } else if name.starts_with('@') {
            for (n, p, d) in entries(&path, errors) {
                if d {
                    out.push((format!("{name}/{n}"), p));
                } else if n == "fixups.toml" {
                    warnings.push(FixupWarning::MisplacedFixupFile { path: p });
                }
            }
        } else {
            out.push((name, path));
        }
    }
    out.sort();
    out
}

pub(crate) fn all_fields(file: &FixupFile) -> impl Iterator<Item = &Fields> {
    std::iter::once(&file.top).chain(file.sections.iter().map(|(_, f)| f))
}

/// The checks that need `pudu.toml` or the disk.
fn validate(
    path: &Path,
    dir: &Path,
    file: &FixupFile,
    config: &Config,
    errors: &mut Vec<FixupError>,
) {
    let mut bad_platforms: Vec<&str> = Vec::new();
    let mut bad_visibility: Vec<&str> = Vec::new();
    let mut bad_labels: Vec<(&str, &str)> = Vec::new();
    for f in all_fields(file) {
        for p in &f.exclude_platforms {
            if !config.platforms.contains_key(p) && !bad_platforms.contains(&p.as_str()) {
                bad_platforms.push(p);
                errors.push(FixupError::UnknownPlatform {
                    path: path.to_path_buf(),
                    platform: p.clone(),
                    configured: config
                        .platforms
                        .keys()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", "),
                });
            }
        }
        for v in &f.visibility {
            if !is_visibility_pattern(v) && !bad_visibility.contains(&v.as_str()) {
                bad_visibility.push(v);
                errors.push(FixupError::BadVisibility {
                    path: path.to_path_buf(),
                    entry: v.clone(),
                });
            }
        }
        for (key, entries) in [
            ("replace_with", f.replace_with.as_slice()),
            ("extra_deps", f.extra_deps.as_slice()),
        ] {
            for e in entries {
                if !is_buck_label(e) && !bad_labels.contains(&(key, e.as_str())) {
                    bad_labels.push((key, e.as_str()));
                    errors.push(FixupError::BadLabel {
                        path: path.to_path_buf(),
                        key: key.to_string(),
                        entry: e.clone(),
                    });
                }
            }
        }
        if let Some(overlay) = &f.overlay
            && let Err(reason) = check_overlay(dir, overlay)
        {
            errors.push(FixupError::BadOverlay {
                path: path.to_path_buf(),
                overlay: overlay.clone(),
                reason,
            });
        }
    }
}

/// Read one layer's package directories: parse, then check what needs
/// `pudu.toml` or the disk. A community file also may not hold what a snapshot
/// cannot (`community_problems`). The community directory's stray entries are
/// not reported here; `staleness` does that.
fn read_layer(
    root: &Path,
    shown_root: &Path,
    layer: Layer,
    config: &Config,
    graph: &Graph,
    errors: &mut Vec<FixupError>,
    warnings: &mut Vec<FixupWarning>,
) -> Vec<(String, Loaded)> {
    let mut dir_warnings = Vec::new();
    let dirs = package_dirs(root, errors, &mut dir_warnings);
    if layer == Layer::Local {
        warnings.extend(dir_warnings);
    }
    let mut out = Vec::new();
    for (name, read_dir) in dirs {
        // Diagnostics and the kept paths name `shown_root`; only the reads
        // below go to `root`.
        let dir = match read_dir.strip_prefix(root) {
            Ok(rel) => shown_root.join(rel),
            Err(_) => read_dir.clone(),
        };
        let path = dir.join("fixups.toml");
        let text = match std::fs::read_to_string(read_dir.join("fixups.toml")) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if layer == Layer::Local {
                    warnings.push(FixupWarning::MissingFixupFile { dir });
                }
                continue;
            }
            Err(source) => {
                errors.push(FixupError::Unreadable { path, source });
                continue;
            }
        };
        let file = match FixupFile::parse(&text) {
            Ok(f) => f,
            Err(problems) => {
                errors.extend(
                    problems
                        .into_iter()
                        .map(|p| FixupError::from_problem(path.clone(), p)),
                );
                continue;
            }
        };
        if layer == Layer::Community {
            errors.extend(
                community_problems(&file)
                    .into_iter()
                    .map(|p| FixupError::from_problem(path.clone(), p)),
            );
        }
        validate(&path, &read_dir, &file, config, errors);

        let versions: Vec<&crate::lock::graph::Node> = graph
            .nodes
            .values()
            .filter(|n| n.name == name && n.workspace.is_none())
            .collect();
        if versions.is_empty() {
            // A snapshot holds only lockfile packages; staleness says if not.
            if layer == Layer::Local {
                warnings.push(FixupWarning::UnusedFixup {
                    path: path.clone(),
                    package: name.clone(),
                });
            }
        } else {
            for dep in all_fields(&file).flat_map(|f| &f.omit_deps) {
                let has_edge = versions
                    .iter()
                    .any(|n| n.edges.iter().any(|e| e.link_name == *dep));
                let (path, package, dependency) = (path.clone(), name.clone(), dep.clone());
                let warning = match layer {
                    Layer::Local => FixupWarning::OmittedDependencyAbsent {
                        path,
                        package,
                        dependency,
                    },
                    Layer::Community => FixupWarning::CommunityOmittedDependencyAbsent {
                        path,
                        package,
                        dependency,
                    },
                };
                if !has_edge && !warnings.contains(&warning) {
                    warnings.push(warning);
                }
            }
        }
        out.push((name, Loaded { dir, path, file }));
    }
    out
}

/// What needs both layers: `allow_local_overrides`, a `replace_community` with
/// nothing to replace, and the `replace_with` conflicts of the merged result.
fn check_layers(
    name: &str,
    package: &Package,
    config: &Config,
    graph: &Graph,
    errors: &mut Vec<FixupError>,
    warnings: &mut Vec<FixupWarning>,
) {
    if let Some(local) = &package.local {
        match &package.community {
            Some(community) if !config.fixups.allow_local_overrides => {
                errors.push(FixupError::LocalOverrideForbidden {
                    path: local.path.clone(),
                    community: community.path.clone(),
                    package: name.to_string(),
                });
            }
            None if local.file.replace_community => {
                warnings.push(FixupWarning::ReplaceCommunityWithoutCommunity {
                    path: local.path.clone(),
                    package: name.to_string(),
                });
            }
            _ => {}
        }
    }
    check_replace_with(name, package, graph, errors);
}

/// The fields that cannot be in force beside `replace_with`, which removes
/// the generated package target they describe.
fn replace_with_conflicts(eff: &Fields) -> Vec<String> {
    let mut fields = Vec::new();
    if eff.replace_with.is_none() {
        return fields;
    }
    if eff.overlay.is_some() {
        fields.push("`overlay`".to_string());
    }
    if !eff.visibility.is_empty() {
        fields.push("`visibility`".to_string());
    }
    if !eff.labels.is_empty() {
        fields.push("`labels`".to_string());
    }
    fields
}

/// `replace_with` cannot meet those fields for a version the lockfile has,
/// whichever layers they come from. A conflict inside one file names it; one
/// that only the layers together make names both.
fn check_replace_with(name: &str, package: &Package, graph: &Graph, errors: &mut Vec<FixupError>) {
    let versions: BTreeSet<&str> = graph
        .nodes
        .values()
        .filter(|n| n.name == name && n.workspace.is_none())
        .map(|n| n.version.as_str())
        .collect();
    for version in versions {
        let mut within_a_file = false;
        for (_, loaded) in package.active() {
            let fields = replace_with_conflicts(&loaded.file.effective(version, None));
            if !fields.is_empty() {
                within_a_file = true;
                errors.push(FixupError::ReplaceWithConflict {
                    path: loaded.path.clone(),
                    package: name.to_string(),
                    version: version.to_string(),
                    fields,
                });
            }
        }
        let fields = replace_with_conflicts(&package.effective(version, None));
        if within_a_file || fields.is_empty() {
            continue;
        }
        if let (Some(community), Some(local)) = (&package.community, &package.local) {
            errors.push(FixupError::ReplaceWithOverCommunity {
                path: local.path.clone(),
                community: community.path.clone(),
                package: name.to_string(),
                version: version.to_string(),
                fields,
            });
        }
    }
}

/// A relative path naming an existing directory that, symlinks resolved,
/// stays inside the fixup's own directory.
pub(crate) fn check_overlay(dir: &Path, overlay: &str) -> Result<(), String> {
    let rel = Path::new(overlay);
    if rel.is_absolute() {
        return Err("must be a relative path".into());
    }
    let base = dir
        .canonicalize()
        .map_err(|e| format!("cannot resolve the fixup directory: {e}"))?;
    let Ok(target) = dir.join(rel).canonicalize() else {
        return Err("does not name an existing directory".into());
    };
    if target == base {
        return Err("resolves to the fixup's own directory".into());
    }
    if !target.starts_with(&base) {
        return Err("resolves to a path outside the fixup's directory".into());
    }
    if !target.is_dir() {
        return Err("does not name an existing directory".into());
    }
    check_overlay_contents(&target, &target)
}

/// File names Buck reads as a package boundary: one inside an overlay would
/// make the overlay a nested package and break its use as a source directory.
const BUILD_FILE_NAMES: [&str; 4] = ["BUCK", "BUCK.v2", "TARGETS", "TARGETS.v2"];

/// Every entry under `dir` is a regular file or a directory, and no file is a
/// Buck build file. Nothing is followed, so a symlink is refused by name.
fn check_overlay_contents(root: &Path, dir: &Path) -> Result<(), String> {
    let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).display().to_string();
    let entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read `{}`: {e}", rel(dir)))?;
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot read `{}`: {e}", rel(&path)))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "`{}` is a symlink, which an overlay cannot hold",
                rel(&path)
            ));
        } else if meta.is_dir() {
            check_overlay_contents(root, &path)?;
        } else if !meta.is_file() {
            return Err(format!(
                "`{}` is not a regular file or directory",
                rel(&path)
            ));
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| BUILD_FILE_NAMES.contains(&n))
        {
            return Err(format!(
                "`{}` is a Buck build file, which would make the overlay a nested Buck package",
                rel(&path)
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock::graph::{Edge, EdgeKind, Node};
    use crate::lock::types::{PackageMeta, Resolution};

    const CONFIG: &str = r#"
lockfile_path = "pnpm-lock.yaml"
[platforms.linux-x64-gnu]
os = "linux"
cpu = "x64"
libc = "glibc"
[platforms.darwin-arm64]
os = "darwin"
cpu = "arm64"
"#;

    fn config() -> Config {
        Config::from_str(CONFIG, Path::new("pudu.toml")).unwrap()
    }

    fn node(name: &str, version: &str, deps: &[&str]) -> (String, Node) {
        let key = format!("{name}@{version}");
        (
            key,
            Node {
                name: name.into(),
                version: version.into(),
                peers: Vec::new(),
                target_name: format!("{name}@{version}"),
                optional: false,
                meta: PackageMeta {
                    resolution: Resolution::Integrity {
                        integrity: "sha512-t".into(),
                    },
                    engines: Default::default(),
                    os: None,
                    cpu: None,
                    libc: None,
                    has_bin: false,
                    deprecated: None,
                    peer_dependencies: Default::default(),
                    peer_dependencies_meta: Default::default(),
                    bundled_dependencies: Vec::new(),
                },
                edges: deps
                    .iter()
                    .map(|d| Edge {
                        link_name: d.to_string(),
                        target: format!("{d}@1.0.0"),
                        kind: EdgeKind::Prod,
                    })
                    .collect(),
                workspace: None,
            },
        )
    }

    fn graph() -> Graph {
        Graph {
            nodes: [
                node("a", "1.0.0", &["b"]),
                node("b", "1.0.0", &[]),
                node("@s/b", "2.0.0", &[]),
            ]
            .into_iter()
            .collect(),
            roots: Vec::new(),
            cycles: Vec::new(),
        }
    }

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn load(root: &Path) -> Result<(FixupSet, Vec<FixupWarning>), Vec<FixupError>> {
        FixupSet::load(root, None, &config(), &graph())
    }

    #[test]
    fn no_fixups_directory_is_an_empty_set() {
        let tmp = tempfile::tempdir().unwrap();
        let (set, warnings) = load(tmp.path()).unwrap();
        assert!(set.is_empty());
        assert!(warnings.is_empty());
    }

    #[test]
    fn finds_plain_and_scoped_files() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "fixups/a/fixups.toml", "omit_deps = [\"b\"]\n");
        write(tmp.path(), "fixups/@s/b/fixups.toml", "labels = [\"x\"]\n");
        let (set, warnings) = load(tmp.path()).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(set.effective("a@1.0.0", None).omit_deps, ["b"]);
        assert_eq!(set.effective("@s/b@2.0.0", None).labels, ["x"]);
        assert_eq!(
            set.fixup_dir("@s/b"),
            Some(tmp.path().join("fixups/@s/b").as_path())
        );
        assert_eq!(set.effective("b@1.0.0", None), Fields::default());
    }

    #[test]
    fn plain_files_under_fixups_are_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "fixups/README.md", "hello");
        write(tmp.path(), "fixups/@s/notes.txt", "hello");
        let (set, warnings) = load(tmp.path()).unwrap();
        assert!(set.is_empty());
        assert!(warnings.is_empty());
    }

    #[test]
    fn errors_from_two_files_arrive_together_with_their_paths() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "fixups/a/fixups.toml", "bogus = 1\n");
        write(tmp.path(), "fixups/b/fixups.toml", "scripts = {}\n");
        let errs = load(tmp.path()).unwrap_err();
        assert_eq!(errs.len(), 2, "{errs:?}");
        let paths: Vec<_> =
            errs.iter()
                .map(|e| match e {
                    FixupError::UnknownKey { path, .. }
                    | FixupError::NotSupportedYet { path, .. } => path.clone(),
                    other => panic!("{other:?}"),
                })
                .collect();
        assert_eq!(
            paths,
            [
                tmp.path().join("fixups/a/fixups.toml"),
                tmp.path().join("fixups/b/fixups.toml")
            ]
        );
    }

    #[test]
    fn an_unconfigured_excluded_platform_is_an_error_in_any_section() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "exclude_platforms = [\"darwin-arm64\"]\n[\"cfg(version = \\\"1\\\")\"]\nexclude_platforms = [\"nope\"]\n",
        );
        let errs = load(tmp.path()).unwrap_err();
        assert!(
            matches!(&errs[..], [FixupError::UnknownPlatform { platform, .. }] if platform == "nope"),
            "{errs:?}"
        );
    }

    #[test]
    fn overlay_must_be_a_relative_directory_inside_the_fixup() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "fixups/a/overlay/x.js", "1");
        write(tmp.path(), "fixups/a/file", "1");
        write(tmp.path(), "secret/y", "1");
        for (overlay, ok) in [
            ("overlay", true),
            ("./overlay", true),
            ("missing", false),
            ("file", false),
            ("../../secret", false),
            ("/etc", false),
        ] {
            write(
                tmp.path(),
                "fixups/a/fixups.toml",
                &format!("overlay = \"{overlay}\"\n"),
            );
            let r = load(tmp.path());
            assert_eq!(r.is_ok(), ok, "{overlay}: {r:?}");
            if let Err(errs) = r {
                assert!(
                    matches!(&errs[..], [FixupError::BadOverlay { .. }]),
                    "{errs:?}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_overlay_symlink_that_leaves_the_fixup_directory_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "secret/y", "1");
        write(tmp.path(), "fixups/a/fixups.toml", "overlay = \"link\"\n");
        std::os::unix::fs::symlink(tmp.path().join("secret"), tmp.path().join("fixups/a/link"))
            .unwrap();
        let errs = load(tmp.path()).unwrap_err();
        assert!(
            matches!(&errs[..], [FixupError::BadOverlay { .. }]),
            "{errs:?}"
        );
    }

    #[test]
    fn an_overlay_holding_a_buck_build_file_is_an_error_naming_it() {
        for name in ["BUCK", "TARGETS", "BUCK.v2", "TARGETS.v2"] {
            let tmp = tempfile::tempdir().unwrap();
            write(
                tmp.path(),
                "fixups/a/fixups.toml",
                "overlay = \"overlay\"\n",
            );
            write(tmp.path(), &format!("fixups/a/overlay/lib/{name}"), "x");
            let errs = load(tmp.path()).unwrap_err();
            match &errs[..] {
                [FixupError::BadOverlay { reason, .. }] => {
                    assert!(reason.contains(&format!("lib/{name}")), "{reason}")
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_inside_an_overlay_is_an_error_naming_it() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "overlay = \"overlay\"\n",
        );
        write(tmp.path(), "fixups/a/overlay/ok.js", "1");
        write(tmp.path(), "fixups/a/other/z", "1");
        std::os::unix::fs::symlink(
            tmp.path().join("fixups/a/other"),
            tmp.path().join("fixups/a/overlay/dirlink"),
        )
        .unwrap();
        let errs = load(tmp.path()).unwrap_err();
        match &errs[..] {
            [FixupError::BadOverlay { reason, .. }] => {
                assert!(
                    reason.contains("dirlink") && reason.contains("symlink"),
                    "{reason}"
                )
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn visibility_entries_are_checked() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "visibility = [\"PUBLIC\", \"//app/...\", \"nonsense\"]\n",
        );
        let errs = load(tmp.path()).unwrap_err();
        assert!(
            matches!(&errs[..], [FixupError::BadVisibility { entry, .. }] if entry == "nonsense"),
            "{errs:?}"
        );
    }

    #[test]
    fn a_label_that_is_not_a_buck_label_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "replace_with = \"nope\"\nextra_deps = [\"//ok:t\", \"bad\", \"//no-target\"]\n",
        );
        let errs = load(tmp.path()).unwrap_err();
        let bad: Vec<_> = errs
            .iter()
            .map(|e| match e {
                FixupError::BadLabel { key, entry, .. } => (key.as_str(), entry.as_str()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            bad,
            [
                ("replace_with", "nope"),
                ("extra_deps", "bad"),
                ("extra_deps", "//no-target")
            ]
        );
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "replace_with = \"cell//p:t\"\nextra_deps = [\"//ok:t\"]\n",
        );
        assert!(load(tmp.path()).is_ok());
    }

    #[test]
    fn replace_with_and_a_package_target_field_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "fixups/a/overlay/x.js", "1");
        for body in [
            "overlay = \"overlay\"",
            "visibility = [\"PUBLIC\"]",
            "labels = [\"l\"]",
        ] {
            // Both at the top level.
            write(
                tmp.path(),
                "fixups/a/fixups.toml",
                &format!("replace_with = \"//t:b\"\n{body}\n"),
            );
            let errs = load(tmp.path()).unwrap_err();
            assert!(
                matches!(&errs[..], [FixupError::ReplaceWithConflict { version, .. }] if version == "1.0.0"),
                "{body}: {errs:?}"
            );
            // One at the top, the other in a section matching the version.
            write(
                tmp.path(),
                "fixups/a/fixups.toml",
                &format!("{body}\n['cfg(version = \"^1\")']\nreplace_with = \"//t:b\"\n"),
            );
            let errs = load(tmp.path()).unwrap_err();
            assert!(
                matches!(&errs[..], [FixupError::ReplaceWithConflict { .. }]),
                "{body}: {errs:?}"
            );
            // Sections that never match the same version are fine.
            write(
                tmp.path(),
                "fixups/a/fixups.toml",
                &format!(
                    "['cfg(version = \"^1\")']\nreplace_with = \"//t:b\"\n\
                     ['cfg(version = \"^2\")']\n{body}\n"
                ),
            );
            assert!(load(tmp.path()).is_ok(), "{body}");
        }
    }

    #[test]
    fn replaced_is_none_for_a_workspace_package() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/w/fixups.toml",
            "replace_with = \"//t:w\"\n",
        );
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "replace_with = \"//t:a\"\n",
        );
        let (set, _) =
            FixupSet::load(tmp.path(), None, &config(), &graph_with_workspace_w()).unwrap();
        assert_eq!(set.replaced("w@1.0.0"), None);
        assert_eq!(set.replaced("a@1.0.0"), Some("//t:a"));
        assert_eq!(set.replaced("b@1.0.0"), None);
        assert_eq!(FixupSet::default().replaced("a@1.0.0"), None);
    }

    #[test]
    fn a_fixup_for_an_absent_package_warns() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "fixups/ghost/fixups.toml", "labels = [\"x\"]\n");
        let (set, warnings) = load(tmp.path()).unwrap();
        assert!(!set.is_empty());
        assert!(
            matches!(&warnings[..], [FixupWarning::UnusedFixup { package, .. }] if package == "ghost"),
            "{warnings:?}"
        );
    }

    #[test]
    fn omitting_a_dependency_no_version_has_warns() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "omit_deps = [\"b\", \"zzz\"]\n",
        );
        let (_, warnings) = load(tmp.path()).unwrap();
        assert!(
            matches!(&warnings[..], [FixupWarning::OmittedDependencyAbsent { dependency, .. }] if dependency == "zzz"),
            "{warnings:?}"
        );
    }

    #[test]
    fn exclusion_is_per_platform_and_per_version() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "[\"cfg(version = \\\"^1\\\")\"]\nexclude_platforms = [\"darwin-arm64\"]\n",
        );
        let (set, _) = load(tmp.path()).unwrap();
        let cfg = config();
        let (dn, d) = cfg.platforms.get_key_value("darwin-arm64").unwrap();
        let (ln, l) = cfg.platforms.get_key_value("linux-x64-gnu").unwrap();
        assert!(set.excludes("a@1.0.0", dn, d));
        assert!(!set.excludes("a@1.0.0", ln, l));
        assert!(!set.excludes("a@2.0.0", dn, d));
        assert!(!set.excludes("b@1.0.0", dn, d));
        // A peer suffix does not change which package it is.
        assert!(set.excludes("a@1.0.0(b@1.0.0)", dn, d));
    }

    #[test]
    fn omit_deps_names_the_links_on_the_platforms_it_applies_to() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "[\"cfg(target_os = \\\"linux\\\")\"]\nomit_deps = [\"b\"]\n",
        );
        let (set, _) = load(tmp.path()).unwrap();
        let cfg = config();
        let g = graph();
        let (ln, l) = cfg.platforms.get_key_value("linux-x64-gnu").unwrap();
        let (dn, d) = cfg.platforms.get_key_value("darwin-arm64").unwrap();
        assert_eq!(
            set.omitted_links(&g, ln, l),
            BTreeSet::from([("a@1.0.0".to_string(), "b".to_string())])
        );
        assert!(set.omitted_links(&g, dn, d).is_empty());
        assert!(FixupSet::default().omitted_links(&g, ln, l).is_empty());
    }

    #[test]
    fn a_bin_override_replaces_the_table_row_and_is_none_when_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "bin = { tool = \"bin/tool.js\" }\n",
        );
        let (set, _) = load(tmp.path()).unwrap();
        let entry = |bin: &[(&str, &str)]| Entry {
            url: "u".into(),
            sha512: "s".into(),
            sha256: "h".into(),
            size: 1,
            root: "package".into(),
            bin: bin
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            has_install_script: false,
        };
        let table = BTreeMap::from([
            ("a@1.0.0".to_string(), entry(&[("old", "old.js")])),
            ("b@1.0.0".to_string(), entry(&[("b", "b.js")])),
        ]);
        let out = set.with_bin_overrides(&table).unwrap();
        assert_eq!(out["a@1.0.0"].bin.len(), 1);
        assert_eq!(out["a@1.0.0"].bin["tool"], "bin/tool.js");
        assert_eq!(out["b@1.0.0"], table["b@1.0.0"]);

        let same = BTreeMap::from([("a@1.0.0".to_string(), entry(&[("tool", "bin/tool.js")]))]);
        assert!(set.with_bin_overrides(&same).is_none());
    }

    fn graph_with_workspace_w() -> Graph {
        let mut g = graph();
        let (k, mut n) = node("w", "1.0.0", &["b"]);
        n.workspace = Some("packages/w".into());
        g.nodes.insert(k, n);
        g
    }

    #[test]
    fn fixups_never_apply_to_workspace_packages() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/w/fixups.toml",
            "exclude_platforms = [\"darwin-arm64\"]\nomit_deps = [\"b\"]\nbin = { x = \"x.js\" }\n",
        );
        let g = graph_with_workspace_w();
        let (set, warnings) = FixupSet::load(tmp.path(), None, &config(), &g).unwrap();
        let cfg = config();
        let (dn, d) = cfg.platforms.get_key_value("darwin-arm64").unwrap();
        assert!(!set.excludes("w@1.0.0", dn, d));
        assert_eq!(set.effective("w@1.0.0", None), Fields::default());
        assert!(set.omitted_links(&g, dn, d).is_empty());
        assert!(
            matches!(&warnings[..], [FixupWarning::UnusedFixup { package, .. }] if package == "w"),
            "{warnings:?}"
        );
    }

    #[test]
    fn a_fixup_for_a_package_with_a_workspace_namesake_still_applies_to_the_real_one() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "fixups/a/fixups.toml", "omit_deps = [\"b\"]\n");
        let mut g = graph();
        let (_, mut n) = node("a", "9.0.0", &["b"]);
        n.workspace = Some("packages/a".into());
        g.nodes.insert("a@9.0.0".into(), n);
        let (set, warnings) = FixupSet::load(tmp.path(), None, &config(), &g).unwrap();
        let cfg = config();
        let (ln, l) = cfg.platforms.get_key_value("linux-x64-gnu").unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            set.omitted_links(&g, ln, l),
            BTreeSet::from([("a@1.0.0".to_string(), "b".to_string())])
        );
    }

    #[test]
    fn an_overlay_naming_the_fixup_directory_itself_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        for overlay in ["", ".", "./", "overlay/.."] {
            write(tmp.path(), "fixups/a/overlay/x.js", "1");
            write(
                tmp.path(),
                "fixups/a/fixups.toml",
                &format!("overlay = \"{overlay}\"\n"),
            );
            let errs = load(tmp.path()).unwrap_err();
            assert!(
                matches!(&errs[..], [FixupError::BadOverlay { .. }]),
                "{overlay:?}: {errs:?}"
            );
        }
    }

    #[test]
    fn a_platform_name_and_a_visibility_entry_are_reported_separately() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "exclude_platforms = [\"x\"]\nvisibility = [\"x\"]\n",
        );
        let errs = load(tmp.path()).unwrap_err();
        assert_eq!(errs.len(), 2, "{errs:?}");
    }

    #[test]
    fn fixups_that_is_a_file_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "fixups", "not a directory");
        let errs = load(tmp.path()).unwrap_err();
        assert!(
            matches!(&errs[..], [FixupError::NotADirectory { path }] if path.ends_with("fixups")),
            "{errs:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_scope_directory_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "fixups/@s/b/fixups.toml", "labels = [\"x\"]\n");
        let scope = tmp.path().join("fixups/@s");
        std::fs::set_permissions(&scope, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read_dir(&scope).is_ok();
        let r = load(tmp.path());
        std::fs::set_permissions(&scope, std::fs::Permissions::from_mode(0o755)).unwrap();
        if readable {
            return; // running as a user that ignores permissions
        }
        let errs = r.unwrap_err();
        assert!(
            matches!(&errs[..], [FixupError::UnreadableDir { path, .. }] if path.ends_with("@s")),
            "{errs:?}"
        );
    }

    #[test]
    fn stray_entries_in_the_walk_are_reported_or_skipped_as_specified() {
        let tmp = tempfile::tempdir().unwrap();
        // A package directory with no file, and two misplaced files.
        std::fs::create_dir_all(tmp.path().join("fixups/a")).unwrap();
        write(tmp.path(), "fixups/fixups.toml", "labels = [\"x\"]\n");
        write(tmp.path(), "fixups/@s/fixups.toml", "labels = [\"x\"]\n");
        // Dot-names are skipped without a word.
        write(tmp.path(), "fixups/.git/fixups.toml", "bogus = 1\n");
        write(tmp.path(), "fixups/@s/.hidden/fixups.toml", "bogus = 1\n");
        let (set, warnings) = load(tmp.path()).unwrap();
        assert!(set.is_empty());
        assert!(
            warnings.contains(&FixupWarning::MissingFixupFile {
                dir: tmp.path().join("fixups/a")
            }),
            "{warnings:?}"
        );
        for p in ["fixups/fixups.toml", "fixups/@s/fixups.toml"] {
            assert!(
                warnings.contains(&FixupWarning::MisplacedFixupFile {
                    path: tmp.path().join(p)
                }),
                "{p}: {warnings:?}"
            );
        }
        assert_eq!(warnings.len(), 3, "{warnings:?}");
    }

    // --- runtime_env and extra_deps per tree --------------------------------

    fn runtime(files: &[(&str, &str)], packages: &[&str], platform: &str) -> TreeRuntime {
        let tmp = tempfile::tempdir().unwrap();
        for (name, text) in files {
            write(tmp.path(), &format!("fixups/{name}/fixups.toml"), text);
        }
        let (set, _) = load(tmp.path()).unwrap();
        let cfg = config();
        let packages: BTreeSet<String> = packages.iter().map(|p| p.to_string()).collect();
        set.tree_runtime(&packages, platform, &cfg.platforms[platform])
    }

    #[test]
    fn a_trees_env_and_extra_deps_merge_across_its_packages() {
        let r = runtime(
            &[
                (
                    "a",
                    "runtime_env = { A = \"1\" }\nextra_deps = [\"//t:z\", \"//t:m\"]\n",
                ),
                (
                    "b",
                    "runtime_env = { B = \"2\" }\nextra_deps = [\"//t:m\"]\n",
                ),
            ],
            &["a@1.0.0", "b@1.0.0"],
            "linux-x64-gnu",
        );
        assert!(r.conflicts.is_empty());
        assert_eq!(
            r.env,
            BTreeMap::from([("A".into(), "1".into()), ("B".into(), "2".into())])
        );
        assert_eq!(
            r.extra_deps.iter().map(String::as_str).collect::<Vec<_>>(),
            ["//t:m", "//t:z"]
        );
    }

    #[test]
    fn only_packages_placed_in_the_tree_contribute() {
        let r = runtime(
            &[("a", "runtime_env = { A = \"1\" }\n")],
            &["b@1.0.0"],
            "linux-x64-gnu",
        );
        assert!(r.env.is_empty() && r.extra_deps.is_empty() && r.conflicts.is_empty());
    }

    #[test]
    fn conflicting_values_are_an_error_naming_both_packages() {
        let r = runtime(
            &[
                ("a", "runtime_env = { X = \"one\" }\n"),
                ("b", "runtime_env = { X = \"two\" }\n"),
            ],
            &["a@1.0.0", "b@1.0.0"],
            "linux-x64-gnu",
        );
        assert_eq!(r.conflicts.len(), 1, "{:?}", r.conflicts);
        let c = &r.conflicts[0];
        assert_eq!(c.name, "X");
        assert_eq!(
            (c.first_package.as_str(), c.first_value.as_str()),
            ("a@1.0.0", "one")
        );
        assert_eq!(
            (c.second_package.as_str(), c.second_value.as_str()),
            ("b@1.0.0", "two")
        );
    }

    #[test]
    fn equal_values_are_not_a_conflict() {
        let r = runtime(
            &[
                ("a", "runtime_env = { X = \"same\" }\n"),
                ("b", "runtime_env = { X = \"same\" }\n"),
            ],
            &["a@1.0.0", "b@1.0.0"],
            "linux-x64-gnu",
        );
        assert!(r.conflicts.is_empty());
        assert_eq!(r.env.get("X").map(String::as_str), Some("same"));
    }

    #[test]
    fn a_conflict_on_one_platform_names_that_platform_only() {
        let a = "runtime_env = { X = \"one\" }\n";
        let b = "['cfg(target_os = \"linux\")']\nruntime_env = { X = \"linux\" }\n";
        let linux = runtime(
            &[("a", a), ("b", b)],
            &["a@1.0.0", "b@1.0.0"],
            "linux-x64-gnu",
        );
        let mac = runtime(
            &[("a", a), ("b", b)],
            &["a@1.0.0", "b@1.0.0"],
            "darwin-arm64",
        );
        assert_eq!(linux.conflicts.len(), 1, "{:?}", linux.conflicts);
        assert_eq!(linux.conflicts[0].second_value, "linux");
        assert!(mac.conflicts.is_empty(), "{:?}", mac.conflicts);
    }

    #[test]
    fn a_platform_varying_env_applies_to_that_platform_only() {
        let a = "[\"cfg(target_os = \\\"linux\\\")\"]\nruntime_env = { L = \"1\" }\nextra_deps = [\"//t:l\"]\n";
        let linux = runtime(&[("a", a)], &["a@1.0.0"], "linux-x64-gnu");
        let mac = runtime(&[("a", a)], &["a@1.0.0"], "darwin-arm64");
        assert_eq!(linux.env.len(), 1);
        assert_eq!(linux.extra_deps.len(), 1);
        assert!(mac.env.is_empty() && mac.extra_deps.is_empty());
    }

    // ---- the community layer ----

    type Loaded2 = Result<(FixupSet, Vec<FixupWarning>), Vec<FixupError>>;

    fn load_layers(root: &Path) -> Loaded2 {
        let community = root.join("community-fixups");
        FixupSet::load(
            root,
            Some(CommunityDir::at(&community)),
            &config(),
            &graph(),
        )
    }

    fn strict_config() -> Config {
        Config::from_str(
            &format!("{CONFIG}[fixups]\nallow_local_overrides = false\n"),
            Path::new("pudu.toml"),
        )
        .unwrap()
    }

    #[test]
    fn a_community_only_package_behaves_as_a_local_one() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "community-fixups/a/fixups.toml",
            "omit_deps = [\"b\"]\nlabels = [\"c\"]\n",
        );
        write(tmp.path(), "community-fixups/snapshot.toml", "# manifest\n");
        write(tmp.path(), "community-fixups/README.md", "x");
        let (set, warnings) = load_layers(tmp.path()).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(!set.is_empty());
        let f = set.effective("a@1.0.0", None);
        assert_eq!(f.omit_deps, ["b"]);
        assert_eq!(f.labels, ["c"]);
        let cfg = config();
        let (n, p) = cfg.platforms.get_key_value("linux-x64-gnu").unwrap();
        assert!(
            set.omitted_links(&graph(), n, p)
                .contains(&("a@1.0.0".to_string(), "b".to_string()))
        );
        assert_eq!(
            set.layers("a"),
            (
                Some(tmp.path().join("community-fixups/a/fixups.toml").as_path()),
                None,
                false
            )
        );
        assert_eq!(
            set.fixup_dir("a"),
            Some(tmp.path().join("community-fixups/a").as_path())
        );
    }

    #[test]
    fn lists_union_and_tables_replace_across_layers() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "community-fixups/a/fixups.toml",
            "omit_deps = [\"a\"]\nlabels = [\"c\"]\nbin = { x = \"x.js\" }\nruntime_env = { A = \"1\" }\n",
        );
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "omit_deps = [\"b\"]\nbin = { y = \"y.js\" }\n",
        );
        let (set, _) = load_layers(tmp.path()).unwrap();
        let f = set.effective("a@1.0.0", None);
        assert_eq!(f.omit_deps, ["a", "b"]);
        assert_eq!(f.labels, ["c"]);
        assert_eq!(
            f.bin.unwrap(),
            BTreeMap::from([("y".to_string(), "y.js".to_string())])
        );
        assert_eq!(
            f.runtime_env.unwrap(),
            BTreeMap::from([("A".to_string(), "1".to_string())])
        );
        let (c, l, replaced) = set.layers("a");
        assert!(c.is_some() && l.is_some() && !replaced);
    }

    #[test]
    fn the_overlay_comes_from_the_layer_that_set_it() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "community-fixups/a/files/x.js", "1");
        write(
            tmp.path(),
            "community-fixups/a/fixups.toml",
            "overlay = \"files\"\n",
        );
        let (set, _) = load_layers(tmp.path()).unwrap();
        let f = set.effective("a@1.0.0", None);
        assert_eq!(f.overlay.as_deref(), Some("files"));
        assert_eq!(f.overlay_layer, Some(Layer::Community));

        write(tmp.path(), "fixups/a/mine/y.js", "1");
        write(tmp.path(), "fixups/a/fixups.toml", "overlay = \"mine\"\n");
        let (set, _) = load_layers(tmp.path()).unwrap();
        let f = set.effective("a@1.0.0", None);
        assert_eq!(f.overlay.as_deref(), Some("mine"));
        assert_eq!(f.overlay_layer, Some(Layer::Local));

        // A local fixup that sets no overlay leaves the community one.
        write(tmp.path(), "fixups/a/fixups.toml", "labels = [\"l\"]\n");
        let (set, _) = load_layers(tmp.path()).unwrap();
        let f = set.effective("a@1.0.0", None);
        assert_eq!(f.overlay.as_deref(), Some("files"));
        assert_eq!(f.overlay_layer, Some(Layer::Community));
    }

    #[test]
    fn replace_community_drops_the_layer() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "community-fixups/a/fixups.toml",
            "labels = [\"c\"]\nomit_deps = [\"b\"]\n",
        );
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "replace_community = true\nlabels = [\"l\"]\n",
        );
        let (set, warnings) = load_layers(tmp.path()).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let f = set.effective("a@1.0.0", None);
        assert_eq!(f.labels, ["l"]);
        assert!(f.omit_deps.is_empty());
        let (c, l, replaced) = set.layers("a");
        assert!(c.is_some() && l.is_some() && replaced);
    }

    #[test]
    fn replace_community_without_a_community_fixup_warns() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "replace_community = true\nlabels = [\"l\"]\n",
        );
        let (set, warnings) = load_layers(tmp.path()).unwrap();
        assert!(
            matches!(&warnings[..], [FixupWarning::ReplaceCommunityWithoutCommunity { package, .. }] if package == "a"),
            "{warnings:?}"
        );
        assert_eq!(set.effective("a@1.0.0", None).labels, ["l"]);
        assert!(!set.layers("a").2);
    }

    #[test]
    fn local_overrides_can_be_forbidden() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "community-fixups/a/fixups.toml",
            "labels = [\"c\"]\n",
        );
        write(tmp.path(), "fixups/a/fixups.toml", "labels = [\"l\"]\n");
        write(tmp.path(), "fixups/b/fixups.toml", "labels = [\"l\"]\n");
        let community = tmp.path().join("community-fixups");
        let errs = FixupSet::load(
            tmp.path(),
            Some(CommunityDir::at(&community)),
            &strict_config(),
            &graph(),
        )
        .unwrap_err();
        match &errs[..] {
            [
                e @ FixupError::LocalOverrideForbidden {
                    path, community, ..
                },
            ] => {
                assert_eq!(path, &tmp.path().join("fixups/a/fixups.toml"));
                assert_eq!(
                    community,
                    &tmp.path().join("community-fixups/a/fixups.toml")
                );
                let text = e.to_string();
                assert!(text.contains("fixups/a/fixups.toml"), "{text}");
                assert!(text.contains("community-fixups/a/fixups.toml"), "{text}");
            }
            other => panic!("{other:?}"),
        }
        // replace_community counts as a local override too.
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "replace_community = true\n",
        );
        let errs = FixupSet::load(
            tmp.path(),
            Some(CommunityDir::at(&community)),
            &strict_config(),
            &graph(),
        )
        .unwrap_err();
        assert!(
            matches!(&errs[..], [FixupError::LocalOverrideForbidden { package, .. }] if package == "a"),
            "{errs:?}"
        );
        // Without a local fixup for `a`, the community one stands.
        std::fs::remove_dir_all(tmp.path().join("fixups/a")).unwrap();
        assert!(
            FixupSet::load(
                tmp.path(),
                Some(CommunityDir::at(&community)),
                &strict_config(),
                &graph()
            )
            .is_ok()
        );
    }

    #[test]
    fn a_local_replace_with_over_a_community_overlay_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "community-fixups/a/files/x.js", "1");
        write(
            tmp.path(),
            "community-fixups/a/fixups.toml",
            "overlay = \"files\"\nlabels = [\"c\"]\n",
        );
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "replace_with = \"//t:a\"\n",
        );
        let errs = load_layers(tmp.path()).unwrap_err();
        match &errs[..] {
            [e @ FixupError::ReplaceWithOverCommunity { fields, .. }] => {
                assert_eq!(fields, &["`overlay`", "`labels`"]);
                let text = e.to_string();
                assert!(text.contains("fixups/a/fixups.toml"), "{text}");
                assert!(text.contains("community-fixups/a/fixups.toml"), "{text}");
                let help = miette::Diagnostic::help(e).unwrap().to_string();
                assert!(help.contains("replace_community = true"), "{help}");
            }
            other => panic!("{other:?}"),
        }
        // With the layer replaced, it is fine.
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "replace_with = \"//t:a\"\nreplace_community = true\n",
        );
        let (set, _) = load_layers(tmp.path()).unwrap();
        assert_eq!(set.replaced("a@1.0.0"), Some("//t:a"));
    }

    #[test]
    fn a_forbidden_key_in_the_community_directory_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "community-fixups/a/fixups.toml",
            "extra_deps = [\"//t:x\"]\n",
        );
        // The same key is fine in a local file.
        write(
            tmp.path(),
            "fixups/b/fixups.toml",
            "extra_deps = [\"//t:x\"]\n",
        );
        let errs = load_layers(tmp.path()).unwrap_err();
        assert!(
            matches!(&errs[..], [FixupError::CommunityForbidden { path, key }]
                if key == "extra_deps" && path == &tmp.path().join("community-fixups/a/fixups.toml")),
            "{errs:?}"
        );
    }

    #[test]
    fn a_community_env_conflicts_like_a_local_one() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "community-fixups/a/fixups.toml",
            "runtime_env = { A = \"1\" }\n",
        );
        write(
            tmp.path(),
            "fixups/b/fixups.toml",
            "runtime_env = { A = \"2\" }\n",
        );
        let (set, _) = load_layers(tmp.path()).unwrap();
        let cfg = config();
        let (n, p) = cfg.platforms.get_key_value("linux-x64-gnu").unwrap();
        let packages: BTreeSet<String> = ["a@1.0.0", "b@1.0.0"].map(String::from).into();
        let rt = set.tree_runtime(&packages, n, p);
        assert_eq!(rt.conflicts.len(), 1, "{rt:?}");
        assert_eq!(rt.conflicts[0].first_package, "a@1.0.0");
        assert_eq!(rt.conflicts[0].second_package, "b@1.0.0");
    }

    #[test]
    fn no_community_directory_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "fixups/a/fixups.toml",
            "omit_deps = [\"b\"]\nlabels = [\"x\"]\n",
        );
        write(
            tmp.path(),
            "fixups/@s/b/fixups.toml",
            "visibility = [\"PUBLIC\"]\n",
        );
        let (plain, w1) = load(tmp.path()).unwrap();
        // A directory that does not exist, and one that is empty.
        let (missing, w2) = load_layers(tmp.path()).unwrap();
        std::fs::create_dir(tmp.path().join("community-fixups")).unwrap();
        let (empty, w3) = load_layers(tmp.path()).unwrap();
        assert_eq!(w1, w2);
        assert_eq!(w1, w3);
        for other in [&missing, &empty] {
            for key in ["a@1.0.0", "b@1.0.0", "@s/b@2.0.0"] {
                assert_eq!(plain.effective(key, None), other.effective(key, None));
            }
            assert_eq!(plain.fixup_dir("a"), other.fixup_dir("a"),);
        }
        assert_eq!(plain.effective("a@1.0.0", None).overlay_layer, None);
        assert_eq!(
            plain.layers("a"),
            (
                None,
                Some(tmp.path().join("fixups/a/fixups.toml").as_path()),
                false
            )
        );
    }
}
