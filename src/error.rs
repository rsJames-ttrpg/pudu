//! Error and warning types for pudu, plus the one place diagnostics are
//! rendered.
//!
//! Three layers, deliberately:
//!
//! * **Typed, per-module `thiserror` enums** ([`ConfigError`], [`DeriveError`])
//!   for library-internal failures, so tests assert on variants rather than
//!   message text (spec §6).
//! * **Typed warning enums** ([`ConfigWarning`], [`DeriveWarning`],
//!   [`InitWarning`]) alongside
//!   them, for the same reason — a warning is a diagnostic too, and
//!   `Vec<String>` forced its tests to grep prose.
//! * **[`anyhow`] at the CLI boundary**, with [`CliError`] carrying the cases
//!   whose exit code is not "something unexpected happened".
//!
//! Every message names a field or a file by path, and carries line/column
//! where the source position is known.
//!
//! All of these live in one module so `Display` conventions stay uniform and
//! [`render`] is the single implementation of "what a diagnostic looks like".

use std::fmt::Write as _;
use std::io::IsTerminal as _;
use std::path::PathBuf;

use miette::{Diagnostic, GraphicalReportHandler, GraphicalTheme};
use thiserror::Error;

pub type Result<T> = std::result::Result<T, ConfigError>;

// --- Exit codes -----------------------------------------------------------

/// Process exit codes (spec §6.1). CI scripts branch on these, so they are
/// part of the CLI contract.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum ExitCode {
    /// Success.
    Ok = 0,
    /// Internal or unexpected error — I/O failure, anything unclassified.
    Internal = 1,
    /// Usage error. Also clap's own code for a bad command line.
    Usage = 2,
    /// Input invalid: `pudu.toml` failed validation, or a file pudu reads
    /// (`pudu.toml`, `pnpm-lock.yaml`, a fixup file) is missing or malformed.
    InputInvalid = 3,
    /// The verb is registered but not implemented yet.
    Unimplemented = 4,
    /// `pudu vendor --check` found `packages.toml` out of date, or
    /// `pudu buckify --check` found a generated file out of date. Distinct
    /// from `InputInvalid` so CI can tell "regenerate by running pudu" from
    /// "your config is wrong" without parsing the message.
    Stale = 5,
}

impl ExitCode {
    pub fn as_i32(self) -> i32 {
        self as i32
    }
}

// --- CLI-level errors -----------------------------------------------------

/// CLI failures whose exit code is not [`ExitCode::Internal`].
///
/// Everything else reaching `main` is an `anyhow::Error` and exits 1; these
/// are the cases a CI script wants to tell apart.
#[derive(Debug, Error, Diagnostic)]
pub enum CliError {
    #[error("pudu {verb} is not implemented yet (planned for {stage})")]
    #[diagnostic(
        code(pudu::unimplemented),
        help("follow it at https://github.com/rsJames-ttrpg/pudu")
    )]
    Unimplemented { verb: String, stage: String },

    #[error("the fixup registry `{value}` has no `registry_rev` in pudu.toml")]
    #[diagnostic(
        code(pudu::fixups::registry_unpinned),
        help("run `pudu fixups update` to pin it to a commit")
    )]
    RegistryUnpinned { value: String },

    #[error("`pudu fixups update` needs a GitHub registry, but `[fixups] registry` is {}", describe_registry(.value))]
    #[diagnostic(
        code(pudu::fixups::update_needs_github),
        help("{}", update_help(.value))
    )]
    UpdateNeedsGithubRegistry { value: Option<String> },

    #[error("the snapshot was installed at commit {sha}, but pudu.toml could not be updated")]
    #[diagnostic(
        code(pudu::fixups::pin_write_failed),
        help("add `registry_rev = \"{sha}\"` to the `[fixups]` table of pudu.toml yourself")
    )]
    PinWriteFailed {
        sha: String,
        #[source]
        source: std::io::Error,
    },

    #[error("pudu.toml cannot take the pin: {reason}")]
    #[diagnostic(
        code(pudu::fixups::pin_unwritable),
        help(
            "add `registry_rev = \"{sha}\"` to the `[fixups]` table of pudu.toml yourself; nothing was changed"
        )
    )]
    PinUnwritable { sha: String, reason: String },

    #[error("{path} already exists; pass --force to overwrite")]
    #[diagnostic(code(pudu::init::config_exists))]
    ConfigExists { path: PathBuf },

    #[error("cannot read {path}")]
    #[diagnostic(
        code(pudu::config::unreadable),
        help("run `pudu init` to create one, or pass -C <path>")
    )]
    ConfigUnreadable {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{count} error(s) in pudu.toml")]
    #[diagnostic(code(pudu::config::invalid))]
    ConfigInvalid { count: usize },

    #[error("{count} error(s) in fixup files")]
    #[diagnostic(code(pudu::fixup::invalid))]
    FixupsInvalid { count: usize },

    #[error("the lockfile has no package named {name}")]
    #[diagnostic(
        code(pudu::fixup::no_such_package),
        help("workspace packages are not fixup targets")
    )]
    PackageNotInLockfile { name: String },

    #[error("cannot change directory to {path}")]
    #[diagnostic(
        code(pudu::usage::bad_directory),
        help("`-C` takes a path to an existing directory")
    )]
    BadDirectory {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

fn describe_registry(value: &Option<String>) -> String {
    match value {
        Some(v) => format!("`{v}`"),
        None => "`none`".to_string(),
    }
}

fn update_help(value: &Option<String>) -> &'static str {
    match value {
        Some(_) => {
            "a local registry is read directly by `pudu vendor`; point `registry` at `github.com/<owner>/<repo>` to pin commits"
        }
        None => "set `registry = \"github.com/<owner>/<repo>\"` under `[fixups]` in pudu.toml",
    }
}

impl CliError {
    /// Whether the subcommand already printed the detail, so `main` must not
    /// render this error a second time. `config check` prints one diagnostic
    /// per problem (or the JSON envelope); the summary that follows would be
    /// a third telling of the same news.
    pub fn already_reported(&self) -> bool {
        matches!(
            self,
            CliError::ConfigInvalid { .. } | CliError::FixupsInvalid { .. }
        )
    }

    pub fn exit_code(&self) -> ExitCode {
        match self {
            CliError::Unimplemented { .. } => ExitCode::Unimplemented,
            CliError::ConfigExists { .. } | CliError::BadDirectory { .. } => ExitCode::Usage,
            CliError::PinWriteFailed { .. } => ExitCode::Internal,
            CliError::ConfigUnreadable { .. }
            | CliError::UpdateNeedsGithubRegistry { .. }
            | CliError::ConfigInvalid { .. }
            | CliError::FixupsInvalid { .. }
            | CliError::RegistryUnpinned { .. }
            | CliError::PinUnwritable { .. }
            | CliError::PackageNotInLockfile { .. } => ExitCode::InputInvalid,
        }
    }
}

// --- Config errors --------------------------------------------------------

#[derive(Debug, Error, Diagnostic)]
pub enum ConfigError {
    #[error("failed to parse {path}")]
    #[diagnostic(code(pudu::config::parse))]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },

    #[error("platform `{platform}`: `libc` applies only to linux")]
    #[diagnostic(
        code(pudu::config::libc_on_non_linux),
        help("remove `libc`, or change `os` to \"linux\"")
    )]
    LibcOnNonLinux { platform: String },

    #[error("platform `{platform}`: windows is not supported in v1")]
    #[diagnostic(
        code(pudu::config::windows_unsupported),
        help("see the roadmap: Windows is a Phase 2 deliverable")
    )]
    WindowsUnsupported { platform: String },

    #[error("platforms `{first}` and `{second}` resolve to the same (os, cpu, libc)")]
    #[diagnostic(code(pudu::config::duplicate_platform))]
    DuplicatePlatform { first: String, second: String },

    #[error(
        "platforms `{first}` and `{second}` emit the same constraint labels ({}), so Buck cannot tell them apart",
        labels.join(", ")
    )]
    #[diagnostic(
        code(pudu::config::indistinguishable_platforms),
        help("declare `libc` on both platforms, or give them distinct `constraints`")
    )]
    IndistinguishablePlatforms {
        first: String,
        second: String,
        labels: Vec<String>,
    },

    #[error("platform `{platform}`: `{label}` is not a Buck target label")]
    #[diagnostic(
        code(pudu::config::bad_constraint_label),
        help("expected the form `cell//path:target`")
    )]
    BadConstraintLabel { platform: String, label: String },

    #[error("`[registry]` key `{scope}` is neither `default` nor a scope starting with `@`")]
    #[diagnostic(
        code(pudu::config::bad_registry_scope),
        help("a `[registry]` key is `default` or an npm scope such as `@myorg`")
    )]
    BadRegistryScope { scope: String },

    #[error("`[fixups].registry` value `{value}` is not recognized")]
    #[diagnostic(
        code(pudu::config::bad_fixup_registry),
        help("expected \"none\", \"file://<path>\", or \"github.com/<owner>/<repo>\"")
    )]
    BadFixupRegistry { value: String },

    #[error("registry `{key}` is `{url}`, which is not an http(s) URL")]
    #[diagnostic(
        code(pudu::config::bad_registry_url),
        help("registries are fetched over the network; use an absolute http:// or https:// URL")
    )]
    BadRegistryUrl { key: String, url: String },

    #[error("`[fixups].registry` value `{value}` has no absolute path after `file://`")]
    #[diagnostic(
        code(pudu::config::bad_fixup_registry_path),
        help("use `file:///absolute/path/to/registry`")
    )]
    BadFixupRegistryPath { value: String },

    #[error("`[scripts].allow` entry `{name}` is not a valid npm package name")]
    #[diagnostic(code(pudu::config::bad_package_name))]
    BadPackageName { name: String },

    #[error("`[buck].node_toolchain` value `{label}` is not a Buck target label")]
    #[diagnostic(code(pudu::config::bad_toolchain_label))]
    BadToolchainLabel { label: String },

    #[error("lockfile not found at {path}")]
    #[diagnostic(
        code(pudu::config::lockfile_not_found),
        help("edit `lockfile_path` in pudu.toml, then re-run `pudu config check`")
    )]
    LockfileNotFound { path: PathBuf },

    #[error("cannot read lockfile {path}")]
    #[diagnostic(
        code(pudu::config::lockfile_unreadable),
        help("the path is correct but the file could not be read; check its permissions")
    )]
    LockfileUnreadable {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("third-party directory {path} is not writable")]
    #[diagnostic(code(pudu::config::third_party_not_writable))]
    ThirdPartyDirNotWritable {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("`third_party_dir` value {path:?} {reason}, so it cannot be a Buck label")]
    #[diagnostic(
        code(pudu::config::unusable_third_party_dir),
        help(
            "use a normalized, cell-relative path, e.g. \"third-party/js\" — not absolute, and with no `.` or `..` component"
        )
    )]
    UnusableThirdPartyDir { path: PathBuf, reason: String },

    #[error("{} `package_prefix` {path:?} {reason}, so it cannot be part of a Buck label", if *detected { "the detected" } else { "`[buck]`" })]
    #[diagnostic(
        code(pudu::config::unusable_package_prefix),
        help(
            "set `[buck] package_prefix` in pudu.toml to the path from the Buck cell root to the directory holding pudu.toml — normalized, not absolute, no `.` or `..` component; \"\" when they are the same directory"
        )
    )]
    UnusablePackagePrefix {
        path: PathBuf,
        detected: bool,
        reason: String,
    },

    #[error("`[buck].toolchain_bzl` value `{label}` is not a label a `load()` can name")]
    #[diagnostic(
        code(pudu::config::bad_toolchain_bzl),
        help("name a `.bzl` file by label, e.g. \"//build/node:toolchains.bzl\"")
    )]
    BadToolchainBzl { label: String },

    #[error("`pudu.toml` has no `[platforms.<name>]` table")]
    #[diagnostic(
        code(pudu::config::no_platforms),
        help("add at least one `[platforms.<name>]` table")
    )]
    NoPlatforms,

    #[error("`[workspace.targets]` value `{label}` for importer `{importer}` is not a Buck label")]
    #[diagnostic(
        code(pudu::config::bad_workspace_target),
        help("name the target by full label, e.g. \"//packages/lib:pkg\"")
    )]
    BadWorkspaceTarget { importer: String, label: String },

    #[error("`[workspace].package_target` value {name:?} cannot be a target name")]
    #[diagnostic(
        code(pudu::config::bad_workspace_package_target),
        help("use a plain target name such as \"pkg\": not empty, with no `/`, `:` or whitespace")
    )]
    BadWorkspacePackageTarget { name: String },

    #[error("`[fixups].registry_rev` is set, but the registry is a `file://` directory")]
    #[diagnostic(
        code(pudu::config::registry_rev_with_file_registry),
        help(
            "a directory has no revisions: remove `registry_rev`, which applies to a git registry"
        )
    )]
    RegistryRevWithFileRegistry,

    #[error("`[fixups].registry_rev` is {value:?}, which is not a full commit hash")]
    #[diagnostic(
        code(pudu::config::bad_registry_rev),
        help(
            "a tag or branch can move; run `pudu fixups update --rev {value}` to pin the commit it names, or write the 40 lowercase hex characters"
        )
    )]
    BadRegistryRev { value: String },

    #[error("`[workspace.targets]` names `{importer}`, which is not an importer in the lockfile")]
    #[diagnostic(
        code(pudu::config::unknown_workspace_importer),
        help(
            "a `[workspace.targets]` key is an importer key from `pnpm-lock.yaml`, such as \"packages/lib\"; remove the entry or correct the key"
        )
    )]
    UnknownWorkspaceImporter { importer: String },
}

/// Non-fatal findings from [`crate::config::Config::validate`].
///
/// Typed rather than `Vec<String>` so tests assert on variants, and so S1–S4
/// can add warnings without anyone grepping prose.
#[derive(Debug, Clone, PartialEq, Eq, Error, Diagnostic)]
pub enum ConfigWarning {
    #[error(
        "only one platform is configured (`{name}`); generated rules will not vary by platform"
    )]
    #[diagnostic(
        severity(Warning),
        code(pudu::config::single_platform),
        help("add another `[platforms.<name>]` table if that was not intentional")
    )]
    SinglePlatform { name: String },

    #[error("`[fixups].registry` is set but `registry_rev` is not pinned")]
    #[diagnostic(
        severity(Warning),
        code(pudu::config::unpinned_fixup_registry),
        help("run `pudu fixups update` to pin the registry to its current commit")
    )]
    UnpinnedFixupRegistry,

    #[error("`[fixups].registry` is a local directory, read again by each `pudu vendor`")]
    #[diagnostic(
        severity(Warning),
        code(pudu::config::unpinned_local_fixup_registry),
        help(
            "a change in the directory is picked up by the next `pudu vendor`; `buckify` uses the committed snapshot under `community-fixups/`"
        )
    )]
    UnpinnedLocalFixupRegistry,
}

// --- Workspace errors ------------------------------------------------------

/// Problems in a fixup file (`fixups/<name>/fixups.toml`), each naming the
/// file. Built from [`crate::fixup::schema::FixupProblem`] by the loader.
#[derive(Debug, Error, Diagnostic)]
pub enum FixupError {
    #[error("cannot read fixup file {}", path.display())]
    #[diagnostic(code(pudu::fixup::unreadable))]
    Unreadable {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("cannot read fixup directory {}", path.display())]
    #[diagnostic(code(pudu::fixup::unreadable_dir))]
    UnreadableDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{} exists but is not a directory", path.display())]
    #[diagnostic(code(pudu::fixup::not_a_directory))]
    NotADirectory { path: PathBuf },

    #[error("fixup file {} is not valid TOML: {reason}", path.display())]
    #[diagnostic(code(pudu::fixup::syntax))]
    Syntax {
        path: PathBuf,
        reason: String,
        #[help]
        help: Option<String>,
    },

    #[error("fixup file {} has an unknown key `{key}`{}", path.display(), in_section(section))]
    #[diagnostic(
        code(pudu::fixup::unknown_key),
        help(
            "known keys: omit_deps, exclude_platforms, bin, overlay, visibility, labels, \
             replace_with, runtime_env, extra_deps"
        )
    )]
    UnknownKey {
        path: PathBuf,
        key: String,
        section: Option<String>,
    },

    #[error(
        "fixup file {}: `bin` name `{name}` cannot be addressed as a Buck2 sub-target",
        path.display()
    )]
    #[diagnostic(
        code(pudu::fixup::bad_bin_name),
        help("use letters, digits, `.`, `+`, `-` and `_`")
    )]
    BadBinName { path: PathBuf, name: String },

    #[error(
        "fixup file {}: `bin` entry `{name}` = \"{bin_path}\" must be a path inside the package",
        path.display()
    )]
    #[diagnostic(
        code(pudu::fixup::bad_bin_path),
        help(
            "a relative path such as `bin/cli.js`; no leading `/`, and `..` may not leave the package"
        )
    )]
    BadBinPath {
        path: PathBuf,
        name: String,
        bin_path: String,
    },

    #[error("fixup file {}: `visibility` must list at least one pattern", path.display())]
    #[diagnostic(
        code(pudu::fixup::empty_visibility),
        help("remove the key to keep the default")
    )]
    EmptyVisibility { path: PathBuf },

    #[error("fixup file {}: a string in `{key}` has a control character", path.display())]
    #[diagnostic(
        code(pudu::fixup::control_character),
        help("control characters, newlines included, are not allowed")
    )]
    ControlCharacter { path: PathBuf, key: String },

    #[error("fixup file {}: `{key}` is not supported yet", path.display())]
    #[diagnostic(code(pudu::fixup::not_supported_yet))]
    NotSupportedYet { path: PathBuf, key: String },

    #[error("fixup file {}: `{key}` is only allowed at the top level, not in a `cfg(...)` section", path.display())]
    #[diagnostic(code(pudu::fixup::top_level_only))]
    TopLevelOnly { path: PathBuf, key: String },

    #[error("community fixup file {}: `{key}` is not allowed in a community fixup", path.display())]
    #[diagnostic(
        code(pudu::fixup::community_forbidden),
        help("a community fixup cannot name a target or a platform in your repository")
    )]
    CommunityForbidden { path: PathBuf, key: String },

    #[error("community fixup file {}: `runtime_env` value of `{name}` contains `$(`, which a community fixup cannot hold", path.display())]
    #[diagnostic(
        code(pudu::fixup::community_forbidden),
        help(
            "`runtime_env` is allowed in a community fixup, but a `$(location ...)` value names a target in your repository; use a plain value"
        )
    )]
    CommunityEnvMacro { path: PathBuf, name: String },

    #[error("fixup registry {} has no `fixups` directory", path.display())]
    #[diagnostic(
        code(pudu::fixup::registry_empty),
        help("a registry holds `fixups/<package>/fixups.toml`")
    )]
    RegistryHasNoFixups { path: PathBuf },

    #[error("{} is a symbolic link, which a community fixup directory cannot hold", path.display())]
    #[diagnostic(code(pudu::fixup::registry_symlink))]
    SymlinkInRegistry { path: PathBuf },

    #[error("cannot copy {} into the community fixup snapshot", path.display())]
    #[diagnostic(code(pudu::fixup::snapshot_io))]
    SnapshotIo {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("the community fixup snapshot directory {} is not empty", path.display())]
    #[diagnostic(code(pudu::fixup::snapshot_dest_not_empty))]
    SnapshotDestNotEmpty { path: PathBuf },

    #[error(
        "fixup file {}: `replace_deps` is not supported; set `replace_with` in the fixup of the package to replace",
        path.display()
    )]
    #[diagnostic(code(pudu::fixup::replace_deps))]
    ReplaceDeps { path: PathBuf },

    #[error(
        "fixup file {}: `runtime_env` name `{name}` is not a valid environment variable name",
        path.display()
    )]
    #[diagnostic(
        code(pudu::fixup::bad_env_name),
        help("use letters, digits and `_`, not starting with a digit")
    )]
    BadEnvName { path: PathBuf, name: String },

    #[error(
        "fixup file {}: `runtime_env` value of `{name}` has `{text}`, which is not a supported macro",
        path.display()
    )]
    #[diagnostic(
        code(pudu::fixup::bad_env_value),
        help("only `$(location <label>)` is supported after `$(`")
    )]
    BadEnvValue {
        path: PathBuf,
        name: String,
        text: String,
    },

    #[error("fixup file {}: `runtime_env` cannot set `PATH`", path.display())]
    #[diagnostic(
        code(pudu::fixup::env_path),
        help("the tree's `.bin` directory and the toolchain's Node are put on `PATH` for you")
    )]
    EnvPath { path: PathBuf },

    #[error(
        "fixup file {}: `runtime_env` value of `{name}` contains `%PUDU_ROOT%`, which is reserved",
        path.display()
    )]
    #[diagnostic(
        code(pudu::fixup::env_reserved),
        help("pudu substitutes that text itself when it runs Node")
    )]
    EnvReserved { path: PathBuf, name: String },

    #[error("fixup file {}: `{key}` entry `{entry}` is not a Buck target label", path.display())]
    #[diagnostic(
        code(pudu::fixup::bad_label),
        help("use a single target such as `//pkg:name` or `cell//pkg:name`")
    )]
    BadLabel {
        path: PathBuf,
        key: String,
        entry: String,
    },

    #[error(
        "fixup file {}: {} for `{package}@{version}`",
        path.display(),
        replace_with_clause(fields)
    )]
    #[diagnostic(
        code(pudu::fixup::replace_with_conflict),
        help("those keys describe the generated package target, which `replace_with` removes")
    )]
    ReplaceWithConflict {
        path: PathBuf,
        package: String,
        version: String,
        /// The conflicting fields, each already in backticks.
        fields: Vec<String>,
    },

    #[error(
        "fixup file {} sets `replace_with` for `{package}@{version}`, but the community fixup {} \
         also sets {}",
        path.display(),
        community.display(),
        fields.join(" and ")
    )]
    #[diagnostic(
        code(pudu::fixup::replace_with_over_community),
        help("set replace_community = true in the local fixup")
    )]
    ReplaceWithOverCommunity {
        path: PathBuf,
        community: PathBuf,
        package: String,
        version: String,
        /// The fields the community layer adds, each already in backticks.
        fields: Vec<String>,
    },

    #[error(
        "fixup file {} is not allowed: `allow_local_overrides` is false and {} already fixes \
         `{package}`",
        path.display(),
        community.display()
    )]
    #[diagnostic(
        code(pudu::fixup::local_override_forbidden),
        help("remove the local fixup, or set `allow_local_overrides = true` in pudu.toml")
    )]
    LocalOverrideForbidden {
        path: PathBuf,
        community: PathBuf,
        package: String,
    },

    #[error(
        "{tree}, platform `{platform}`: `runtime_env` sets `{name}` to {first_value:?} for \
         `{first_package}` and to {second_value:?} for `{second_package}`{}",
        more_trees(*more)
    )]
    #[diagnostic(
        code(pudu::fixup::runtime_env_conflict),
        help(
            "both packages are in one node_modules tree, which has one environment; give them the same value"
        )
    )]
    RuntimeEnvConflict {
        /// `importer `x`` or ``importer `x` (production tree)``.
        tree: String,
        platform: String,
        name: String,
        first_package: String,
        first_value: String,
        second_package: String,
        second_value: String,
        /// How many trees after this one have the same conflict.
        more: usize,
    },

    #[error("fixup file {}: bad cfg predicate `{predicate}`: {reason}", path.display())]
    #[diagnostic(code(pudu::fixup::bad_predicate))]
    BadPredicate {
        path: PathBuf,
        predicate: String,
        reason: String,
    },

    #[error(
        "fixup file {}: `{field}` cannot be set under `cfg({predicate})`; \
         a package version is one target shared by every platform",
        path.display()
    )]
    #[diagnostic(
        code(pudu::fixup::platform_varying_field),
        help("only omit_deps and exclude_platforms may depend on target_*")
    )]
    PlatformVaryingField {
        path: PathBuf,
        field: String,
        predicate: String,
    },

    #[error(
        "fixup file {}: `exclude_platforms` names `{platform}`, which is not a configured platform",
        path.display()
    )]
    #[diagnostic(
        code(pudu::fixup::unknown_platform),
        help("configured platforms: {configured}")
    )]
    UnknownPlatform {
        path: PathBuf,
        platform: String,
        configured: String,
    },

    #[error("fixup file {}: `overlay` = \"{overlay}\" {reason}", path.display())]
    #[diagnostic(code(pudu::fixup::bad_overlay))]
    BadOverlay {
        path: PathBuf,
        overlay: String,
        reason: String,
    },

    #[error(
        "fixup file {}: `visibility` entry `{entry}` is not `PUBLIC` or a Buck target pattern",
        path.display()
    )]
    #[diagnostic(
        code(pudu::fixup::bad_visibility),
        help("use `PUBLIC`, `//pkg:name`, `//pkg/...` or `//pkg:`, with an optional cell prefix")
    )]
    BadVisibility { path: PathBuf, entry: String },

    #[error("fixup file {}: `{key}` must be {expected}", path.display())]
    #[diagnostic(code(pudu::fixup::wrong_type))]
    WrongType {
        path: PathBuf,
        key: String,
        expected: String,
    },
}

/// Findings about the fixup files that do not stop a run.
#[derive(Debug, Clone, PartialEq, Eq, Error, Diagnostic)]
pub enum FixupWarning {
    #[error("fixup file {} is for `{package}`, which the lockfile does not have", path.display())]
    #[diagnostic(severity(Warning), code(pudu::fixup::unused))]
    UnusedFixup { path: PathBuf, package: String },

    #[error("fixup directory {} has no fixups.toml, so it does nothing", dir.display())]
    #[diagnostic(severity(Warning), code(pudu::fixup::missing_file))]
    MissingFixupFile { dir: PathBuf },

    #[error(
        "{} is not read: a fixup file belongs at fixups/<package>/fixups.toml",
        path.display()
    )]
    #[diagnostic(severity(Warning), code(pudu::fixup::misplaced_file))]
    MisplacedFixupFile { path: PathBuf },

    #[error(
        "fixup file {}: `omit_deps` names `{dependency}`, which no version of `{package}` depends on",
        path.display()
    )]
    #[diagnostic(severity(Warning), code(pudu::fixup::omitted_dependency_absent))]
    OmittedDependencyAbsent {
        path: PathBuf,
        package: String,
        dependency: String,
    },

    #[error(
        "community fixup file {}: `omit_deps` names `{dependency}`, which no version of `{package}` depends on",
        path.display()
    )]
    #[diagnostic(
        severity(Warning),
        code(pudu::fixup::community_omitted_dependency_absent)
    )]
    CommunityOmittedDependencyAbsent {
        path: PathBuf,
        package: String,
        dependency: String,
    },

    #[error(
        "fixup file {}: `replace_community` is set, but there is no community fixup for `{package}`",
        path.display()
    )]
    #[diagnostic(severity(Warning), code(pudu::fixup::replace_community_unused))]
    ReplaceCommunityWithoutCommunity { path: PathBuf, package: String },
}

fn in_section(section: &Option<String>) -> String {
    section
        .as_ref()
        .map(|s| format!(" in the section `{s}`"))
        .unwrap_or_default()
}

impl FixupError {
    /// Rewrite every path the error names that lies under `from` so it lies
    /// under `to` instead; other paths are left as they are.
    pub fn remap_paths(&mut self, from: &std::path::Path, to: &std::path::Path) {
        let remap = |p: &mut PathBuf| {
            if let Ok(rest) = p.strip_prefix(from) {
                // `join("")` would add a trailing separator.
                *p = if rest.as_os_str().is_empty() {
                    to.to_path_buf()
                } else {
                    to.join(rest)
                };
            }
        };
        match self {
            Self::Unreadable { path, .. }
            | Self::UnreadableDir { path, .. }
            | Self::NotADirectory { path }
            | Self::Syntax { path, .. }
            | Self::UnknownKey { path, .. }
            | Self::BadBinName { path, .. }
            | Self::BadBinPath { path, .. }
            | Self::EmptyVisibility { path }
            | Self::ControlCharacter { path, .. }
            | Self::NotSupportedYet { path, .. }
            | Self::TopLevelOnly { path, .. }
            | Self::CommunityForbidden { path, .. }
            | Self::CommunityEnvMacro { path, .. }
            | Self::RegistryHasNoFixups { path }
            | Self::SymlinkInRegistry { path }
            | Self::SnapshotIo { path, .. }
            | Self::SnapshotDestNotEmpty { path }
            | Self::ReplaceDeps { path }
            | Self::BadEnvName { path, .. }
            | Self::BadEnvValue { path, .. }
            | Self::EnvPath { path }
            | Self::EnvReserved { path, .. }
            | Self::BadLabel { path, .. }
            | Self::ReplaceWithConflict { path, .. }
            | Self::BadPredicate { path, .. }
            | Self::PlatformVaryingField { path, .. }
            | Self::UnknownPlatform { path, .. }
            | Self::BadOverlay { path, .. }
            | Self::BadVisibility { path, .. }
            | Self::WrongType { path, .. } => remap(path),
            Self::ReplaceWithOverCommunity {
                path, community, ..
            }
            | Self::LocalOverrideForbidden {
                path, community, ..
            } => {
                remap(path);
                remap(community);
            }
            Self::RuntimeEnvConflict { .. } => {}
        }
    }

    /// Attach the file path to a path-less problem.
    pub fn from_problem(path: PathBuf, problem: crate::fixup::schema::FixupProblem) -> Self {
        use crate::fixup::schema::FixupProblem as P;
        match problem {
            P::Syntax {
                reason,
                quote_cfg_hint,
            } => Self::Syntax {
                path,
                reason,
                help: quote_cfg_hint.then(|| {
                    "a `cfg(...)` table name must be quoted: ['cfg(target_os = \"linux\")']"
                        .to_string()
                }),
            },
            P::UnknownKey { key, section } => Self::UnknownKey { path, key, section },
            P::BadBinName { name } => Self::BadBinName { path, name },
            P::BadBinPath {
                name,
                path: bin_path,
            } => Self::BadBinPath {
                path,
                name,
                bin_path,
            },
            P::EmptyVisibility => Self::EmptyVisibility { path },
            P::ControlCharacter { key } => Self::ControlCharacter { path, key },
            P::NotSupportedYet { key } => Self::NotSupportedYet { path, key },
            P::BadPredicate { predicate, reason } => Self::BadPredicate {
                path,
                predicate,
                reason,
            },
            P::PlatformVaryingField { field, predicate } => Self::PlatformVaryingField {
                path,
                field,
                predicate,
            },
            P::BadEnvName { name } => Self::BadEnvName { path, name },
            P::BadEnvValue { name, text } => Self::BadEnvValue { path, name, text },
            P::EnvPath => Self::EnvPath { path },
            P::EnvReserved { name } => Self::EnvReserved { path, name },
            P::ReplaceDeps => Self::ReplaceDeps { path },
            P::TopLevelOnly { key } => Self::TopLevelOnly { path, key },
            P::CommunityForbidden { key } => Self::CommunityForbidden { path, key },
            P::CommunityEnvMacro { name } => Self::CommunityEnvMacro { path, name },
            P::WrongType { key, expected } => Self::WrongType {
                path,
                key,
                expected: expected.to_string(),
            },
        }
    }
}

/// How the `replace_with` conflict message names the clashing fields.
fn replace_with_clause(fields: &[String]) -> String {
    match fields {
        [one] => format!("`replace_with` and {one} are both in force"),
        [init @ .., last] => format!(
            "`replace_with` is in force together with {} and {last}",
            init.join(", ")
        ),
        [] => "`replace_with` is in force".to_string(),
    }
}

/// Failures reading a workspace package's `package.json`, and folding a
/// link-form workspace dependency into a consumer's graph.
#[derive(Debug, Error, Diagnostic)]
pub enum WorkspaceError {
    #[error("cannot read workspace package manifest {}", path.display())]
    #[diagnostic(
        code(pudu::workspace::manifest_unreadable),
        help("every importer in the lockfile needs a `package.json` in its directory")
    )]
    ManifestUnreadable {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("workspace package manifest {} is invalid: {reason}", path.display())]
    #[diagnostic(
        code(pudu::workspace::manifest_invalid),
        help("a workspace package's `package.json` must be a JSON object with a `name`")
    )]
    ManifestInvalid { path: PathBuf, reason: String },

    #[error(
        "`{consumer}` provides `{peer}` at {consumer_version}, but its workspace dependency \
         `{package}` also reaches `{peer}` at {package_version}"
    )]
    #[diagnostic(
        code(pudu::workspace::peer_disagreement),
        help(
            "the tree would hold both versions of the peer. Either make the two versions \
             agree, or set `injectWorkspacePackages: true` in `pnpm-workspace.yaml` and run \
             `pnpm install` again"
        )
    )]
    PeerDisagreement {
        consumer: String,
        package: String,
        peer: String,
        consumer_version: String,
        package_version: String,
    },

    #[error(
        "in the tree of `{importer}`, the workspace package `{package}` would get its peer \
         `{peer}` from more than one place: {}",
        shown_providers(.providers)
    )]
    #[diagnostic(
        code(pudu::workspace::peer_providers_disagree),
        help(
            "pudu places one copy of a workspace package in a tree, so each of its peers can \
             have one version there. Either make the versions agree, or set \
             `injectWorkspacePackages: true` in `pnpm-workspace.yaml` and run `pnpm install` \
             again"
        )
    )]
    PeerProvidersDisagree {
        /// The tree's importer.
        importer: String,
        package: String,
        peer: String,
        /// `(importer that provides it, version)`, one per version.
        providers: Vec<(String, String)>,
    },

    #[error("no `package.json` was read for the workspace package `{importer}`")]
    #[diagnostic(
        code(pudu::workspace::missing_manifest),
        help("this is a bug in pudu: every workspace package a tree reaches needs its manifest")
    )]
    MissingManifest { importer: String },

    #[error(
        "the workspace package `{importer}` would be the store entry `{key}`, which `{other}` \
         already occupies"
    )]
    #[diagnostic(
        code(pudu::workspace::store_collision),
        help(
            "two packages map to one virtual-store directory. Rename the workspace package, or \
             set `injectWorkspacePackages: true` in `pnpm-workspace.yaml` and run `pnpm install` \
             again"
        )
    )]
    StoreCollision {
        importer: String,
        key: String,
        other: String,
    },
}

/// "`packages/a` provides 1.0.0, `packages/b` provides 2.0.0".
fn shown_providers(providers: &[(String, String)]) -> String {
    providers
        .iter()
        .map(|(provider, version)| format!("`{provider}` provides {version}"))
        .collect::<Vec<_>>()
        .join(", ")
}

// --- Lockfile errors -------------------------------------------------------

/// Lockfile parse and graph-construction failures.
///
/// A malformed lockfile is an *input* error, like a malformed `pudu.toml` —
/// both are files the user hands pudu, so both exit 3.
#[derive(Debug, Error, Diagnostic)]
pub enum LockError {
    #[error(
        "unsupported lockfileVersion: {} (pudu supports 9.0)",
        .found.as_deref().unwrap_or("absent")
    )]
    #[diagnostic(
        code(pudu::lock::unsupported_version),
        help(
            "pudu supports lockfileVersion 9.0. Run `pnpm install` with pnpm 9 or newer to upgrade this lockfile."
        )
    )]
    UnsupportedVersion { found: Option<String> },

    #[error("could not parse {path}")]
    #[diagnostic(code(pudu::lock::yaml))]
    Yaml {
        path: PathBuf,
        #[source]
        source: serde_norway::Error,
    },

    #[error("invalid snapshot key `{key}` at byte {offset}: {reason}")]
    #[diagnostic(code(pudu::lock::key_parse))]
    KeyParse {
        key: String,
        offset: usize,
        reason: String,
    },

    #[error("snapshot `{snapshot}` has no entry under `packages:` for `{base}`")]
    #[diagnostic(
        code(pudu::lock::missing_package_meta),
        help("The lockfile is inconsistent. Re-run `pnpm install` to regenerate it.")
    )]
    MissingPackageMeta { snapshot: String, base: String },

    #[error(
        "`{from}` depends on `{link_name}`, which resolves to `{resolved}` — absent from `snapshots:`"
    )]
    #[diagnostic(
        code(pudu::lock::unresolved_edge),
        help("The lockfile is inconsistent. Re-run `pnpm install` to regenerate it.")
    )]
    UnresolvedEdge {
        from: String,
        link_name: String,
        resolved: String,
    },

    #[error("`{a}` and `{b}` both map to the Buck target name `{target}`")]
    #[diagnostic(code(pudu::lock::target_name_collision))]
    TargetNameCollision {
        a: String,
        b: String,
        target: String,
    },

    #[error("`{snapshot}` lists `{link_name}` in both `dependencies` and `optionalDependencies`")]
    #[diagnostic(
        code(pudu::lock::duplicate_link_name),
        help("The lockfile is inconsistent. Re-run `pnpm install` to regenerate it.")
    )]
    DuplicateLinkName { snapshot: String, link_name: String },

    #[error("this lockfile uses patchedDependencies, which pudu cannot reproduce")]
    #[diagnostic(
        code(pudu::lock::patched_dependencies),
        help(
            "A patch changes a package's contents, so ignoring it would emit a build that silently does not match your source. Remove the patch, or wait for pudu to support it."
        )
    )]
    PatchedDependencies,

    #[error("this lockfile was written with excludeLinksFromLockfile: true")]
    #[diagnostic(
        code(pudu::lock::excluded_links),
        help(
            "`link:` dependencies are omitted from the lockfile, so the dependency graph would be silently incomplete. Set excludeLinksFromLockfile=false in .npmrc and re-run `pnpm install`."
        )
    )]
    ExcludedLinks,
}

/// Non-fatal lockfile observations.
#[derive(Debug, Clone, PartialEq, Eq, Error, Diagnostic)]
pub enum LockWarning {
    #[error("unrecognised top-level key `{key}` in the lockfile")]
    #[diagnostic(
        severity(Warning),
        code(pudu::lock::unknown_top_level_key),
        help(
            "pudu does not read this key. If it changes how dependencies resolve, the generated build may be wrong."
        )
    )]
    UnknownTopLevelKey { key: String },

    #[error("`{key}` is deprecated: {message}")]
    #[diagnostic(severity(Warning), code(pudu::lock::deprecated_package))]
    DeprecatedPackage { key: String, message: String },
}

// --- Platform pruning (S2) ------------------------------------------------

/// Non-fatal findings from per-platform pruning.
///
/// S2 introduces no hard errors: every condition here is a property of
/// somebody's dependency tree rather than of pudu's input being malformed,
/// and none of them makes the rest of the output wrong.
#[derive(Debug, Clone, PartialEq, Eq, Error, Diagnostic)]
pub enum PlatformWarning {
    #[error("`{dependent}` requires `{target}`, which is excluded on platform `{platform}`")]
    #[diagnostic(
        severity(Warning),
        code(pudu::platform::required_dependency_excluded),
        help(
            "pudu drops the dependency for this platform. pnpm would install it anyway; if the package is genuinely needed here, it may need a fixup."
        )
    )]
    RequiredDependencyExcluded {
        dependent: String,
        target: String,
        platform: String,
    },

    #[error(
        "{} package(s) are excluded on every configured platform ({}): {}",
        packages.len(),
        platforms.join(", "),
        capped_list(packages, 10)
    )]
    #[diagnostic(
        severity(Warning),
        code(pudu::platform::excluded_everywhere),
        help(
            "these packages appear in no generated target. That is expected for the platform-specific binaries of a package like `esbuild`, and worth checking for anything else."
        )
    )]
    ExcludedEverywhere {
        packages: Vec<String>,
        platforms: Vec<String>,
    },
}

/// Render a name list as a comma-separated paragraph, capped so a large
/// aggregate (the real fixture has 78 names) stays readable. The count
/// still comes from the caller (e.g. `packages.len()`), so it is always
/// exact even when the inline list is truncated.
fn capped_list(items: &[String], cap: usize) -> String {
    if items.len() <= cap {
        items.join(", ")
    } else {
        format!(
            "{}, …and {} more",
            items[..cap].join(", "),
            items.len() - cap
        )
    }
}

// --- Lifecycle-script gate (S6) -------------------------------------------

/// `buckify` found packages with a lifecycle script that `[scripts] allow`
/// does not name.
#[derive(Debug, Clone, PartialEq, Eq, Error, Diagnostic)]
#[error("{} {} a lifecycle script and {} not in `[scripts] allow`",
    packages.len(),
    if packages.len() == 1 { "package has" } else { "packages have" },
    if packages.len() == 1 { "is" } else { "are" })]
#[diagnostic(severity(Error), code(pudu::scripts::not_allowed))]
pub struct ScriptGateError {
    /// Sorted `name@version`.
    pub packages: Vec<String>,
    /// Sorted union of the refused names and the names already allowed.
    pub allow_line: Vec<String>,
}

impl ScriptGateError {
    /// The exact text `pudu` prints on stderr. It is a fixed layout that
    /// miette's frame cannot produce, so [`render_cli`] prints this instead.
    pub fn plain(&self) -> String {
        let names = self
            .allow_line
            .iter()
            .map(|n| format!("\"{n}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let mut out = format!("error: {self}:\n\n");
        for p in &self.packages {
            out.push_str(&format!("  {p}\n"));
        }
        out.push_str(
            "\n  pudu never runs lifecycle scripts. Most native packages get their binary\n  \
             from a platform optionalDependency (@esbuild/linux-x64, @img/sharp-linux-x64),\n  \
             which pudu installs, so the script is not needed.\n\n  \
             Check each package, then acknowledge them in pudu.toml:\n\n  \
             [scripts]\n",
        );
        out.push_str(&format!("  allow = [{names}]\n"));
        out.push_str(
            "\n  If a package really needs its script, build it with your own Buck target\n  \
             and set `replace_with` in its fixup: see `pudu fixups show <package>`.\n",
        );
        out
    }
}

// --- Vendor (S3) ----------------------------------------------------------

/// Failures of `pudu vendor`.
#[derive(Debug, Error, Diagnostic)]
pub enum VendorError {
    #[error("packages.toml is out of date ({} difference(s))", differences.len())]
    #[diagnostic(
        severity(Error),
        code(pudu::vendor::stale),
        help("run `pudu vendor` to regenerate it, and commit the result")
    )]
    Stale { differences: Vec<String> },

    #[error("the community fixup snapshot is out of date ({} reason(s))", reasons.len())]
    #[diagnostic(
        severity(Error),
        code(pudu::vendor::snapshot_stale),
        help("run `pudu vendor` to refresh `community-fixups`, and commit the result")
    )]
    SnapshotStale { reasons: Vec<String> },

    #[error(
        "{} package(s) use a dependency source pudu cannot verify: {}",
        packages.len(),
        capped_list(packages, 10)
    )]
    #[diagnostic(
        code(pudu::vendor::unsupported_resolution),
        help(
            "pudu vendors registry tarballs, which carry an integrity hash it can check. git and URL dependencies carry none, so their bytes cannot be verified. See the roadmap for when they land."
        )
    )]
    UnsupportedResolution { packages: Vec<String> },

    #[error(
        "{key}: tarball does not match the integrity recorded in pnpm-lock.yaml\n  url:      {url}\n  expected: {expected}\n  actual:   {actual}"
    )]
    #[diagnostic(
        code(pudu::vendor::integrity_mismatch),
        help(
            "the registry served different bytes than pnpm recorded. Do not ignore this: it means the tarball changed after your lockfile was written. Compare the two hashes and the URL above to tell a misconfigured mirror from a republished tarball from an attack."
        )
    )]
    IntegrityMismatch {
        key: String,
        url: String,
        expected: String,
        actual: String,
    },

    #[error("{key}: {reason}")]
    #[diagnostic(
        code(pudu::vendor::malformed_tarball),
        help(
            "every entry in an npm tarball must nest under the same root directory (usually `package/`, but not always — `@types/*` packages use their own name); an archive whose entries disagree about that root cannot be extracted"
        )
    )]
    MalformedTarball { key: String, reason: String },

    #[error("{key}: tarball's root directory contains no package.json")]
    #[diagnostic(code(pudu::vendor::missing_package_json))]
    MissingPackageJson { key: String },

    #[error("{key}: cannot read integrity `{integrity}`")]
    #[diagnostic(
        code(pudu::vendor::malformed_integrity),
        help("pudu understands `sha512-<base64>`, which is what npm publishes")
    )]
    MalformedIntegrity { key: String, integrity: String },

    #[error("{key}: derived tarball URL is not a valid URL: {url}")]
    #[diagnostic(
        code(pudu::vendor::bad_derived_url),
        help("check the `[registry]` entry this package resolves to")
    )]
    BadDerivedUrl {
        key: String,
        name: String,
        url: String,
    },

    #[error("cannot read {path}: {reason}")]
    #[diagnostic(
        code(pudu::vendor::table_malformed),
        help("packages.toml is generated; delete it and run `pudu vendor` to rebuild it")
    )]
    TableMalformed { path: PathBuf, reason: String },

    #[error("{key}: {url} is not in the cache and --no-network was given")]
    #[diagnostic(
        code(pudu::vendor::network_disabled),
        help("run `pudu vendor` once without --no-network to warm the cache")
    )]
    NetworkDisabled { key: String, url: String },

    #[error("{key}: {url} returned HTTP {status}")]
    #[diagnostic(
        code(pudu::vendor::http_status),
        help("{}", http_help(*status))
    )]
    HttpStatus {
        key: String,
        url: String,
        status: u16,
    },

    #[error("{key}: cannot fetch {url}")]
    #[diagnostic(code(pudu::vendor::transport))]
    Transport {
        key: String,
        url: String,
        #[source]
        source: ureq::Error,
    },

    #[error("no cache directory available")]
    #[diagnostic(
        code(pudu::vendor::cache_unavailable),
        help("set PUDU_CACHE_DIR to a writable directory")
    )]
    CacheUnavailable,

    #[error("cannot write to the cache at {path}")]
    #[diagnostic(
        code(pudu::vendor::cache_write_failed),
        help("set PUDU_CACHE_DIR to a writable directory")
    )]
    CacheWriteFailed {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Help text for an HTTP failure. 401 and 403 get their own wording because
/// a private registry is the most likely first encounter with either, and
/// "authentication is not implemented" is the answer the user needs.
fn http_help(status: u16) -> String {
    match status {
        401 | 403 => "pudu sends no credentials — authentication is not implemented yet. A registry requiring a token cannot be vendored from.".to_string(),
        404 => "the package may have been unpublished, or the `[registry]` host may be wrong for it".to_string(),
        _ => "the registry rejected the request; pudu already retried transient failures".to_string(),
    }
}

/// What follows a conflict that `more` further trees share.
fn more_trees(more: usize) -> String {
    match more {
        0 => String::new(),
        1 => " (and in 1 more tree)".to_string(),
        n => format!(" (and in {n} more trees)"),
    }
}

impl VendorError {
    pub fn exit_code(&self) -> ExitCode {
        match self {
            VendorError::Stale { .. } | VendorError::SnapshotStale { .. } => ExitCode::Stale,
            // A registry that is down or refusing, and either half of the
            // cache being unusable, are properties of the environment rather
            // than of the user's input, so these stay unclassified rather
            // than claiming pudu.toml or the lockfile is at fault. A machine
            // with no `$HOME` must not be told its config is wrong — and
            // `CacheUnavailable` and `CacheWriteFailed` carry the same help
            // text, so they cannot sensibly carry different exit codes.
            VendorError::HttpStatus { .. }
            | VendorError::Transport { .. }
            | VendorError::CacheWriteFailed { .. }
            | VendorError::CacheUnavailable => ExitCode::Internal,
            VendorError::UnsupportedResolution { .. }
            | VendorError::IntegrityMismatch { .. }
            | VendorError::MalformedTarball { .. }
            | VendorError::MissingPackageJson { .. }
            | VendorError::MalformedIntegrity { .. }
            | VendorError::BadDerivedUrl { .. }
            | VendorError::TableMalformed { .. }
            | VendorError::NetworkDisabled { .. } => ExitCode::InputInvalid,
        }
    }
}

// --- GitHub fixup registry (S8b) ---------------------------------------------

/// Why a registry archive was refused. Never names a path in the cache.
#[derive(Debug, Error)]
pub enum ArchiveProblem {
    #[error("the archive cannot be read: {0}")]
    Unreadable(String),
    #[error("`{path}` is not a regular file or a directory")]
    NotRegularOrDirectory { path: String },
    #[error("`{path}` is not a plain relative path inside the archive")]
    UnsafePath { path: String },
    #[error("`{path}` appears twice or collides with another entry")]
    Collision { path: String },
    #[error("it holds more than {limit} entries under `fixups/`")]
    TooManyEntries { limit: usize },
    #[error("it unpacks to more than {limit} bytes under `fixups/`")]
    TooLarge { limit: u64 },
    #[error("it is larger than {limit} bytes compressed")]
    TooLargeCompressed { limit: u64 },
}

/// Failures of fetching a fixup registry from GitHub.
#[derive(Debug, Error, Diagnostic)]
pub enum RegistryError {
    #[error(
        "{registry}: `{rev}` was not found: the repository or revision does not exist, \
         and private repositories are not supported"
    )]
    #[diagnostic(
        code(pudu::registry::not_found),
        help("check `registry` and `registry_rev` in pudu.toml")
    )]
    NotFound { registry: String, rev: String },

    #[error("{registry}: `{rev}` is not a usable revision")]
    #[diagnostic(
        code(pudu::registry::bad_rev),
        help(
            "pass a branch, tag or commit; it cannot be empty or contain `.`, `..` or empty path segments"
        )
    )]
    BadRev { registry: String, rev: String },

    #[error(
        "{registry}: GitHub refused the request; its unauthenticated rate limit may have been reached"
    )]
    #[diagnostic(
        code(pudu::registry::rate_limited),
        help("wait a while and run the command again")
    )]
    RateLimited { registry: String },

    #[error("{registry}: GitHub returned HTTP {status}")]
    #[diagnostic(
        code(pudu::registry::http_status),
        help("pudu already retried transient failures")
    )]
    HttpStatus { registry: String, status: u16 },

    #[error("{registry}: cannot reach GitHub")]
    #[diagnostic(code(pudu::registry::transport))]
    Transport {
        registry: String,
        #[source]
        source: ureq::Error,
    },

    #[error("{registry}: GitHub's answer for `{rev}` was not a commit hash")]
    #[diagnostic(code(pudu::registry::bad_resolve_body))]
    BadResolveBody { registry: String, rev: String },

    #[error("{}", network_disabled_text(registry, sha, cache_path))]
    #[diagnostic(
        code(pudu::registry::network_disabled),
        help("run the command once without --no-network to fetch the registry")
    )]
    NetworkDisabled {
        registry: String,
        sha: Option<String>,
        cache_path: Option<PathBuf>,
    },

    #[error("{registry}@{sha}: the registry archive was refused: {problem}")]
    #[diagnostic(
        code(pudu::registry::bad_archive),
        help("pudu unpacks only plain files and directories under `fixups/`")
    )]
    BadArchive {
        registry: String,
        sha: String,
        problem: ArchiveProblem,
    },

    #[error("cannot write to the cache at {path}")]
    #[diagnostic(
        code(pudu::registry::cache),
        help("set PUDU_CACHE_DIR to a writable directory")
    )]
    Cache {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

fn network_disabled_text(
    registry: &str,
    sha: &Option<String>,
    cache_path: &Option<PathBuf>,
) -> String {
    match (sha, cache_path) {
        (Some(sha), Some(path)) => format!(
            "{registry} at commit {sha} is not in the cache ({}) and --no-network is set",
            path.display()
        ),
        (Some(sha), None) => {
            format!("{registry} at commit {sha} is not in the cache and --no-network is set")
        }
        _ => format!(
            "{registry}: --no-network is set, so the revision cannot be resolved to a commit; \
             pin `registry_rev` to a commit hash"
        ),
    }
}

impl RegistryError {
    pub fn exit_code(&self) -> ExitCode {
        match self {
            RegistryError::NetworkDisabled { .. }
            | RegistryError::BadArchive { .. }
            | RegistryError::BadRev { .. } => ExitCode::InputInvalid,
            RegistryError::NotFound { .. }
            | RegistryError::RateLimited { .. }
            | RegistryError::HttpStatus { .. }
            | RegistryError::Transport { .. }
            | RegistryError::BadResolveBody { .. }
            | RegistryError::Cache { .. } => ExitCode::Internal,
        }
    }
}

// --- Buckify (S4) -----------------------------------------------------------

/// Failures of `pudu buckify`.
#[derive(Debug, Error, Diagnostic)]
pub enum BuckError {
    #[error("{} is out of date", path.display())]
    #[diagnostic(
        severity(Error),
        code(pudu::buckify::stale),
        help("run `pudu buckify` to regenerate it, and commit the result")
    )]
    Stale { path: PathBuf },

    #[error("{package}: bin name `{name}` cannot be addressed as a Buck2 sub-target")]
    #[diagnostic(
        code(pudu::buckify::unrepresentable_bin_name),
        help(
            "a bin entry becomes the sub-target `bin/<name>`, and Buck2 accepts only letters, digits, `.`, `+`, `-` and `_` there. npm allows more. Report this package — pudu can grow a fixup that renames the bin."
        )
    )]
    UnrepresentableBinName { package: String, name: String },

    #[error("third_party_dir `{}` cannot become a Buck label: {reason}", path.display())]
    #[diagnostic(
        code(pudu::buckify::unusable_third_party_dir),
        help(
            "third_party_dir becomes the Buck label `//<third_party_dir>:pudu.bzl`. A Buck label must be a normalized path relative to the repository root — no leading `/`, no `.` or `..` components, and no empty components from a leading, trailing or doubled `/`. Set `third_party_dir` in pudu.toml accordingly."
        )
    )]
    UnusableThirdPartyDir { path: PathBuf, reason: String },

    #[error("`package_prefix` {path:?} {reason}, so it cannot be part of a Buck label")]
    #[diagnostic(
        code(pudu::buckify::unusable_package_prefix),
        help(
            "set `[buck] package_prefix` in pudu.toml to the path from the Buck cell root to the directory holding pudu.toml — normalized, not absolute, no `.` or `..` component"
        )
    )]
    UnusablePackagePrefix { path: PathBuf, reason: String },

    #[error("two generated targets would both be named `{target}`: {first}, and {second}")]
    #[diagnostic(
        code(pudu::buckify::importer_name_collision),
        help(
            "an importer's tree is `<importer>_node_modules` (and `_node_modules_prod`), with `/` flattened to `_`; a tree that differs by platform is also emitted as `<that name>--<platform key>`. Rename the workspace directory or the platform key in pudu.toml so the names differ."
        )
    )]
    ImporterNameCollision {
        target: String,
        first: String,
        second: String,
    },

    #[error(
        "importer `{importer}`: tree entry `{instance}` names package `{package}`, which is absent from packages.toml"
    )]
    #[diagnostic(
        code(pudu::buckify::missing_package),
        help(
            "packages.toml is out of step with the lockfile. Re-run `pudu vendor`, then `pudu buckify`."
        )
    )]
    MissingPackage {
        importer: String,
        instance: String,
        package: String,
    },

    #[error(
        "workspace package `{importer}` is placed in a node_modules tree, but has no Buck target"
    )]
    #[diagnostic(
        code(pudu::buckify::missing_workspace_target),
        help(
            "a workspace package's files come from a Buck target whose default output is the package directory. Name it in pudu.toml with `[workspace] package_target`, or `[workspace.targets]` for this importer."
        )
    )]
    MissingWorkspaceTarget { importer: String },

    #[error(
        "cannot derive a Buck target for workspace package `{importer}`: `{path}` is not a path inside the cell"
    )]
    #[diagnostic(
        code(pudu::buckify::workspace_package_outside_cell),
        help(
            "the default label is `//<package_prefix>/<lockfile directory>/<importer>:<package_target>`, with the path normalized. Here that path is absolute or climbs above the cell root. Correct `lockfile_path` or `[buck] package_prefix` in pudu.toml, or name this package's target under `[workspace.targets]`."
        )
    )]
    WorkspacePackageOutsideCell { importer: String, path: String },

    #[error("cannot write {path}")]
    #[diagnostic(code(pudu::buckify::write_failed))]
    WriteFailed {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("cannot read {path}")]
    #[diagnostic(code(pudu::buckify::read_failed))]
    ReadFailed {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl BuckError {
    pub fn exit_code(&self) -> ExitCode {
        match self {
            // "Regenerate by running pudu", the same contract `vendor --check`
            // already means by this code.
            BuckError::Stale { .. } => ExitCode::Stale,
            // The offending value came from `packages.toml`, not from the
            // command line, so this is input-invalid rather than usage.
            BuckError::UnrepresentableBinName { .. } => ExitCode::InputInvalid,
            // The offending value came from pudu.toml, not from the command
            // line, so this is input-invalid too.
            BuckError::UnusableThirdPartyDir { .. } | BuckError::UnusablePackagePrefix { .. } => {
                ExitCode::InputInvalid
            }
            // Both names came from pudu's own derivation of workspace
            // directories, but the fix lives in pudu.toml/the workspace
            // layout, not in pudu itself.
            BuckError::ImporterNameCollision { .. } => ExitCode::InputInvalid,
            // packages.toml came from `pudu vendor` and is stale against the
            // lockfile; the input is invalid, not pudu.
            BuckError::MissingPackage { .. } => ExitCode::InputInvalid,
            // The label for a workspace package comes from pudu.toml.
            BuckError::MissingWorkspaceTarget { .. }
            | BuckError::WorkspacePackageOutsideCell { .. } => ExitCode::InputInvalid,
            // An I/O failure mid-write or mid-read is unexpected, like any
            // other I/O failure elsewhere in pudu.
            BuckError::WriteFailed { .. } | BuckError::ReadFailed { .. } => ExitCode::Internal,
        }
    }
}

/// Non-fatal findings from inspecting a tarball.
///
/// Every one of these is a property of somebody's published package rather
/// than of pudu's input being malformed, and none makes the rest of the
/// package table wrong.
#[derive(Debug, Clone, PartialEq, Eq, Error, Diagnostic)]
pub enum VendorWarning {
    #[error(
        "{key}: pnpm-lock.yaml says hasBin: {lockfile}, but the tarball yields {found} command(s)"
    )]
    #[diagnostic(
        severity(Warning),
        code(pudu::vendor::has_bin_disagreement),
        help(
            "pudu records what the tarball contains; `hasBin` is a flag pnpm derives from registry metadata"
        )
    )]
    HasBinDisagreement {
        key: String,
        lockfile: bool,
        found: usize,
    },

    #[error("{key}: dropping bin `{name}` — the name is not URL-safe")]
    #[diagnostic(severity(Warning), code(pudu::vendor::bin_name_rejected))]
    BinNameRejected { key: String, name: String },

    // `contained_path` returns `None` for three shapes, not one: a path that
    // climbs out of the package (`../../etc/passwd`), the empty string, and
    // one that normalizes away to nothing (`.`, `./`). Dropping all three is
    // right; calling all three an escape is not.
    #[error("{key}: dropping bin `{name}` — its path `{path}` is empty or escapes the package")]
    #[diagnostic(severity(Warning), code(pudu::vendor::bin_path_escapes))]
    BinPathEscapes {
        key: String,
        name: String,
        path: String,
    },

    #[error("{key}: two bins named `{name}`; keeping the last")]
    #[diagnostic(severity(Warning), code(pudu::vendor::bin_name_collision))]
    BinNameCollision { key: String, name: String },

    #[error("{key}: dropping bin `{name}` — its value is not a string")]
    #[diagnostic(severity(Warning), code(pudu::vendor::non_string_bin_value))]
    NonStringBinValue { key: String, name: String },
}

// --- Platform derivation (pudu init) -------------------------------------

/// Non-fatal findings from `pudu init`'s `supportedArchitectures` expansion.
#[derive(Debug, Clone, PartialEq, Eq, Error, Diagnostic)]
pub enum DeriveWarning {
    #[error("pnpm-workspace.yaml: ignoring unrecognized supportedArchitectures key `{key}`")]
    #[diagnostic(severity(Warning), code(pudu::init::unknown_architecture_key))]
    UnknownKey { key: String },

    #[error(
        "pnpm-workspace.yaml: skipping `win32` — Windows is a Phase 2 deliverable, \
         see https://github.com/rsJames-ttrpg/pudu/blob/main/docs/superpowers/specs/2026-08-30-pudu-roadmap.md"
    )]
    #[diagnostic(severity(Warning), code(pudu::init::win32_skipped))]
    Win32Skipped,

    #[error("pnpm-workspace.yaml: ignoring unknown os `{value}`")]
    #[diagnostic(severity(Warning), code(pudu::init::unknown_os))]
    UnknownOs { value: String },

    #[error("pnpm-workspace.yaml: ignoring unknown cpu `{value}`")]
    #[diagnostic(severity(Warning), code(pudu::init::unknown_cpu))]
    UnknownCpu { value: String },

    #[error("pnpm-workspace.yaml: ignoring unknown libc `{value}`")]
    #[diagnostic(severity(Warning), code(pudu::init::unknown_libc))]
    UnknownLibc { value: String },

    #[error("pnpm-workspace.yaml: supportedArchitectures must be a mapping of os/cpu/libc lists")]
    #[diagnostic(
        severity(Warning),
        code(pudu::init::supported_architectures_not_a_mapping),
        help("the block is ignored; see https://pnpm.io/settings#supportedarchitectures")
    )]
    SupportedArchitecturesNotAMapping,

    #[error("pnpm-workspace.yaml: ignoring non-string entry in supportedArchitectures.{key}")]
    #[diagnostic(
        severity(Warning),
        code(pudu::init::non_string_axis_entry),
        help("every entry must be a quoted or bare string, e.g. `cpu: [x64, arm64]`")
    )]
    NonStringAxisEntry { key: String },
}

/// Failures of `pudu init`'s `supportedArchitectures` expansion.
#[derive(Debug, Error, Diagnostic)]
pub enum DeriveError {
    #[error("cannot parse {path}")]
    #[diagnostic(code(pudu::init::workspace_parse))]
    WorkspaceParse {
        path: PathBuf,
        #[source]
        source: serde_norway::Error,
    },

    #[error(
        "pnpm-workspace.yaml: supportedArchitectures.{key} must be a list, e.g. `{key}: [{example}]`"
    )]
    #[diagnostic(
        code(pudu::init::axis_not_a_sequence),
        help(
            "a bare scalar like `{key}: {example}` is a more likely typo than an empty match, \
             so it is rejected rather than silently falling back to the host platform; wrap it \
             in brackets to make it a one-entry list, e.g. `{key}: [{example}]`"
        )
    )]
    AxisNotASequence { key: String, example: String },

    #[error(
        "pnpm-workspace.yaml declares no supported platforms pudu can target \
         (the `{axis}` axis of `supportedArchitectures` resolved to nothing usable)"
    )]
    #[diagnostic(
        code(pudu::init::no_usable_platforms),
        help("edit `supportedArchitectures`, or remove it to accept pudu's defaults")
    )]
    NoUsablePlatforms {
        axis: &'static str,
        /// The warnings collected while expanding, so a user told "no usable
        /// platforms" also learns *why* each candidate was dropped. Carried
        /// structurally (miette renders them as related diagnostics) rather
        /// than concatenated into the message.
        #[related]
        warnings: Vec<DeriveWarning>,
    },
}

/// Non-fatal findings from `pudu init`'s **scaffolding** pass.
///
/// Separate from [`DeriveWarning`] rather than merged into it: `DeriveWarning`
/// is part of the contract of the pure `derive_platforms` function — it is
/// returned in `DerivedPlatforms::warnings` and carried as `#[related]` on
/// [`DeriveError::NoUsablePlatforms`], where a "third-party/js/BUCK exists"
/// finding would be nonsense. The variant sets are genuinely disjoint (spec
/// §6), so they are two enums.
#[derive(Debug, Clone, PartialEq, Eq, Error, Diagnostic)]
pub enum InitWarning {
    #[error(
        "{cell_root} holds a .buckconfig, so it is taken as the Buck cell root; labels get the prefix `{prefix}`"
    )]
    #[diagnostic(
        severity(Warning),
        code(pudu::init::cell_root_detected),
        help(
            "recorded as `[buck] package_prefix` in pudu.toml; edit it there if the cell root is somewhere else"
        )
    )]
    CellRootDetected { cell_root: PathBuf, prefix: String },

    #[error("{path} exists; leaving it alone")]
    #[diagnostic(
        severity(Warning),
        code(pudu::init::third_party_file_exists),
        help("files under third-party/js are yours once they exist; --force does not touch them")
    )]
    ThirdPartyFileExists { path: PathBuf },

    // F3 (fix round 2): `name` is only ever a real target from the file when
    // `parsed` is true. TD-S0-22 widened what reaches this warning with
    // `parsed: false` (a name can now be read-but-rejected as illegal, not
    // just unreadable), so `(`:{name}`)` unconditionally naming `name` as
    // the declared target reads as false when it is really pudu's own
    // fallback — the file declares no target called `node`. Mark it as
    // assumed rather than declared when `parsed` is false; the sibling
    // `ToolchainNameUnparsed` warning printed right after already explains
    // why, so the pair stays honest either way.
    #[error(
        "{path} already declares a node toolchain{}; leaving it alone",
        if *parsed {
            format!(" (`:{name}`)")
        } else {
            format!(" (assumed `:{name}`)")
        }
    )]
    #[diagnostic(
        severity(Warning),
        code(pudu::init::existing_toolchain),
        help("recorded as `[buck] node_toolchain = \"{recorded}\"` in pudu.toml")
    )]
    ExistingToolchain {
        path: PathBuf,
        name: String,
        recorded: String,
        parsed: bool,
    },

    // Covers two distinct situations truthfully in one message (fix round
    // 1 on TD-S0-22): the target name could not be read out of the call at
    // all, *or* it was read but rejected as not a legal Buck target name
    // (e.g. `"my node"`, `".."`). Both fall back to `{name}` the same way,
    // and from the caller's side both are reported with `parsed: false`, so
    // one variant with wording that covers both cases is simpler than a
    // second near-identical variant.
    #[error(
        "could not use the target name from the `system_node_toolchain(...)` call in {path} \
         (missing, or not a legal Buck target name); assumed `{name}`"
    )]
    #[diagnostic(
        severity(Warning),
        code(pudu::init::toolchain_name_unparsed),
        help("check `[buck] node_toolchain` in pudu.toml")
    )]
    ToolchainNameUnparsed { path: PathBuf, name: String },

    #[error("{path} has unbalanced pudu markers; not modifying it")]
    #[diagnostic(
        severity(Warning),
        code(pudu::init::unbalanced_markers),
        help("add the block printed below by hand, then re-run `pudu config check`")
    )]
    UnbalancedMarkers { path: PathBuf },
}

// --- Rendering ------------------------------------------------------------

/// An error's own message plus its cause chain, joined with `: `.
///
/// A sourceless error therefore renders exactly once — the bug the old
/// `source_message()` helper caused by falling back to `to_string()`
/// (TD-S0-16). Used for the `--format json` envelope, which needs plain
/// strings rather than a rendered diagnostic.
pub fn full_message(err: &dyn std::error::Error) -> String {
    let mut s = err.to_string();
    let mut cur = err.source();
    while let Some(e) = cur {
        let _ = write!(s, ": {e}");
        cur = e.source();
    }
    s
}

/// The handler `main` and `config check` share, so every diagnostic pudu
/// prints looks the same.
///
/// Line wrapping is off: messages name absolute paths and Buck labels, and a
/// path broken across lines is neither greppable nor copy-pasteable.
fn handler() -> GraphicalReportHandler {
    let color = std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let theme = if color {
        GraphicalTheme::unicode()
    } else {
        GraphicalTheme::unicode_nocolor()
    };
    GraphicalReportHandler::new_themed(theme).with_wrap_lines(false)
}

/// Render a diagnostic the way pudu prints it: message, `code`, cause chain,
/// `help`, and any related diagnostics. Ends with a newline.
pub fn render(diagnostic: &dyn Diagnostic) -> String {
    let mut out = String::new();
    if handler().render_report(&mut out, diagnostic).is_err() {
        // The only failure mode of a `String` writer is OOM; fall back to the
        // plain message rather than losing the error entirely.
        return format!("{}\n", full_message(diagnostic));
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Render an `anyhow` error from the CLI boundary, recovering its typed
/// diagnostic when it has one so `code` and `help` reach the user.
///
/// **A typed error must carry its own complete message.** This renders the
/// typed diagnostic found in the chain, so `.context(...)` added over a
/// `CliError`/`ConfigError`/`DeriveError` is silently dropped from the
/// output (it still classifies, since `downcast_ref` walks the chain). Use
/// `.context()` over `io::Error` and friends; add a variant, or a field, when
/// a typed error needs to say more.
///
/// [`ScriptGateError`] is special-cased: its fixed multi-line layout is printed
/// as-is, with no diagnostic code line or miette frame.
pub fn render_cli(err: &anyhow::Error) -> String {
    if let Some(gate) = err.downcast_ref::<ScriptGateError>() {
        return gate.plain();
    }
    match as_diagnostic(err) {
        Some(d) => render(d),
        // No `code`/`help` to show, so `MietteDiagnostic` gives it the same
        // frame as everything else without inventing metadata.
        None => render(&miette::MietteDiagnostic::new(format!("{err:#}"))),
    }
}

/// The typed-error registry: **the one place a new typed error is added.**
///
/// Each arm names a type and how to get its [`ExitCode`]. The macro derives
/// both halves of classification — the `&dyn Diagnostic` used for rendering
/// and the exit code — from that single list, so a half-registration (which
/// used to mean either "renders without `code`/`help`" or "silently exits 1")
/// is not expressible. Adding `LockfileError` in S1 is one line here.
macro_rules! typed_errors {
    ($($ty:ty => $code:expr),+ $(,)?) => {
        /// Recover the typed diagnostic behind an `anyhow::Error` from the
        /// CLI boundary, together with the exit code it maps to.
        ///
        /// `None` means unclassified, which is [`ExitCode::Internal`]: an
        /// unexpected I/O failure is not a configuration problem and must not
        /// be reported as one.
        pub fn classify(err: &anyhow::Error) -> Option<(&dyn Diagnostic, ExitCode)> {
            $(
                if let Some(e) = err.downcast_ref::<$ty>() {
                    let code: fn(&$ty) -> ExitCode = $code;
                    return Some((e as &dyn Diagnostic, code(e)));
                }
            )+
            None
        }

        /// Every registered type, by name — so a test can assert its sample
        /// set covers the registry.
        pub const REGISTERED_ERRORS: &[&str] = &[$(stringify!($ty)),+];
    };
}

typed_errors! {
    BuckError => BuckError::exit_code,
    CliError => CliError::exit_code,
    ConfigError => |_| ExitCode::InputInvalid,
    DeriveError => |_| ExitCode::InputInvalid,
    LockError => |_| ExitCode::InputInvalid,
    ScriptGateError => |_| ExitCode::InputInvalid,
    VendorError => VendorError::exit_code,
    FixupError => |_| ExitCode::InputInvalid,
    WorkspaceError => |_| ExitCode::InputInvalid,
    RegistryError => RegistryError::exit_code,
}

/// The exit code an `anyhow` error from the CLI boundary maps to.
pub fn exit_code(err: &anyhow::Error) -> ExitCode {
    classify(err).map_or(ExitCode::Internal, |(_, code)| code)
}

fn as_diagnostic(err: &anyhow::Error) -> Option<&dyn Diagnostic> {
    classify(err).map(|(d, _)| d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn conflict(fields: &[&str]) -> String {
        FixupError::ReplaceWithConflict {
            path: PathBuf::from("fixups/a/fixups.toml"),
            package: "a".into(),
            version: "1.0.0".into(),
            fields: fields.iter().map(|f| format!("`{f}`")).collect(),
        }
        .to_string()
    }

    #[test]
    fn the_community_env_message_blames_the_value_not_the_key() {
        let e = FixupError::CommunityEnvMacro {
            path: PathBuf::from("community-fixups/a/fixups.toml"),
            name: "TOOL".into(),
        };
        let text = e.to_string();
        assert!(text.contains("`runtime_env` value of `TOOL`"), "{text}");
        assert!(text.contains("$("), "{text}");
        assert!(!text.contains("is not allowed"), "{text}");
    }

    #[test]
    fn the_replace_with_conflict_reads_right_for_one_field() {
        assert_eq!(
            conflict(&["overlay"]),
            "fixup file fixups/a/fixups.toml: `replace_with` and `overlay` are both in force for `a@1.0.0`"
        );
    }

    #[test]
    fn the_replace_with_conflict_reads_right_for_several_fields() {
        assert_eq!(
            conflict(&["overlay", "visibility", "labels"]),
            "fixup file fixups/a/fixups.toml: `replace_with` is in force together with `overlay`, `visibility` and `labels` for `a@1.0.0`"
        );
        assert!(conflict(&["overlay", "labels"]).contains("together with `overlay` and `labels`"));
    }

    #[test]
    fn script_gate_plain_text_for_two_packages_is_pinned() {
        let e = ScriptGateError {
            packages: vec!["esbuild@0.23.0".into(), "sharp@0.33.5".into()],
            allow_line: vec!["esbuild".into(), "sharp".into()],
        };
        let expected = "error: 2 packages have a lifecycle script and are not in `[scripts] allow`:

  esbuild@0.23.0
  sharp@0.33.5

  pudu never runs lifecycle scripts. Most native packages get their binary
  from a platform optionalDependency (@esbuild/linux-x64, @img/sharp-linux-x64),
  which pudu installs, so the script is not needed.

  Check each package, then acknowledge them in pudu.toml:

  [scripts]
  allow = [\"esbuild\", \"sharp\"]

  If a package really needs its script, build it with your own Buck target
  and set `replace_with` in its fixup: see `pudu fixups show <package>`.
";
        assert_eq!(e.plain(), expected);
    }

    #[test]
    fn the_script_gate_text_ends_with_the_replace_with_paragraph() {
        let tail = "  allow = [\"esbuild\"]

  If a package really needs its script, build it with your own Buck target
  and set `replace_with` in its fixup: see `pudu fixups show <package>`.
";
        for packages in [
            vec!["esbuild@0.23.0".to_string()],
            vec!["a@1.0.0".into(), "esbuild@0.23.0".into()],
        ] {
            let e = ScriptGateError {
                packages,
                allow_line: vec!["esbuild".into()],
            };
            assert!(e.plain().ends_with(tail), "{}", e.plain());
        }
    }

    #[test]
    fn lockfile_not_found_names_the_resolved_path() {
        let e = ConfigError::LockfileNotFound {
            path: PathBuf::from("/repo/pnpm-lock.yaml"),
        };
        let msg = e.to_string();
        assert!(
            msg.contains("/repo/pnpm-lock.yaml"),
            "message must name the file: {msg}"
        );
    }

    #[test]
    fn parse_error_reports_line_and_column() {
        let bad = "lockfile_path = \n";
        let inner = toml::from_str::<toml::Value>(bad).unwrap_err();
        let e = ConfigError::Parse {
            path: PathBuf::from("/repo/pudu.toml"),
            source: inner,
        };
        let msg = full_message(&e);
        assert!(
            msg.contains("line"),
            "parse errors must carry a line: {msg}"
        );
        assert!(msg.contains("/repo/pudu.toml"), "{msg}");
    }

    /// TD-S0-16: `source_message()` fell back to `to_string()`, so an error
    /// with no `#[source]` was printed twice by `config check`.
    #[test]
    fn a_sourceless_error_renders_exactly_once() {
        let e = ConfigError::BadFixupRegistryPath {
            value: "file://".to_string(),
        };
        let once = e.to_string();
        assert_eq!(full_message(&e), once);
        assert_eq!(
            render(&e).matches(&once as &str).count(),
            1,
            "the message must appear once:\n{}",
            render(&e)
        );
    }

    /// Spec §6 promises rendering does not wrap, because pudu's messages name
    /// absolute paths and Buck labels: at miette's default width of 80 a long
    /// path is broken mid-segment across three lines, which is neither
    /// greppable nor copy-pasteable.
    #[test]
    fn a_long_path_is_never_broken_across_lines() {
        let path = format!(
            "/tmp/{}/pnpm-lock.yaml",
            (0..8)
                .map(|i| format!("very-long-directory-segment-{i:02}"))
                .collect::<Vec<_>>()
                .join("/")
        );
        assert!(
            path.len() > 100,
            "the probe path must exceed any wrap width"
        );
        let out = render(&ConfigError::LockfileNotFound {
            path: PathBuf::from(&path),
        });
        assert!(
            out.lines().any(|l| l.contains(&path)),
            "the path must survive on one line:\n{out}"
        );
    }

    #[test]
    fn libc_on_non_linux_names_the_platform() {
        let e = ConfigError::LibcOnNonLinux {
            platform: "darwin-arm64".into(),
        };
        assert!(e.to_string().contains("darwin-arm64"));
    }

    /// TD-S0-18: the `help(...)` strings existed but never reached a user.
    #[test]
    fn rendering_surfaces_the_code_and_the_help_text() {
        let out = render(&ConfigError::LibcOnNonLinux {
            platform: "darwin-arm64".into(),
        });
        assert!(out.contains("pudu::config::libc_on_non_linux"), "{out}");
        assert!(
            out.contains("remove `libc`, or change `os` to \"linux\""),
            "{out}"
        );
    }

    #[test]
    fn a_count_of_further_trees_is_singular_for_one() {
        assert_eq!(more_trees(0), "");
        assert_eq!(more_trees(1), " (and in 1 more tree)");
        assert_eq!(more_trees(2), " (and in 2 more trees)");
    }

    #[test]
    fn related_warnings_are_rendered_with_the_error() {
        let out = render(&DeriveError::NoUsablePlatforms {
            axis: "libc",
            warnings: vec![DeriveWarning::UnknownLibc {
                value: "uclibc".into(),
            }],
        });
        assert!(out.contains("libc"), "{out}");
        assert!(out.contains("uclibc"), "the reason must survive:\n{out}");
    }

    #[test]
    fn axis_not_a_sequence_renders_its_help_text() {
        let out = render(&DeriveError::AxisNotASequence {
            key: "os".into(),
            example: "linux".into(),
        });
        assert!(out.contains("os: [linux]"), "{out}");
        assert!(
            out.contains("typo"),
            "help must explain why this is fatal, not just how to fix it: {out}"
        );
    }

    #[test]
    fn exit_codes_are_classified() {
        let cases: [(anyhow::Error, ExitCode); 10] = [
            (
                CliError::Unimplemented {
                    verb: "vendor".into(),
                    stage: "S3".into(),
                }
                .into(),
                ExitCode::Unimplemented,
            ),
            (
                CliError::ConfigExists {
                    path: "pudu.toml".into(),
                }
                .into(),
                ExitCode::Usage,
            ),
            (
                CliError::BadDirectory {
                    path: "/no/such/dir".into(),
                    source: std::io::Error::from(std::io::ErrorKind::NotFound),
                }
                .into(),
                ExitCode::Usage,
            ),
            (ConfigError::NoPlatforms.into(), ExitCode::InputInvalid),
            (anyhow::anyhow!("disk on fire"), ExitCode::Internal),
            (
                anyhow::Error::from(VendorError::Stale {
                    differences: vec![
                        "packages.toml has no entry for `left-pad@1.3.0`".to_string(),
                    ],
                }),
                ExitCode::Stale,
            ),
            (
                anyhow::Error::from(VendorError::NetworkDisabled {
                    key: "left-pad@1.3.0".to_string(),
                    url: "https://registry.npmjs.org/left-pad/-/left-pad-1.3.0.tgz".to_string(),
                }),
                ExitCode::InputInvalid,
            ),
            (
                anyhow::Error::from(VendorError::HttpStatus {
                    key: "left-pad@1.3.0".to_string(),
                    url: "https://registry.npmjs.org/left-pad/-/left-pad-1.3.0.tgz".to_string(),
                    status: 503,
                }),
                ExitCode::Internal,
            ),
            // Both halves of "the cache is unusable" are environment
            // failures carrying identical help text, so they must classify
            // identically. `CacheUnavailable` used to be 3, telling a user
            // whose machine has no `$HOME` that their config was wrong.
            (
                anyhow::Error::from(VendorError::CacheUnavailable),
                ExitCode::Internal,
            ),
            (
                anyhow::Error::from(VendorError::CacheWriteFailed {
                    path: "/read-only/pudu".into(),
                    source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
                }),
                ExitCode::Internal,
            ),
        ];
        for (err, want) in cases {
            assert_eq!(exit_code(&err), want, "{err:#}");
        }
    }

    /// One sample per registered type. Bound to [`REGISTERED_ERRORS`] by the
    /// test below, so adding a type to the `typed_errors!` registry without a
    /// sample here fails the build's tests.
    fn samples() -> Vec<(&'static str, anyhow::Error, ExitCode)> {
        vec![
            (
                "BuckError",
                BuckError::UnrepresentableBinName {
                    package: "pkg@1.0.0".into(),
                    name: "bang!".into(),
                }
                .into(),
                ExitCode::InputInvalid,
            ),
            (
                "CliError",
                CliError::Unimplemented {
                    verb: "vendor".into(),
                    stage: "S3".into(),
                }
                .into(),
                ExitCode::Unimplemented,
            ),
            (
                "ConfigError",
                ConfigError::NoPlatforms.into(),
                ExitCode::InputInvalid,
            ),
            (
                "DeriveError",
                DeriveError::NoUsablePlatforms {
                    axis: "os",
                    warnings: vec![],
                }
                .into(),
                ExitCode::InputInvalid,
            ),
            (
                "LockError",
                LockError::PatchedDependencies.into(),
                ExitCode::InputInvalid,
            ),
            (
                "ScriptGateError",
                ScriptGateError {
                    packages: vec!["esbuild@0.23.0".into()],
                    allow_line: vec!["esbuild".into()],
                }
                .into(),
                ExitCode::InputInvalid,
            ),
            (
                "VendorError",
                VendorError::NetworkDisabled {
                    key: "left-pad@1.3.0".to_string(),
                    url: "https://registry.npmjs.org/left-pad/-/left-pad-1.3.0.tgz".to_string(),
                }
                .into(),
                ExitCode::InputInvalid,
            ),
            (
                "FixupError",
                FixupError::UnknownKey {
                    path: PathBuf::from("fixups/x/fixups.toml"),
                    key: "bogus".into(),
                    section: None,
                }
                .into(),
                ExitCode::InputInvalid,
            ),
            (
                "WorkspaceError",
                WorkspaceError::ManifestInvalid {
                    path: "packages/lib/package.json".into(),
                    reason: "no `name`".into(),
                }
                .into(),
                ExitCode::InputInvalid,
            ),
            (
                "RegistryError",
                RegistryError::NetworkDisabled {
                    registry: "github.com/o/r".into(),
                    sha: None,
                    cache_path: None,
                }
                .into(),
                ExitCode::InputInvalid,
            ),
        ]
    }

    /// Q2/1: registration used to be two hand-maintained downcast chains, and
    /// registering in only one of them silently produced either a diagnostic
    /// with no `code`/`help` or an exit of 1. `classify` returns both halves
    /// from one registry; this pins that both halves are real for every
    /// registered type.
    #[test]
    fn every_registered_error_classifies_with_a_code_and_an_exit_code() {
        for (name, err, want) in samples() {
            let (diag, code) = classify(&err)
                .unwrap_or_else(|| panic!("{name} is registered but does not classify"));
            assert_eq!(code, want, "{name} exit code");
            assert_ne!(
                code,
                ExitCode::Internal,
                "{name} must not fall through to the unclassified code"
            );
            assert!(
                diag.code().is_some(),
                "{name} must render with a diagnostic code"
            );
            assert!(
                render(diag).contains(&diag.code().unwrap().to_string()),
                "{name}'s code must reach the rendered output"
            );
        }
    }

    #[test]
    fn the_samples_cover_the_whole_registry() {
        let covered: Vec<&str> = samples().into_iter().map(|(n, _, _)| n).collect();
        assert_eq!(
            covered, REGISTERED_ERRORS,
            "every type in the `typed_errors!` registry needs a sample above"
        );
    }

    #[test]
    fn required_dependency_excluded_names_all_three_parties() {
        let w = PlatformWarning::RequiredDependencyExcluded {
            dependent: "my-app@1.0.0".into(),
            target: "fsevents@2.3.3".into(),
            platform: "linux-x64-gnu".into(),
        };
        let msg = w.to_string();
        assert!(msg.contains("my-app@1.0.0"), "names the dependent: {msg}");
        assert!(msg.contains("fsevents@2.3.3"), "names the target: {msg}");
        assert!(msg.contains("linux-x64-gnu"), "names the platform: {msg}");
    }

    /// Fires once for the whole set, not once per package: on the committed
    /// fixture a per-package warning would print ~60 times and train the
    /// user to ignore warnings.
    #[test]
    fn excluded_everywhere_aggregates_into_one_message() {
        let w = PlatformWarning::ExcludedEverywhere {
            packages: vec![
                "@esbuild/aix-ppc64@0.25.12".into(),
                "@esbuild/sunos-x64@0.25.12".into(),
            ],
            platforms: vec!["linux-x64-gnu".into(), "darwin-arm64".into()],
        };
        let msg = w.to_string();
        assert!(msg.contains("@esbuild/aix-ppc64@0.25.12"), "{msg}");
        assert!(msg.contains("@esbuild/sunos-x64@0.25.12"), "{msg}");
        assert!(msg.contains("2 package(s)"), "states how many: {msg}");
    }

    /// On the real fixture this renders 78 package names as one unwrapped
    /// paragraph, which is unreadable. Cap the inline list at 10, still
    /// stating the full count.
    #[test]
    fn excluded_everywhere_caps_the_inline_list_but_keeps_the_full_count() {
        let packages: Vec<String> = (0..15).map(|i| format!("pkg-{i}@1.0.0")).collect();
        let w = PlatformWarning::ExcludedEverywhere {
            packages: packages.clone(),
            platforms: vec!["linux-x64-gnu".into()],
        };
        let msg = w.to_string();
        assert!(msg.contains("15 package(s)"), "full count: {msg}");
        for p in &packages[..10] {
            assert!(msg.contains(p.as_str()), "first 10 listed: {msg}");
        }
        for p in &packages[10..] {
            assert!(!msg.contains(p.as_str()), "not listed past the cap: {msg}");
        }
        assert!(msg.contains("…and 5 more"), "{msg}");
    }

    #[test]
    fn platform_warnings_render_at_warning_severity_with_a_code() {
        let w1 = PlatformWarning::RequiredDependencyExcluded {
            dependent: "a@1".into(),
            target: "b@2".into(),
            platform: "p".into(),
        };
        assert_eq!(w1.severity(), Some(miette::Severity::Warning));
        assert!(w1.code().is_some(), "every diagnostic carries a code");
        let out1 = render(&w1);
        assert!(
            out1.contains("pudu::platform::required_dependency_excluded"),
            "{out1}"
        );
        assert!(out1.contains("fixup"), "{out1}");

        let w2 = PlatformWarning::ExcludedEverywhere {
            packages: vec!["b@2".into()],
            platforms: vec!["p".into()],
        };
        assert_eq!(w2.severity(), Some(miette::Severity::Warning));
        assert!(w2.code().is_some(), "every diagnostic carries a code");
        let out2 = render(&w2);
        assert!(
            out2.contains("pudu::platform::excluded_everywhere"),
            "{out2}"
        );
        assert!(out2.contains("generated target"), "{out2}");
    }
}
