//! `pudu.toml` parsing.
//!
//! Deserialization only. Validation that needs the filesystem lives in
//! [`Config::validate`] (Task 4).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use url::Url;

use crate::error::{ConfigError, ConfigWarning, Result};
use crate::platform::constraints::constraint_labels;
use crate::platform::{Cpu, Libc, Os};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub lockfile_path: PathBuf,
    pub third_party_dir: PathBuf,
    pub platforms: BTreeMap<String, Platform>,
    pub registry: RegistryConfig,
    pub fixups: FixupsConfig,
    pub scripts: ScriptsConfig,
    pub buck: BuckConfig,
    pub store: StoreConfig,
    pub workspace: WorkspaceConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Platform {
    pub os: Os,
    pub cpu: Cpu,
    #[serde(default)]
    pub libc: Option<Libc>,
    /// Escape hatch: replaces the generated Buck constraint labels (design §7).
    #[serde(default)]
    pub constraints: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryConfig {
    pub default: Url,
    pub scopes: BTreeMap<String, Url>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixupsConfig {
    pub registry: FixupRegistry,
    pub registry_rev: Option<String>,
    pub allow_local_overrides: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixupRegistry {
    None,
    File(PathBuf),
    Github { owner: String, repo: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScriptsConfig {
    pub allow: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuckConfig {
    pub file_name: String,
    pub node_toolchain: String,
    /// The path from the Buck cell root to the directory holding `pudu.toml`.
    /// `None` means "work it out": see [`Config::package_prefix`].
    pub package_prefix: Option<PathBuf>,
    /// Where `pudu.bzl` loads `NodeToolchainInfo` from. `None` means the
    /// `toolchains.bzl` beside it, which `pudu init` writes.
    pub toolchain_bzl: Option<String>,
}

/// The generated `node_modules` trees (design §5.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreConfig {
    /// Emit pnpm's hoisted `.pnpm/node_modules` directory.
    pub hoist: bool,
}

/// Where workspace packages' files come from (design §5.6a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceConfig {
    /// The name of the target that provides a workspace package's files.
    pub package_target: String,
    /// Importer key to full label, overriding the default.
    pub targets: BTreeMap<String, String>,
}

// --- Raw (on-disk) shapes -------------------------------------------------

pub(crate) fn default_third_party_dir() -> PathBuf {
    PathBuf::from("third-party/js")
}
pub(crate) fn default_registry_url() -> Url {
    Url::parse("https://registry.npmjs.org").expect("valid literal URL")
}
pub(crate) fn default_file_name() -> String {
    "BUCK".to_string()
}
pub(crate) fn default_node_toolchain() -> String {
    "toolchains//:node".to_string()
}
fn default_true() -> bool {
    true
}
fn default_fixup_registry() -> String {
    "none".to_string()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    lockfile_path: PathBuf,
    #[serde(default = "default_third_party_dir")]
    third_party_dir: PathBuf,
    #[serde(default)]
    platforms: BTreeMap<String, Platform>,
    #[serde(default)]
    registry: RawRegistry,
    #[serde(default)]
    fixups: RawFixups,
    #[serde(default)]
    scripts: RawScripts,
    #[serde(default)]
    buck: RawBuck,
    #[serde(default)]
    store: RawStore,
    #[serde(default)]
    workspace: RawWorkspace,
}

// `flatten` collects the scope keys, so `deny_unknown_fields` cannot be used here.
#[derive(Deserialize)]
struct RawRegistry {
    #[serde(default = "default_registry_url")]
    default: Url,
    #[serde(flatten)]
    scopes: BTreeMap<String, Url>,
}

impl Default for RawRegistry {
    fn default() -> Self {
        Self {
            default: default_registry_url(),
            scopes: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFixups {
    #[serde(default = "default_fixup_registry")]
    registry: String,
    #[serde(default)]
    registry_rev: Option<String>,
    #[serde(default = "default_true")]
    allow_local_overrides: bool,
}

impl Default for RawFixups {
    fn default() -> Self {
        Self {
            registry: default_fixup_registry(),
            registry_rev: None,
            allow_local_overrides: default_true(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawScripts {
    #[serde(default)]
    allow: BTreeSet<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBuck {
    #[serde(default = "default_file_name")]
    file_name: String,
    #[serde(default = "default_node_toolchain")]
    node_toolchain: String,
    #[serde(default)]
    package_prefix: Option<PathBuf>,
    #[serde(default)]
    toolchain_bzl: Option<String>,
}

impl Default for RawBuck {
    fn default() -> Self {
        Self {
            file_name: default_file_name(),
            node_toolchain: default_node_toolchain(),
            package_prefix: None,
            toolchain_bzl: None,
        }
    }
}

fn default_package_target() -> String {
    "pkg".to_string()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorkspace {
    #[serde(default = "default_package_target")]
    package_target: String,
    #[serde(default)]
    targets: BTreeMap<String, String>,
}

impl Default for RawWorkspace {
    fn default() -> Self {
        Self {
            package_target: default_package_target(),
            targets: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStore {
    #[serde(default = "default_true")]
    hoist: bool,
}

impl Default for RawStore {
    fn default() -> Self {
        Self {
            hoist: default_true(),
        }
    }
}

fn parse_fixup_registry(value: &str) -> Result<FixupRegistry> {
    if value == "none" {
        return Ok(FixupRegistry::None);
    }
    if let Some(rest) = value.strip_prefix("file://") {
        // TD-S0-03: `file://` with nothing after it, or a relative path,
        // would resolve against whatever directory pudu happens to run in.
        let path = PathBuf::from(rest);
        if rest.is_empty() || !path.is_absolute() {
            return Err(ConfigError::BadFixupRegistryPath {
                value: value.to_string(),
            });
        }
        return Ok(FixupRegistry::File(path));
    }
    if let Some(rest) = value.strip_prefix("github.com/") {
        let mut parts = rest.split('/');
        if let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next())
            && !owner.is_empty()
            && !repo.is_empty()
        {
            return Ok(FixupRegistry::Github {
                owner: owner.into(),
                repo: repo.into(),
            });
        }
    }
    Err(ConfigError::BadFixupRegistry {
        value: value.to_string(),
    })
}

impl Config {
    /// Parse `pudu.toml` text. `path` is used only for error messages.
    pub fn from_str(text: &str, path: &Path) -> Result<Config> {
        let raw: RawConfig = toml::from_str(text).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;

        Ok(Config {
            lockfile_path: raw.lockfile_path,
            third_party_dir: raw.third_party_dir,
            platforms: raw.platforms,
            registry: RegistryConfig {
                default: raw.registry.default,
                scopes: raw.registry.scopes,
            },
            fixups: FixupsConfig {
                registry: parse_fixup_registry(&raw.fixups.registry)?,
                registry_rev: raw.fixups.registry_rev,
                allow_local_overrides: raw.fixups.allow_local_overrides,
            },
            scripts: ScriptsConfig {
                allow: raw.scripts.allow,
            },
            buck: BuckConfig {
                file_name: raw.buck.file_name,
                node_toolchain: raw.buck.node_toolchain,
                package_prefix: raw.buck.package_prefix,
                toolchain_bzl: raw.buck.toolchain_bzl,
            },
            store: StoreConfig {
                hoist: raw.store.hoist,
            },
            workspace: WorkspaceConfig {
                package_target: raw.workspace.package_target,
                targets: raw.workspace.targets,
            },
        })
    }

    /// The label of the target that provides `importer`'s files.
    ///
    /// A `[workspace.targets]` entry is returned verbatim. Otherwise it is
    /// `//<package_prefix>/<lockfile dir>/<importer>:<package_target>`, with
    /// the path normalized as a whole: `tools/pudu` + `../..` +
    /// `packages/lib` is `//packages/lib`, and the root importer `.` adds
    /// nothing. A path that is absolute, or that climbs above the cell root
    /// at any point, has no default: [`LabelError::WorkspaceOutsideCell`].
    pub(crate) fn workspace_target(
        &self,
        package_prefix: &Path,
        importer: &str,
    ) -> std::result::Result<String, LabelError> {
        if let Some(label) = self.workspace.targets.get(importer) {
            return Ok(label.clone());
        }
        let prefix = package_prefix_label(package_prefix).map_err(LabelError::Prefix)?;
        let lockfile_dir = self.lockfile_path.parent().unwrap_or(Path::new(""));
        let parts = [Path::new(&prefix), lockfile_dir, Path::new(importer)];

        let mut normalized: Vec<String> = Vec::new();
        let mut inside = true;
        for component in parts.iter().flat_map(|part| part.components()) {
            match component {
                Component::Normal(name) => normalized.push(name.to_string_lossy().into_owned()),
                Component::CurDir => {}
                Component::ParentDir => inside &= normalized.pop().is_some(),
                Component::RootDir | Component::Prefix(_) => inside = false,
            }
        }
        if !inside {
            // As written, for the message: the three parts, an absolute one
            // displacing what precedes it.
            let mut path = String::new();
            for part in parts.iter().map(|p| p.to_string_lossy()) {
                if part.is_empty() || part == "." {
                    continue;
                }
                if part.starts_with('/') {
                    path.clear();
                }
                if !path.is_empty() {
                    path.push('/');
                }
                path.push_str(&part);
            }
            return Err(LabelError::WorkspaceOutsideCell {
                importer: importer.to_string(),
                path,
            });
        }
        Ok(format!(
            "//{}:{}",
            normalized.join("/"),
            self.workspace.package_target
        ))
    }

    /// The path from the Buck cell root to `base_dir`, the directory holding
    /// `pudu.toml`; empty when they are the same directory.
    ///
    /// Every label pudu emits is `//<this>/<third_party_dir>:…`. Files are
    /// still written relative to `pudu.toml`.
    ///
    /// `[buck] package_prefix` wins when it is set, an empty string included.
    /// Otherwise the cell root is taken to be the nearest directory, from
    /// `base_dir` upward, that holds a `.buckconfig`; with none in sight the
    /// prefix is empty, which is what pudu assumed before this option.
    pub fn package_prefix(&self, base_dir: &Path) -> PathBuf {
        match &self.buck.package_prefix {
            Some(explicit) => explicit.clone(),
            None => detect_package_prefix(base_dir),
        }
    }

    /// Validate the config. Relative paths resolve against `base_dir`, the
    /// directory containing `pudu.toml`.
    ///
    /// Collects every problem rather than short-circuiting, so `pudu config
    /// check` can report them all in one pass.
    pub fn validate(&self, base_dir: &Path) -> (Vec<ConfigError>, Vec<ConfigWarning>) {
        let mut errors = Vec::new();
        let mut warnings = Vec::new();

        let lockfile = base_dir.join(&self.lockfile_path);
        if !lockfile.is_file() {
            errors.push(ConfigError::LockfileNotFound { path: lockfile });
        }

        if let Err(reason) = third_party_dir_label(&self.third_party_dir) {
            errors.push(ConfigError::UnusableThirdPartyDir {
                path: self.third_party_dir.clone(),
                reason,
            });
        }

        let prefix = self.package_prefix(base_dir);
        if let Err(reason) = package_prefix_label(&prefix) {
            errors.push(ConfigError::UnusablePackagePrefix {
                path: prefix,
                detected: self.buck.package_prefix.is_none(),
                reason,
            });
        }

        let tpd = base_dir.join(&self.third_party_dir);
        if let Err(source) = check_writable(&tpd, base_dir) {
            errors.push(ConfigError::ThirdPartyDirNotWritable { path: tpd, source });
        }

        if self.platforms.is_empty() {
            errors.push(ConfigError::NoPlatforms);
        } else if self.platforms.len() == 1 {
            warnings.push(ConfigWarning::SinglePlatform {
                name: self.platforms.keys().next().expect("len() == 1").clone(),
            });
        }

        let mut seen: BTreeMap<(Os, Cpu, Option<Libc>), &str> = BTreeMap::new();
        for (name, p) in &self.platforms {
            if p.os == Os::Win32 {
                errors.push(ConfigError::WindowsUnsupported {
                    platform: name.clone(),
                });
            }
            if p.libc.is_some() && p.os != Os::Linux {
                errors.push(ConfigError::LibcOnNonLinux {
                    platform: name.clone(),
                });
            }
            for label in p.constraints.iter().flatten() {
                if !is_buck_label(label) {
                    errors.push(ConfigError::BadConstraintLabel {
                        platform: name.clone(),
                        label: label.clone(),
                    });
                }
            }
            let key = (p.os, p.cpu, p.libc);
            if let Some(first) = seen.get(&key) {
                errors.push(ConfigError::DuplicatePlatform {
                    first: (*first).to_string(),
                    second: name.clone(),
                });
            } else {
                seen.insert(key, name);
            }
        }

        // Two platforms that emit the same constraint labels become two
        // identical `select()` arms. A (os, cpu, libc) duplicate is already
        // reported above, so only pairs with distinct triples land here.
        let labelled: Vec<_> = self
            .platforms
            .iter()
            .map(|(name, p)| (name, p, constraint_labels(p, &self.platforms)))
            .collect();
        // Buck sees a set of constraints, so order does not distinguish.
        let as_set = |labels: &[String]| labels.iter().cloned().collect::<BTreeSet<_>>();
        for (i, (first, first_p, first_labels)) in labelled.iter().enumerate() {
            for (second, second_p, second_labels) in &labelled[i + 1..] {
                let same_triple = (first_p.os, first_p.cpu, first_p.libc)
                    == (second_p.os, second_p.cpu, second_p.libc);
                if !same_triple && as_set(first_labels) == as_set(second_labels) {
                    errors.push(ConfigError::IndistinguishablePlatforms {
                        first: (*first).clone(),
                        second: (*second).clone(),
                        labels: first_labels.clone(),
                    });
                }
            }
        }

        // Registries are fetched over the network at S3, so a `file://` or
        // `ftp://` registry would turn a config value into an arbitrary-path
        // read or an unvetted transport (spec §4.7).
        for (key, url) in std::iter::once(("default".to_string(), &self.registry.default)).chain(
            self.registry
                .scopes
                .iter()
                .map(|(scope, url)| (scope.clone(), url)),
        ) {
            if !matches!(url.scheme(), "http" | "https") {
                errors.push(ConfigError::BadRegistryUrl {
                    key,
                    url: url.to_string(),
                });
            }
        }

        for scope in self.registry.scopes.keys() {
            if !scope.starts_with('@') {
                errors.push(ConfigError::BadRegistryScope {
                    scope: scope.clone(),
                });
            }
        }

        for name in &self.scripts.allow {
            if !is_script_allow_name(name) {
                errors.push(ConfigError::BadPackageName { name: name.clone() });
            }
        }

        if !is_buck_label(&self.buck.node_toolchain) {
            errors.push(ConfigError::BadToolchainLabel {
                label: self.buck.node_toolchain.clone(),
            });
        }

        if let Some(label) = &self.buck.toolchain_bzl
            && !is_bzl_label(label)
        {
            errors.push(ConfigError::BadToolchainBzl {
                label: label.clone(),
            });
        }

        for (importer, label) in &self.workspace.targets {
            if !is_buck_label(label) {
                errors.push(ConfigError::BadWorkspaceTarget {
                    importer: importer.clone(),
                    label: label.clone(),
                });
            }
        }

        let name = &self.workspace.package_target;
        if name.is_empty() || name.contains(['/', ':']) || name.contains(char::is_whitespace) {
            errors.push(ConfigError::BadWorkspacePackageTarget { name: name.clone() });
        }

        match (&self.fixups.registry, &self.fixups.registry_rev) {
            (FixupRegistry::File(_), Some(_)) => {
                errors.push(ConfigError::RegistryRevWithFileRegistry);
            }
            (FixupRegistry::File(_), None) => {
                warnings.push(ConfigWarning::UnpinnedLocalFixupRegistry);
            }
            (FixupRegistry::Github { .. }, None) => {
                warnings.push(ConfigWarning::UnpinnedFixupRegistry);
            }
            (FixupRegistry::Github { .. }, Some(rev)) if !is_commit_hash(rev) => {
                errors.push(ConfigError::BadRegistryRev { value: rev.clone() });
            }
            _ => {}
        }

        (errors, warnings)
    }
}

/// Whether `s` is a full commit hash: exactly 40 lowercase hex characters.
pub fn is_commit_hash(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Prove the directory is writable *without* creating it — `config check` is
/// specified as side-effect free (spec §4), so it must not materialize
/// `third_party_dir` merely by validating.
///
/// If the directory exists, probe it directly. If it does not, probe the
/// nearest existing ancestor instead: that is what determines whether `pudu
/// init` or `pudu buckify` could create it later.
///
/// M7: the ascent is bounded — it stops at `base_dir`, and never reaches the
/// filesystem root, so a `third_party_dir` whose ancestors do not exist
/// reports that instead of probing `/`. The probe file is created by
/// `tempfile`, since a fixed name lets two concurrent `pudu config check`
/// runs in one directory delete each other's probe and report a spurious
/// failure.
fn check_writable(dir: &Path, base_dir: &Path) -> std::io::Result<()> {
    let mut target = dir;
    while !target.exists() {
        if target == base_dir {
            break;
        }
        match target.parent() {
            // `p.parent().is_some()` is false only for the filesystem root:
            // whether `/` is writable says nothing about `third_party_dir`.
            Some(p) if p.parent().is_some() => target = p,
            _ => break,
        }
    }
    tempfile::Builder::new()
        .prefix(".pudu-write-probe")
        .tempfile_in(target)
        .map(|_| ())
}

/// The directory of `base_dir` relative to the nearest `.buckconfig` at or
/// above it; empty when there is none, or when it is in `base_dir` itself.
///
/// A relative `base_dir` cannot be walked above its first component, so it
/// is made absolute first; a failure to do that means no prefix.
pub(crate) fn detect_package_prefix(base_dir: &Path) -> PathBuf {
    let Ok(base) = std::path::absolute(base_dir) else {
        return PathBuf::new();
    };
    base.ancestors()
        .find(|dir| dir.join(".buckconfig").is_file())
        .and_then(|cell_root| base.strip_prefix(cell_root).ok())
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

/// `package_prefix` as the leading part of a label path. Empty is legal and
/// means none; anything else obeys the rules `third_party_dir` does.
pub(crate) fn package_prefix_label(prefix: &Path) -> std::result::Result<String, String> {
    if prefix.as_os_str().is_empty() {
        return Ok(String::new());
    }
    third_party_dir_label(prefix)
}

/// The path part of every label pudu emits for its own package:
/// `<package_prefix>/<third_party_dir>`, or `third_party_dir` alone.
pub(crate) fn package_label(
    package_prefix: &Path,
    third_party_dir: &Path,
) -> std::result::Result<String, LabelError> {
    let prefix = package_prefix_label(package_prefix).map_err(LabelError::Prefix)?;
    let dir = third_party_dir_label(third_party_dir).map_err(LabelError::ThirdPartyDir)?;
    Ok(if prefix.is_empty() {
        dir
    } else {
        format!("{prefix}/{dir}")
    })
}

/// Which part of a label was unusable, with the reason.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LabelError {
    Prefix(String),
    ThirdPartyDir(String),
    /// A workspace package whose default label path, `<package_prefix>/
    /// <lockfile dir>/<importer>` as written in `path`, is absolute or
    /// climbs above the cell root.
    WorkspaceOutsideCell {
        importer: String,
        path: String,
    },
}

/// `third_party_dir` as a Buck label path, or the reason it cannot be one.
///
/// A Buck label is a normalized path relative to the cell root: not
/// absolute, non-empty, and with every component an ordinary name — no `.`,
/// no `..`, and no empty component (what a leading, trailing or doubled `/`
/// produces). `is_absolute()` alone catches only one of these; the others
/// still produce a path buck2's parser rejects (`./third-party/js`,
/// `third-party/js/`, `../shared/tp`), just later and with a worse error.
///
/// This lives here, not in `buck`, because `third_party_dir` is a config
/// field: its legality is a question `Config::validate` should be able to
/// answer before any file is written, and `buck` already depends on `config`
/// types (not the reverse) — `buck::generate` calls this function, not the
/// other way around, and keeps its own check as defense in depth against a
/// caller that skipped validation (`load_lenient` exists alongside
/// `load_validated`).
pub(crate) fn third_party_dir_label(path: &Path) -> std::result::Result<String, String> {
    if path.as_os_str().is_empty() {
        return Err("is empty".to_string());
    }
    if path.is_absolute() {
        return Err("is an absolute path".to_string());
    }

    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => return Err("contains a `.` component".to_string()),
            Component::ParentDir => return Err("contains a `..` component".to_string()),
            Component::RootDir | Component::Prefix(_) => {
                return Err("is an absolute path".to_string());
            }
        }
    }
    if parts.is_empty() {
        return Err("is empty".to_string());
    }

    // Buck labels are slash-separated regardless of host separator.
    let normalized = parts.join("/");
    let raw = path.to_string_lossy().replace('\\', "/");
    if raw != normalized {
        return Err("is not a normalized path (a leading, trailing or doubled `/`)".to_string());
    }
    Ok(normalized)
}

/// A Buck target label: `cell//path:target` or `//path:target`, with no
/// whitespace and no empty, `.` or `..` path segment.
pub(crate) fn is_buck_label(s: &str) -> bool {
    let Some((_cell, rest)) = s.split_once("//") else {
        return false;
    };
    let Some((path, target)) = rest.split_once(':') else {
        return false;
    };
    !s.contains(char::is_whitespace)
        && !target.is_empty()
        && !target.contains(':')
        && (path.is_empty() || path.split('/').all(|seg| !matches!(seg, "" | "." | "..")))
}

/// A Buck visibility entry: `PUBLIC`, or a target pattern `[cell]//pkg:name`,
/// `[cell]//pkg/...` or `[cell]//pkg:`.
pub(crate) fn is_visibility_pattern(s: &str) -> bool {
    if s == "PUBLIC" {
        return true;
    }
    let Some((cell, rest)) = s.split_once("//") else {
        return false;
    };
    let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    if !cell.chars().all(word) {
        return false;
    }
    let path_char = |c: char| word(c) || matches!(c, '/' | '@' | '+');
    match rest.rsplit_once(':') {
        Some((path, target)) => {
            path.chars().all(path_char) && target.chars().all(|c| path_char(c) && c != '/')
        }
        None => {
            let path = rest.strip_suffix("...").unwrap_or("");
            rest.ends_with("...")
                && (path.is_empty() || path.ends_with('/'))
                && path.chars().all(path_char)
        }
    }
}

/// A label a `load()` can name: a Buck label whose target is a `.bzl` file.
pub(crate) fn is_bzl_label(s: &str) -> bool {
    is_buck_label(s) && s.ends_with(".bzl") && !s.ends_with(":.bzl")
}

/// npm package naming rules, restricted to what pudu needs: lowercase, no
/// spaces, optional `@scope/` prefix, and the URL-safe character set.
fn is_npm_package_name(s: &str) -> bool {
    fn segment_ok(seg: &str) -> bool {
        !seg.is_empty()
            && seg.len() <= 214
            && !seg.starts_with('.')
            && !seg.starts_with('_')
            && seg
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-._~".contains(c))
    }
    match s.strip_prefix('@') {
        Some(rest) => match rest.split_once('/') {
            Some((scope, name)) => segment_ok(scope) && segment_ok(name),
            None => false,
        },
        None => segment_ok(s),
    }
}

/// A name `[scripts] allow` accepts: any name a lockfile key can carry. Legacy
/// npm packages (`JSONStream`) have uppercase letters, which the lowercase
/// rule of [`is_npm_package_name`] would reject after the gate printed them.
pub(crate) fn is_script_allow_name(s: &str) -> bool {
    is_npm_package_name(&s.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    #[test]
    fn visibility_patterns() {
        use super::is_visibility_pattern as ok;
        for good in [
            "PUBLIC",
            "//app:lib",
            "//app/...",
            "//...",
            "//app:",
            "root//app/sub:t",
            "root//app/...",
        ] {
            assert!(ok(good), "{good}");
        }
        for bad in [
            "",
            "public",
            "app:lib",
            "//app",
            "//app lib:t",
            "//app...",
            "//a:b/c",
        ] {
            assert!(!ok(bad), "{bad}");
        }
    }

    use super::*;
    use std::path::Path;

    const GOOD: &str = r#"
lockfile_path   = "pnpm-lock.yaml"
third_party_dir = "third-party/js"

[platforms.linux-x64-gnu]
os   = "linux"
cpu  = "x64"
libc = "glibc"

[platforms.darwin-arm64]
os  = "darwin"
cpu = "arm64"

[registry]
default  = "https://registry.npmjs.org"
"@myorg" = "https://npm.example.com"

[fixups]
registry = "none"

[scripts]
allow = ["sharp"]

[buck]
file_name = "BUCK"
"#;

    #[test]
    fn parses_a_full_config() {
        let c = Config::from_str(GOOD, Path::new("pudu.toml")).unwrap();
        assert_eq!(c.platforms.len(), 2);
        assert_eq!(c.platforms["linux-x64-gnu"].os, Os::Linux);
        assert_eq!(c.platforms["linux-x64-gnu"].libc, Some(Libc::Glibc));
        assert_eq!(c.platforms["darwin-arm64"].libc, None);
        assert_eq!(
            c.registry.scopes["@myorg"].as_str(),
            "https://npm.example.com/"
        );
        assert_eq!(c.fixups.registry, FixupRegistry::None);
        assert!(c.scripts.allow.contains("sharp"));
    }

    #[test]
    fn applies_documented_defaults() {
        let c = Config::from_str(
            "lockfile_path = \"pnpm-lock.yaml\"\n[platforms.darwin-arm64]\nos = \"darwin\"\ncpu = \"arm64\"\n",
            Path::new("pudu.toml"),
        )
        .unwrap();
        assert_eq!(c.third_party_dir, PathBuf::from("third-party/js"));
        assert_eq!(c.buck.file_name, "BUCK");
        assert_eq!(c.buck.node_toolchain, "toolchains//:node");
        assert!(c.fixups.allow_local_overrides);
        assert_eq!(c.registry.default.as_str(), "https://registry.npmjs.org/");
    }

    #[test]
    fn applies_field_level_defaults_when_tables_are_partial() {
        // Every table is present but only partially populated, so the
        // field-level `#[serde(default = ...)]` attributes on RawRegistry,
        // RawBuck, and RawFixups fire (not just the struct-level `Default`
        // impls used when a whole table is omitted).
        let c = Config::from_str(
            r#"
lockfile_path = "x"
[platforms.p]
os = "linux"
cpu = "x64"

[registry]
"@myorg" = "https://npm.example.com"

[buck]
file_name = "CUSTOM_BUCK"

[fixups]
registry_rev = "deadbeef"
"#,
            Path::new("pudu.toml"),
        )
        .unwrap();

        assert_eq!(c.registry.default.as_str(), "https://registry.npmjs.org/");
        assert_eq!(c.buck.file_name, "CUSTOM_BUCK");
        assert_eq!(c.buck.node_toolchain, "toolchains//:node");
        assert_eq!(c.fixups.registry, FixupRegistry::None);
        assert!(c.fixups.allow_local_overrides);
    }

    #[test]
    fn hoisting_is_on_by_default() {
        let c = Config::from_str(
            "lockfile_path = \"x\"\n[platforms.p]\nos=\"linux\"\ncpu=\"x64\"\n",
            Path::new("pudu.toml"),
        )
        .unwrap();
        assert!(c.store.hoist);
    }

    #[test]
    fn explicit_store_hoist_false_is_honored() {
        let c = Config::from_str(
            "lockfile_path = \"x\"\n[platforms.p]\nos=\"linux\"\ncpu=\"x64\"\n[store]\nhoist = false\n",
            Path::new("pudu.toml"),
        )
        .unwrap();
        assert!(!c.store.hoist);
    }

    #[test]
    fn rejects_unknown_store_key() {
        let err = Config::from_str(
            "lockfile_path = \"x\"\n[platforms.p]\nos=\"linux\"\ncpu=\"x64\"\n[store]\nhoisting = false\n",
            Path::new("pudu.toml"),
        )
        .unwrap_err();
        let msg = crate::error::full_message(&err);
        assert!(msg.contains("hoisting"), "{msg}");
    }

    #[test]
    fn explicit_allow_local_overrides_false_is_honored() {
        let c = Config::from_str(
            "lockfile_path = \"x\"\n[platforms.p]\nos=\"linux\"\ncpu=\"x64\"\n[fixups]\nallow_local_overrides = false\n",
            Path::new("pudu.toml"),
        )
        .unwrap();
        assert!(!c.fixups.allow_local_overrides);
    }

    #[test]
    fn rejects_unknown_top_level_key() {
        let err = Config::from_str(
            "lockfile_path = \"x\"\nwidgets = 3\n[platforms.p]\nos=\"linux\"\ncpu=\"x64\"\n",
            Path::new("pudu.toml"),
        )
        .unwrap_err();
        let msg = crate::error::full_message(&err);
        assert!(msg.contains("widgets"), "{msg}");
    }

    #[test]
    fn parse_error_names_the_file() {
        let err = Config::from_str("lockfile_path = \n", Path::new("/repo/pudu.toml")).unwrap_err();
        assert!(err.to_string().contains("/repo/pudu.toml"));
    }

    #[test]
    fn fixup_registry_forms() {
        for (input, want) in [
            ("none", FixupRegistry::None),
            (
                "file:///tmp/reg",
                FixupRegistry::File(PathBuf::from("/tmp/reg")),
            ),
            (
                "github.com/owner/repo",
                FixupRegistry::Github {
                    owner: "owner".into(),
                    repo: "repo".into(),
                },
            ),
        ] {
            let text = format!(
                "lockfile_path=\"x\"\n[platforms.p]\nos=\"linux\"\ncpu=\"x64\"\n[fixups]\nregistry=\"{input}\"\n"
            );
            let c = Config::from_str(&text, Path::new("pudu.toml")).unwrap();
            assert_eq!(c.fixups.registry, want, "for input {input}");
        }
    }

    #[test]
    fn rejects_unrecognized_fixup_registry() {
        let text = "lockfile_path=\"x\"\n[platforms.p]\nos=\"linux\"\ncpu=\"x64\"\n[fixups]\nregistry=\"gitlab.com/a/b\"\n";
        let err = Config::from_str(text, Path::new("pudu.toml")).unwrap_err();
        assert!(matches!(err, ConfigError::BadFixupRegistry { .. }));
    }

    #[test]
    fn rejects_malformed_github_fixup_registry_forms() {
        // These all reach the `github.com/` prefix branch and must fail the
        // (Some, Some, None) arity/non-empty-segment match, not just the
        // prefix check.
        for input in [
            "github.com/a/b/c", // too many segments
            "github.com/a",     // too few segments
            "github.com/",      // empty owner and repo
            "github.com/a/",    // empty repo
        ] {
            let text = format!(
                "lockfile_path=\"x\"\n[platforms.p]\nos=\"linux\"\ncpu=\"x64\"\n[fixups]\nregistry=\"{input}\"\n"
            );
            let err = Config::from_str(&text, Path::new("pudu.toml")).unwrap_err();
            assert!(
                matches!(err, ConfigError::BadFixupRegistry { .. }),
                "for input {input}"
            );
        }
    }

    use std::fs;

    fn cfg(text: &str) -> Config {
        Config::from_str(text, Path::new("pudu.toml")).unwrap()
    }

    fn tempdir_with_lockfile() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
        d
    }

    #[test]
    fn accepts_a_valid_config() {
        let d = tempdir_with_lockfile();
        let (errors, _) = cfg(GOOD).validate(d.path());
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn rejects_libc_on_darwin() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.darwin-arm64]\nos=\"darwin\"\ncpu=\"arm64\"\nlibc=\"glibc\"\n",
        );
        let (errors, _) = c.validate(d.path());
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, ConfigError::LibcOnNonLinux { .. })),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_windows_platform() {
        let d = tempdir_with_lockfile();
        let c =
            cfg("lockfile_path=\"pnpm-lock.yaml\"\n[platforms.win]\nos=\"win32\"\ncpu=\"x64\"\n");
        let (errors, _) = c.validate(d.path());
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, ConfigError::WindowsUnsupported { .. })),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_duplicate_platform_triples() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\nlibc=\"glibc\"\n[platforms.b]\nos=\"linux\"\ncpu=\"x64\"\nlibc=\"glibc\"\n",
        );
        let (errors, _) = c.validate(d.path());
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, ConfigError::DuplicatePlatform { .. })),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_bad_constraint_label() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\nconstraints=[\"not-a-label\"]\n",
        );
        let (errors, _) = c.validate(d.path());
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, ConfigError::BadConstraintLabel { .. })),
            "{errors:?}"
        );
    }

    #[test]
    fn rejects_scope_without_at_sign() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[registry]\nmyorg=\"https://x.example.com\"\n",
        );
        let (errors, _) = c.validate(d.path());
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, ConfigError::BadRegistryScope { .. })),
            "{errors:?}"
        );
    }

    #[test]
    fn a_mistyped_registry_key_says_what_a_key_may_be() {
        use miette::Diagnostic;
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[registry]\ndefualt=\"https://x.example.com\"\n",
        );
        let (errors, _) = c.validate(d.path());
        let error = errors
            .iter()
            .find(|e| matches!(e, ConfigError::BadRegistryScope { .. }))
            .expect("the mistyped key is reported");
        assert_eq!(
            error.to_string(),
            "`[registry]` key `defualt` is neither `default` nor a scope starting with `@`"
        );
        assert_eq!(
            error.help().map(|h| h.to_string()).as_deref(),
            Some("a `[registry]` key is `default` or an npm scope such as `@myorg`")
        );
    }

    #[test]
    fn a_registry_with_default_and_scopes_loads() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[registry]\ndefault=\"https://registry.npmjs.org\"\n\"@myorg\"=\"https://x.example.com\"\n",
        );
        let (errors, _) = c.validate(d.path());
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn buck_labels_in_use_today_pass() {
        for good in [
            "//a:b",
            "cell//a/b:c",
            "//:root",
            "//a:b.c-d_e",
            "@cell//a:b",
        ] {
            assert!(is_buck_label(good), "{good}");
        }
    }

    #[test]
    fn malformed_buck_labels_are_refused() {
        for bad in [
            "//a b:c",
            "//a:b c",
            "//a:b:c",
            "//a/../b:c",
            "//a/./b:c",
            "//a//b:c",
            "//a/:c",
            "//a:",
            "a:b",
        ] {
            assert!(!is_buck_label(bad), "{bad}");
        }
    }

    /// I2: spec §4.7 requires absolute http(s) registry URLs. `file://`
    /// would make a blessed config an arbitrary-path read once S3 starts
    /// fetching tarballs from it.
    #[test]
    fn rejects_non_http_registry_urls() {
        let d = tempdir_with_lockfile();
        for url in [
            "ftp://evil.example.com",
            "file:///etc/passwd",
            "data:text/plain,x",
        ] {
            let c = cfg(&format!(
                "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[registry]\ndefault=\"{url}\"\n"
            ));
            let (errors, _) = c.validate(d.path());
            assert!(
                errors.iter().any(|e| matches!(
                    e,
                    ConfigError::BadRegistryUrl { key, .. } if key == "default"
                )),
                "must reject {url}: {errors:?}"
            );
        }
    }

    #[test]
    fn rejects_non_http_scope_registry_and_names_the_scope() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[registry]\n\"@myorg\"=\"file:///etc/passwd\"\n",
        );
        let (errors, _) = c.validate(d.path());
        assert!(
            errors.iter().any(|e| matches!(
                e,
                ConfigError::BadRegistryUrl { key, .. } if key == "@myorg"
            )),
            "{errors:?}"
        );
    }

    #[test]
    fn accepts_http_and_https_registries() {
        let d = tempdir_with_lockfile();
        for url in ["http://npm.internal:4873", "https://npm.example.com/path"] {
            let c = cfg(&format!(
                "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\nlibc=\"glibc\"\n[platforms.b]\nos=\"darwin\"\ncpu=\"arm64\"\n[registry]\ndefault=\"{url}\"\n"
            ));
            let (errors, _) = c.validate(d.path());
            assert!(errors.is_empty(), "for {url}: {errors:?}");
        }
    }

    /// TD-S0-03: a `file://` fixup registry with an empty or relative path
    /// resolves against whatever directory pudu happens to run in.
    #[test]
    fn rejects_empty_or_relative_file_fixup_registry() {
        for input in ["file://", "file://relative/path", "file://./reg"] {
            let text = format!(
                "lockfile_path=\"x\"\n[platforms.p]\nos=\"linux\"\ncpu=\"x64\"\n[fixups]\nregistry=\"{input}\"\n"
            );
            let err = Config::from_str(&text, Path::new("pudu.toml")).unwrap_err();
            assert!(
                matches!(err, ConfigError::BadFixupRegistryPath { .. }),
                "for input {input}: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_bad_package_name_in_allow() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[scripts]\nallow=[\"Not A Package\"]\n",
        );
        let (errors, _) = c.validate(d.path());
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, ConfigError::BadPackageName { .. })),
            "{errors:?}"
        );
    }

    #[test]
    fn accepts_a_mixed_case_name_in_allow() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[scripts]\nallow=[\"JSONStream\"]\n",
        );
        let (errors, _) = c.validate(d.path());
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn rejects_missing_lockfile() {
        let d = tempfile::tempdir().unwrap();
        let (errors, _) = cfg(GOOD).validate(d.path());
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, ConfigError::LockfileNotFound { .. })),
            "{errors:?}"
        );
    }

    #[test]
    fn no_platforms_names_the_file_and_table() {
        assert_eq!(
            ConfigError::NoPlatforms.to_string(),
            "`pudu.toml` has no `[platforms.<name>]` table"
        );
    }

    #[test]
    fn rejects_empty_platforms() {
        let d = tempdir_with_lockfile();
        let c = cfg("lockfile_path=\"pnpm-lock.yaml\"\n");
        let (errors, _) = c.validate(d.path());
        assert!(
            errors.iter().any(|e| matches!(e, ConfigError::NoPlatforms)),
            "{errors:?}"
        );
    }

    fn indistinguishable(errors: &[ConfigError]) -> Vec<(&str, &str)> {
        errors
            .iter()
            .filter_map(|e| match e {
                ConfigError::IndistinguishablePlatforms { first, second, .. } => {
                    Some((first.as_str(), second.as_str()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn two_platforms_with_identical_constraint_labels_are_rejected() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.linux-x64]\nos=\"linux\"\ncpu=\"x64\"\n[platforms.linux-x64-musl]\nos=\"linux\"\ncpu=\"x64\"\nlibc=\"musl\"\n",
        );
        let (errors, _) = c.validate(d.path());
        assert_eq!(
            indistinguishable(&errors),
            vec![("linux-x64", "linux-x64-musl")],
            "{errors:?}"
        );
        assert!(
            !errors
                .iter()
                .any(|e| matches!(e, ConfigError::DuplicatePlatform { .. })),
            "{errors:?}"
        );
    }

    #[test]
    fn a_gnu_and_musl_pair_that_both_declare_libc_is_accepted() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\nlibc=\"glibc\"\n[platforms.b]\nos=\"linux\"\ncpu=\"x64\"\nlibc=\"musl\"\n",
        );
        let (errors, _) = c.validate(d.path());
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn identical_constraints_overrides_are_rejected() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\nconstraints=[\"//p:one\"]\n[platforms.b]\nos=\"darwin\"\ncpu=\"arm64\"\nconstraints=[\"//p:one\"]\n",
        );
        let (errors, _) = c.validate(d.path());
        assert_eq!(indistinguishable(&errors), vec![("a", "b")], "{errors:?}");
    }

    #[test]
    fn reordered_identical_constraints_overrides_are_rejected() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\nconstraints=[\"//p:a\", \"//p:b\"]\n[platforms.b]\nos=\"darwin\"\ncpu=\"arm64\"\nconstraints=[\"//p:b\", \"//p:a\"]\n",
        );
        let (errors, _) = c.validate(d.path());
        assert_eq!(indistinguishable(&errors), vec![("a", "b")], "{errors:?}");
    }

    #[test]
    fn validate_does_not_create_third_party_dir() {
        // `pudu config check` is specified as side-effect free: validating
        // must not materialize `third_party_dir`. GOOD's third_party_dir is
        // "third-party/js", two nonexistent levels below the tempdir, which
        // exercises the multi-level ancestor walk in `check_writable`.
        let d = tempdir_with_lockfile();
        let tpd = d.path().join("third-party");
        assert!(!tpd.exists());
        let (errors, _) = cfg(GOOD).validate(d.path());
        assert!(errors.is_empty(), "{errors:?}");
        assert!(
            !tpd.exists(),
            "validate() must not create third_party_dir or its ancestors"
        );
        assert!(!tpd.join("js").exists());
    }

    /// TD-S4-03: `pudu config check` must reject every `third_party_dir`
    /// shape that can never produce a valid Buck label, not just leave that
    /// to `pudu buckify`. Mirrors the four cases `buck::normalized_label`
    /// rejects (now shared via `third_party_dir_label`).
    #[test]
    fn rejects_unusable_third_party_dir_shapes() {
        let d = tempdir_with_lockfile();
        for third_party_dir in [
            "/tmp/pudu-td-s4-03-absolute",
            "",
            ".",
            "..",
            "third-party/js/",
        ] {
            let c = cfg(&format!(
                "lockfile_path=\"pnpm-lock.yaml\"\nthird_party_dir=\"{third_party_dir}\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n"
            ));
            let (errors, _) = c.validate(d.path());
            assert!(
                errors
                    .iter()
                    .any(|e| matches!(e, ConfigError::UnusableThirdPartyDir { .. })),
                "third_party_dir {third_party_dir:?} should be rejected, got {errors:?}"
            );
        }
    }

    /// A normal, cell-relative `third_party_dir` must not trip the new
    /// check — this is the counterpart to
    /// `rejects_unusable_third_party_dir_shapes`, proving it is not
    /// over-broad.
    #[test]
    fn accepts_a_normalized_relative_third_party_dir() {
        let d = tempdir_with_lockfile();
        let (errors, _) = cfg(GOOD).validate(d.path());
        assert!(
            !errors
                .iter()
                .any(|e| matches!(e, ConfigError::UnusableThirdPartyDir { .. })),
            "{errors:?}"
        );
    }

    /// M7: the ancestor walk must stop before the filesystem root. Probing
    /// `/` reports whatever `/`'s permissions happen to be (EACCES for a
    /// normal user, success for root) rather than anything about
    /// `third_party_dir`, so the reported cause must be the missing
    /// directory itself.
    #[test]
    fn absolute_third_party_dir_with_no_existing_ancestor_reports_not_found() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\nthird_party_dir=\"/pudu-nonexistent-ancestor-test/js\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n",
        );
        let (errors, _) = c.validate(d.path());
        let found = errors.iter().find_map(|e| match e {
            ConfigError::ThirdPartyDirNotWritable { source, .. } => Some(source.kind()),
            _ => None,
        });
        assert_eq!(
            found,
            Some(std::io::ErrorKind::NotFound),
            "expected a NotFound cause, got {errors:?}"
        );
    }

    /// M7: a fixed probe filename lets concurrent `pudu config check` runs
    /// in one directory delete each other's probe, producing a spurious
    /// "not writable" failure.
    #[test]
    fn concurrent_validation_of_one_directory_does_not_race() {
        let d = tempdir_with_lockfile();
        let base = d.path().to_path_buf();
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let base = base.clone();
                std::thread::spawn(move || {
                    let c = cfg(GOOD);
                    for _ in 0..50 {
                        let (errors, _) = c.validate(&base);
                        assert!(errors.is_empty(), "spurious failure: {errors:?}");
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    }

    #[test]
    fn warns_on_single_platform_and_unpinned_registry() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[fixups]\nregistry=\"github.com/o/r\"\n",
        );
        let (errors, warnings) = c.validate(d.path());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            warnings,
            vec![
                ConfigWarning::SinglePlatform {
                    name: "a".to_string()
                },
                ConfigWarning::UnpinnedFixupRegistry,
            ]
        );
    }

    #[test]
    fn a_file_registry_warns_in_terms_of_a_local_directory() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[fixups]\nregistry=\"file:///r\"\n",
        );
        let (errors, warnings) = c.validate(d.path());
        assert!(errors.is_empty(), "{errors:?}");
        assert!(warnings.contains(&ConfigWarning::UnpinnedLocalFixupRegistry));
        assert!(!warnings.contains(&ConfigWarning::UnpinnedFixupRegistry));
        let w = ConfigWarning::UnpinnedLocalFixupRegistry;
        let text = format!(
            "{w} {:?}",
            miette::Diagnostic::help(&w).map(|h| h.to_string())
        );
        assert!(!text.contains("registry_rev"), "{text}");
        assert!(text.contains("local directory"), "{text}");
    }

    #[test]
    fn registry_rev_with_a_file_registry_is_an_error() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[fixups]\nregistry=\"file:///r\"\nregistry_rev=\"abc\"\n",
        );
        let (errors, warnings) = c.validate(d.path());
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, ConfigError::RegistryRevWithFileRegistry)),
            "{errors:?}"
        );
        assert!(!warnings.iter().any(|w| matches!(
            w,
            ConfigWarning::UnpinnedFixupRegistry | ConfigWarning::UnpinnedLocalFixupRegistry
        )));
        // A git registry takes a revision.
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[fixups]\nregistry=\"github.com/o/r\"\nregistry_rev=\"0123456789abcdef0123456789abcdef01234567\"\n",
        );
        assert!(c.validate(d.path()).0.is_empty());
    }

    fn github_rev_errors(rev: &str) -> Vec<ConfigError> {
        let d = tempdir_with_lockfile();
        let c = cfg(&format!(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[fixups]\nregistry=\"github.com/o/r\"\nregistry_rev=\"{rev}\"\n"
        ));
        c.validate(d.path()).0
    }

    #[test]
    fn a_github_registry_rev_must_be_a_full_lowercase_commit_hash() {
        for bad in [
            "v1.2",
            &"ABCDEF0123".repeat(4),
            &"a".repeat(39),
            &"a".repeat(41),
        ] {
            let errors = github_rev_errors(bad);
            assert!(
                matches!(&errors[..], [ConfigError::BadRegistryRev { value }] if value == bad),
                "{bad}: {errors:?}"
            );
        }
        assert!(github_rev_errors(&"ab01".repeat(10)).is_empty());
        assert!(is_commit_hash(&"0f".repeat(20)));
        assert!(!is_commit_hash(""));
    }

    #[test]
    fn registry_rev_is_ignored_with_no_registry() {
        let d = tempdir_with_lockfile();
        let c = cfg(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n[fixups]\nregistry=\"none\"\nregistry_rev=\"deadbeef\"\n",
        );
        assert!(c.validate(d.path()).0.is_empty());
    }

    #[test]
    fn the_unpinned_warning_and_bad_rev_help_name_fixups_update() {
        let w = ConfigWarning::UnpinnedFixupRegistry;
        let text = format!("{:?}", miette::Diagnostic::help(&w).map(|h| h.to_string()));
        assert!(text.contains("pudu fixups update"), "{text}");
        let e = ConfigError::BadRegistryRev {
            value: "v1.2".to_string(),
        };
        let text = format!("{:?}", miette::Diagnostic::help(&e).map(|h| h.to_string()));
        assert!(text.contains("pudu fixups update --rev v1.2"), "{text}");
    }

    // --- package_prefix ----------------------------------------------------

    #[test]
    fn package_prefix_is_empty_with_no_buckconfig_in_sight() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(detect_package_prefix(d.path()), PathBuf::new());
    }

    #[test]
    fn package_prefix_is_the_path_below_the_nearest_buckconfig() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(".buckconfig"), "").unwrap();
        let inner = d.path().join("a/b");
        std::fs::create_dir_all(inner.join("c")).unwrap();
        assert_eq!(detect_package_prefix(&inner), PathBuf::from("a/b"));

        // The nearest one wins: a nested cell is its own root.
        std::fs::write(inner.join(".buckconfig"), "").unwrap();
        assert_eq!(detect_package_prefix(&inner), PathBuf::new());
        assert_eq!(detect_package_prefix(&inner.join("c")), PathBuf::from("c"));
    }

    #[test]
    fn an_explicit_package_prefix_beats_detection_even_when_empty() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(".buckconfig"), "").unwrap();
        let inner = d.path().join("a");
        std::fs::create_dir_all(&inner).unwrap();

        assert_eq!(cfg(GOOD).package_prefix(&inner), PathBuf::from("a"));
        let explicit = format!("{GOOD}package_prefix = \"x/y\"\n");
        assert_eq!(cfg(&explicit).package_prefix(&inner), PathBuf::from("x/y"));
        let empty = format!("{GOOD}package_prefix = \"\"\n");
        assert_eq!(cfg(&empty).package_prefix(&inner), PathBuf::new());
    }

    #[test]
    fn an_unusable_package_prefix_is_a_validation_error() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("pnpm-lock.yaml"), "").unwrap();
        for bad in ["/abs", "../up", "./here", "trailing/"] {
            let c = cfg(&format!("{GOOD}package_prefix = \"{bad}\"\n"));
            let (errors, _) = c.validate(d.path());
            assert!(
                errors.iter().any(|e| matches!(
                    e,
                    ConfigError::UnusablePackagePrefix {
                        detected: false,
                        ..
                    }
                )),
                "{bad}: {errors:?}"
            );
        }
    }

    #[test]
    fn toolchain_bzl_must_name_a_bzl_file_by_label() {
        assert!(is_bzl_label("//build/node:toolchains.bzl"));
        assert!(is_bzl_label("toolchains//:node_dist.bzl"));
        assert!(is_bzl_label("@root//build:defs.bzl"));
        for bad in [
            "toolchains.bzl",
            ":toolchains.bzl",
            "//build/node:node",
            "//a:.bzl",
        ] {
            assert!(!is_bzl_label(bad), "{bad}");
        }
    }

    fn workspace_cfg(extra: &str) -> Config {
        cfg(&format!(
            "lockfile_path=\"pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n{extra}"
        ))
    }

    #[test]
    fn the_workspace_target_defaults_to_pkg_in_the_importers_package() {
        let c = workspace_cfg("");
        assert_eq!(
            c.workspace_target(Path::new(""), "packages/lib").unwrap(),
            "//packages/lib:pkg"
        );
    }

    #[test]
    fn the_root_importer_is_the_cell_root_package() {
        let c = workspace_cfg("");
        assert_eq!(c.workspace_target(Path::new(""), ".").unwrap(), "//:pkg");
    }

    #[test]
    fn a_package_prefix_and_a_lockfile_directory_lead_the_workspace_label() {
        let c =
            cfg("lockfile_path=\"js/pnpm-lock.yaml\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n");
        assert_eq!(
            c.workspace_target(Path::new("apps/web"), "packages/lib")
                .unwrap(),
            "//apps/web/js/packages/lib:pkg"
        );
        assert_eq!(
            c.workspace_target(Path::new("apps/web"), ".").unwrap(),
            "//apps/web/js:pkg"
        );
    }

    fn cfg_with_lockfile(lockfile_path: &str) -> Config {
        cfg(&format!(
            "lockfile_path=\"{lockfile_path}\"\n[platforms.a]\nos=\"linux\"\ncpu=\"x64\"\n"
        ))
    }

    #[test]
    fn a_lockfile_directory_that_climbs_is_normalized_into_the_label() {
        // `pudu.toml` in `tools/pudu/`, the lockfile at the cell root.
        let c = cfg_with_lockfile("../../pnpm-lock.yaml");
        assert_eq!(
            c.workspace_target(Path::new("tools/pudu"), "packages/lib")
                .unwrap(),
            "//packages/lib:pkg"
        );
        assert_eq!(
            c.workspace_target(Path::new("tools/pudu"), ".").unwrap(),
            "//:pkg"
        );
    }

    #[test]
    fn an_importer_above_the_lockfile_directory_is_normalized_into_the_label() {
        let c = cfg_with_lockfile("js/pnpm-lock.yaml");
        assert_eq!(
            c.workspace_target(Path::new(""), "../lib").unwrap(),
            "//lib:pkg"
        );
        assert_eq!(
            c.workspace_target(Path::new("apps/web"), "../../shared")
                .unwrap(),
            "//apps/shared:pkg"
        );
    }

    #[test]
    fn a_workspace_path_that_leaves_the_cell_has_no_default_label() {
        let outside = |importer: &str, path: &str| {
            Err(LabelError::WorkspaceOutsideCell {
                importer: importer.to_string(),
                path: path.to_string(),
            })
        };
        let c = workspace_cfg("");
        assert_eq!(
            c.workspace_target(Path::new(""), "../shared"),
            outside("../shared", "../shared")
        );
        // The lockfile's directory can leave the cell too, with or without
        // a prefix to climb through.
        let c = cfg_with_lockfile("../x/pnpm-lock.yaml");
        assert_eq!(
            c.workspace_target(Path::new(""), "packages/lib"),
            outside("packages/lib", "../x/packages/lib")
        );
        let c = cfg_with_lockfile("../../../pnpm-lock.yaml");
        assert_eq!(
            c.workspace_target(Path::new("tools/pudu"), "packages/lib"),
            outside("packages/lib", "tools/pudu/../../../packages/lib")
        );
        // Climbing out and back in is still out: the cell root's own name
        // is not pudu's to guess.
        let c = cfg_with_lockfile("js/pnpm-lock.yaml");
        assert_eq!(
            c.workspace_target(Path::new(""), "../../js/lib"),
            outside("../../js/lib", "js/../../js/lib")
        );
        // An explicit target needs no derivation, so it still stands.
        let c = workspace_cfg("[workspace.targets]\n\"../shared\" = \"//shared:pkg\"\n");
        assert_eq!(
            c.workspace_target(Path::new(""), "../shared").unwrap(),
            "//shared:pkg"
        );
    }

    #[test]
    fn an_absolute_lockfile_path_has_no_default_workspace_label() {
        let c = cfg_with_lockfile("/abs/repo/pnpm-lock.yaml");
        assert_eq!(
            c.workspace_target(Path::new(""), "packages/lib"),
            Err(LabelError::WorkspaceOutsideCell {
                importer: "packages/lib".to_string(),
                path: "/abs/repo/packages/lib".to_string(),
            })
        );
    }

    #[test]
    fn package_target_renames_the_default() {
        let c = workspace_cfg("[workspace]\npackage_target=\"files\"\n");
        assert_eq!(
            c.workspace_target(Path::new(""), "packages/lib").unwrap(),
            "//packages/lib:files"
        );
    }

    #[test]
    fn a_targets_entry_wins_verbatim() {
        let c =
            workspace_cfg("[workspace.targets]\n\"packages/lib\" = \"other//somewhere:thing\"\n");
        assert_eq!(
            c.workspace_target(Path::new("apps/web"), "packages/lib")
                .unwrap(),
            "other//somewhere:thing"
        );
        assert_eq!(
            c.workspace_target(Path::new(""), "packages/app").unwrap(),
            "//packages/app:pkg"
        );
    }

    #[test]
    fn a_targets_value_that_is_not_a_label_is_a_config_error() {
        let d = tempdir_with_lockfile();
        let c = workspace_cfg("[workspace.targets]\n\"packages/lib\" = \"packages/lib\"\n");
        let (errors, _) = c.validate(d.path());
        assert!(
            errors.iter().any(|e| matches!(e,
                ConfigError::BadWorkspaceTarget { importer, label }
                    if importer == "packages/lib" && label == "packages/lib")),
            "{errors:?}"
        );
    }

    #[test]
    fn an_unusable_package_target_name_is_a_config_error() {
        let d = tempdir_with_lockfile();
        for bad in ["", "a/b", "a:b", "a b"] {
            let c = workspace_cfg(&format!("[workspace]\npackage_target={bad:?}\n"));
            let (errors, _) = c.validate(d.path());
            assert!(
                errors
                    .iter()
                    .any(|e| matches!(e, ConfigError::BadWorkspacePackageTarget { .. })),
                "{bad:?}: {errors:?}"
            );
        }
    }
}
