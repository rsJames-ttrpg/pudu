//! `pudu.bzl` — the generated macro file.
//!
//! Static text. Nothing is interpolated, so this file is byte-identical in
//! every project and carries none of `format.rs`'s escaping risk.

const BODY: &str = concat!(
    r##"
load("@prelude//:rules.bzl", "http_file")

# `NodeToolchainInfo` is defined in `toolchains.bzl`, which `pudu init` writes
# into this same directory. That file is user-owned ("Safe to edit"), so this
# load is a contract between a generated file and a user-editable one.
load(":toolchains.bzl", "NodeToolchainInfo")

def npm_package(name, url, sha256, size, bin = {}, visibility = None, labels = [], overlay = None):
    """One registry tarball: downloaded and verified by Buck, unpacked by pudu.

    Two targets. `<name>.tgz` is the download: `http_file` checks `sha256` and
    `size_bytes`. `<name>` is a directory that IS the package root, with a
    `[bin/<bin name>]` sub-target per declared bin.

    The prelude's `http_archive` is not used. Its fixed `tar` command trusts
    the modes recorded in the archive, so a package that records a directory
    without its execute bit unpacks into a directory nothing can enter; and its
    `strip_prefix` is interpolated unquoted into a shell, while an archive's
    top-level name is third-party data that can hold a space (`@types/node`
    unpacks to `node v22.20`). `extract.cjs` instead drops the first path
    component by position, whatever it is called, writes regular files only,
    and normalises every mode — pnpm's and npm's behaviour.

    `sha512` is not passed: Buck2 verifies sha1 or sha256 only. The lockfile's
    sha512 is verified by `pudu vendor` and recorded in packages.toml.

    `labels` goes on the package target. `overlay` is a source directory
    (`fixups/<name>/<dir>`, beside this file's `BUCK`) whose files are written
    over the unpacked package by the same action.
    """
    http_file(
        name = name + ".tgz",
        urls = [url],
        sha256 = sha256,
        size_bytes = size,
    )
    _npm_package_dir(
        name = name,
        archive = ":" + name + ".tgz",
        bin = bin,
        overlay = overlay,
        labels = labels,
        visibility = visibility or ["PUBLIC"],
    )

_EXTRACT = r'''
"##,
    include_str!("scripts/extract.cjs"),
    r##"'''

def _npm_package_dir_impl(ctx):
    """Runs `extract.cjs` on the archive; the output directory is the package.

    The archive path, the bin paths and the overlay directory reach the script
    as a JSON manifest, so nothing a package supplies is ever interpolated into
    a command line. The overlay is an ordinary source: editing a file in it
    changes the manifest's input and rebuilds the package.

    A tree takes its packages as `exec_dep`s: a package's content does not
    depend on the configuration, so every tree reaches it in the execution
    configuration and it is downloaded and unpacked once. A transition cannot
    do this, because buck2's execution-platform marking survives one. `archive`
    is an `exec_dep` too, which lets a package built directly share that
    download.
    """
    out = ctx.actions.declare_output("package", dir = True)
    extractor = ctx.actions.write("extract.cjs", _EXTRACT)
    manifest = ctx.actions.write_json(
        "extract_manifest.json",
        {
            "archive": ctx.attrs.archive[DefaultInfo].default_outputs[0],
            "bins": sorted(ctx.attrs.bin.values()),
            "overlay": ctx.attrs.overlay,
        },
        with_inputs = True,
    )
    node = ctx.attrs._node_toolchain[NodeToolchainInfo].node
    ctx.actions.run(
        cmd_args(node, extractor, manifest, out.as_output()),
        category = "npm_package",
    )
    return [DefaultInfo(
        default_output = out,
        sub_targets = {
            "bin/" + bin_name: [DefaultInfo(default_output = out.project(bin_path))]
            for bin_name, bin_path in ctx.attrs.bin.items()
        },
    )]

_npm_package_dir = rule(
    impl = _npm_package_dir_impl,
    attrs = {
        "archive": attrs.exec_dep(),
        "bin": attrs.dict(attrs.string(), attrs.string(), default = {}),
        "labels": attrs.list(attrs.string(), default = []),
        "overlay": attrs.option(attrs.source(allow_directory = True), default = None),
        "_node_toolchain": attrs.toolchain_dep(default = "toolchains//:node"),
    },
)

_BUILD_TREE = r'''
"##,
    include_str!("scripts/build_tree.cjs"),
    r##"'''

NodeModulesInfo = provider(
    doc = """What a `node_modules_tree` asks of whatever runs Node with it.

    `env` maps each variable to its value (a string, or an `attrs.arg()` that
    holds `$(location ...)`), and `extra` lists the outputs of the tree's
    `extra_deps`. A rule that is handed a tree reads this when the dependency
    carries it; a `node_modules` that is some other directory target has none.
    """,
    fields = ["env", "extra"],
)

def _node_modules_tree_impl(ctx):
    """One importer's node_modules, shaped exactly like pnpm's.

    This cannot be a `filegroup`. `copy = False` calls `symlinked_dir`, which
    makes every store leaf a symlink out of the tree; Node realpaths through
    those and sibling lookup escapes with `Cannot find module`. `copy = True`
    fails oppositely, flattening the symlink pnpm's isolation depends on. The
    real shape needs real directories and intra-tree relative symlinks from
    one action, which no `filegroup` mode provides.

    Inputs arrive as a JSON manifest, so no package name, archive root or bin
    path is ever interpolated into a command line.

    `copies` (npm packages) are `exec_dep`s: their content does not depend on
    the configuration, so each is built once in the execution configuration
    however many trees use it. `workspace_copies` are ordinary deps, because a
    workspace target may be a build result that depends on the platform. The
    tree itself is still built once per configuration.

    `runtime_env` and `extra_deps` come from the fixups of the packages the
    tree places. They change nothing in `node_modules`; they travel in
    `NodeModulesInfo` to the targets that run Node with the tree.
    """
    out = ctx.actions.declare_output("node_modules", dir = True)
    builder = ctx.actions.write("build_tree.cjs", _BUILD_TREE)
    copies = {
        dest: dep[DefaultInfo].default_outputs[0]
        for dest, dep in ctx.attrs.copies.items()
    }
    for dest, dep in ctx.attrs.workspace_copies.items():
        copies[dest] = dep[DefaultInfo].default_outputs[0]
    manifest = ctx.actions.write_json(
        "tree_manifest.json",
        {"copies": copies, "links": ctx.attrs.links},
        with_inputs = True,
    )
    node = ctx.attrs._node_toolchain[NodeToolchainInfo].node
    ctx.actions.run(
        cmd_args(node, builder, manifest, out.as_output()),
        category = "node_modules_tree",
    )
    extra = []
    for dep in ctx.attrs.extra_deps:
        extra.extend(dep[DefaultInfo].default_outputs)
        extra.extend(dep[DefaultInfo].other_outputs)
    return [
        DefaultInfo(default_output = out),
        NodeModulesInfo(env = ctx.attrs.runtime_env, extra = extra),
    ]

node_modules_tree = rule(
    impl = _node_modules_tree_impl,
    attrs = {
        "copies": attrs.dict(attrs.string(), attrs.exec_dep(), default = {}),
        "workspace_copies": attrs.dict(attrs.string(), attrs.dep(), default = {}),
        "links": attrs.dict(attrs.string(), attrs.string(), default = {}),
        "runtime_env": attrs.dict(attrs.string(), attrs.arg(), default = {}),
        "extra_deps": attrs.list(attrs.dep(), default = []),
        "_node_toolchain": attrs.toolchain_dep(default = "toolchains//:node"),
    },
)

def _workspace_package_impl(ctx):
    """A workspace package's directory, as it would be published.

    Each source sits at its path relative to the package, so `package.json`
    is at the top when it is listed. `node_modules_tree` copies this directory
    into the store as it copies an extracted archive; any other rule whose
    default output is the package directory serves as well, so a package can
    be a build result instead.

    The files are copies, not symlinks. A symlinked source points out of the
    tree into the working copy, Node realpaths through it, and a `require`
    from the package then searches the working copy's `node_modules` rather
    than the store's.
    """
    out = ctx.actions.copied_dir(
        "package",
        {src.short_path: src for src in ctx.attrs.srcs},
    )
    return [DefaultInfo(default_output = out)]

workspace_package = rule(
    impl = _workspace_package_impl,
    attrs = {
        "srcs": attrs.list(attrs.source(), default = []),
    },
)

_BUILD_APP = r'''
"##,
    include_str!("scripts/build_app.cjs"),
    r##"'''

def _node_app_dir(ctx):
    """The runnable directory: first-party sources plus a node_modules of links.

    Node finds `node_modules` by walking up from the main module's directory,
    so the sources and the store have to meet. They meet here. The sources
    are real files, so relative `require`s between them work; `node_modules`
    is a real directory holding one relative symlink per top-level entry of
    the tree (a real `@scope` directory holds one per package). Node
    realpaths each link *into* the genuine store where `.pnpm` isolation
    holds. A tool that adds a new top-level entry, such as `.cache`, writes
    into this app's own output and not the tree shared by every target; a
    write inside a package directory still reaches the tree.
    """
    tree = ctx.attrs.node_modules[DefaultInfo].default_outputs[0]
    app = ctx.actions.declare_output("app", dir = True)
    builder = ctx.actions.write("build_app.cjs", _BUILD_APP)
    copies = {src.short_path: src for src in ctx.attrs.srcs}
    manifest = ctx.actions.write_json(
        "app_manifest.json",
        {
            "copies": copies,
            # `relative_to = (app, 0)` makes the path relative to the app
            # directory itself. One level off and the links dangle, which
            # builds clean and fails only when Node runs.
            "node_modules": cmd_args(tree, relative_to = (app, 0)),
        },
        with_inputs = True,
    )
    node = ctx.attrs._node_toolchain[NodeToolchainInfo].node
    ctx.actions.run(
        cmd_args(node, builder, manifest, app.as_output()),
        category = "node_app",
    )
    return app, tree

def _tree_runtime(ctx):
    """The environment and extra outputs a pudu tree carries; none otherwise."""
    dep = ctx.attrs.node_modules
    if NodeModulesInfo in dep:
        return dep[NodeModulesInfo].env, dep[NodeModulesInfo].extra
    return {}, []

def _node_launcher(ctx, app, env):
    """The `#!/bin/sh` wrapper that runs the app's main module.

    `main` is interpolated into a shell script, so it is single-quoted here,
    embedded `'` and all. It is first-party text from the user's own BUCK
    file rather than package-supplied data, so the exposure is small — but a
    `main` holding a space is an ordinary typo, and quoting turns it into a
    plain "no such file" instead of a split command line. This is the same
    hazard the whole `strip_prefix`-and-JSON-manifest design exists to avoid;
    leaving one unquoted interpolation behind would only invite the next
    reader to add another.

    `env` is the tree's `runtime_env`. Each variable is set only when the
    process does not already have it (`${NAME+x}` is empty only for an unset
    variable, so one that is set but empty stays), and its value is single
    quoted, so it reaches Node byte for byte.

    Buck writes every artifact's path relative to the project root, but
    `buck2 run` starts the script in the caller's directory, which Node must
    keep as its own. So the script finds the root by going up from its own
    path under buck-out, in a subshell, and the app, a Node that is an
    artifact and each `$(location ...)` in a value are joined to it. A copy of
    the script, or a symlink to it, is somewhere else, so the app is not under
    the root it finds; the root is then the current directory, which makes a
    copy run from the project root work. A copy run from anywhere else is
    unsupported. The check is for the app's directory and not for `main`,
    which Node may resolve (`src/index` to `src/index.js`).

    `absolute_prefix` marks artifacts only: a Node that is a command name or
    an absolute path is a plain string and stays as it is.

    Returns the script and the artifacts its arguments name; `write` hands
    those back separately once it is allowed arguments, so the caller must
    list them with the rest of what the launcher needs.
    """
    node = ctx.attrs._node_toolchain[NodeToolchainInfo].node
    main = ctx.attrs.main.replace("'", "'\\''")
    defaults = [
        cmd_args(
            "[ -n \"${" + name + "+x}\" ] || export " + name + "=",
            # Two steps: the inner one puts the placeholder before each
            # located path, the outer one escapes the value's own quotes and
            # then closes the quotes around the root (`$$` is a literal `$`).
            cmd_args(
                cmd_args(env[name], absolute_prefix = "%PUDU_ROOT%/"),
                replace_regex = [
                    ("'", "'\\''"),
                    ("%PUDU_ROOT%", "'\"$$pudu_root\"'"),
                ],
                format = "'{}'",
            ),
            delimiter = "",
        )
        for name in sorted(env.keys())
    ]
    script = ctx.actions.declare_output("run.sh")
    return ctx.actions.write(
        script,
        cmd_args(
            "#!/bin/sh",
            "set -e",
            # `$0` has no slash under `sh run.sh`. `CDPATH=` keeps `cd` from
            # searching elsewhere and printing.
            cmd_args(ctx.label.project_root, relative_to = (script, 1), format = "pudu_root=$(d=${0%/*}; [ \"$d\" != \"$0\" ] || d=.; CDPATH= cd -- \"$d/{}\" && pwd)"),
            cmd_args(app, format = "[ -e \"$pudu_root\"/'{}' ] || pudu_root=$PWD"),
            defaults,
            cmd_args(
                "exec",
                cmd_args(node, absolute_prefix = "\"$pudu_root\"/"),
                # The app path is quoted along with `main`, so a space
                # anywhere in the word is inert.
                cmd_args(app, format = "\"$pudu_root\"/'{}/" + main + "'"),
                "\"$@\"",
                delimiter = " ",
            ),
            "",
            delimiter = "\n",
        ),
        is_executable = True,
        with_inputs = True,
        # A variable's value may be an `attrs.arg()` holding `$(location ...)`.
        allow_args = True,
    )

def _node_binary_impl(ctx):
    app, tree = _node_app_dir(ctx)
    env, extra = _tree_runtime(ctx)
    launcher, associated = _node_launcher(ctx, app, env)

    # The tree is reached through a symlink that leaves the app output, so
    # buck2 has no structural edge to it. It must be named in both places or
    # it is not materialized and the link dangles. The tree's extra outputs
    # are named the same way.
    needed = [app, tree] + extra + associated
    return [
        DefaultInfo(default_output = launcher, other_outputs = needed),
        RunInfo(args = cmd_args(launcher, hidden = needed)),
    ]

def _node_test_impl(ctx):
    app, tree = _node_app_dir(ctx)
    env, extra = _tree_runtime(ctx)
    launcher, associated = _node_launcher(ctx, app, env)
    needed = [app, tree] + extra + associated
    return [
        DefaultInfo(default_output = launcher, other_outputs = needed),
        RunInfo(args = cmd_args(launcher, hidden = needed)),
        ExternalRunnerTestInfo(
            type = "node",
            command = [cmd_args(launcher, hidden = needed)],
        ),
    ]

_NODE_ATTRS = {
    "main": attrs.string(),
    "node_modules": attrs.dep(),
    "srcs": attrs.list(attrs.source(), default = []),
    "_node_toolchain": attrs.toolchain_dep(default = "toolchains//:node"),
}

node_binary = rule(impl = _node_binary_impl, attrs = _NODE_ATTRS)

node_test = rule(impl = _node_test_impl, attrs = _NODE_ATTRS)

_NODE_RUN = r'''
"##,
    include_str!("scripts/node_run.cjs"),
    r##"'''

def _node_run_impl(ctx):
    """Build steps (a bundler, a type checker) run against a node_modules tree.

    `node_modules` is an `exec_dep`: under a `configured_alias` to arm64 a
    tree's per-platform `alias` still resolves for the machine running the
    action, so an arm64 image built on x86_64 runs x86_64 native build tools.
    A hand-written `genrule` that symlinks the tree in gets the target
    platform's tree, and lets the tools write into it.

    The steps run in a scratch directory inside the action: the sources
    copied in at their package-relative paths, and a `node_modules` that is a
    real directory of links to the tree's top-level entries. A tool that
    creates a top-level entry, such as `node_modules/.cache`, writes into
    scratch. Any other write into the tree (into a package, say) is detected
    afterwards and fails the action: created entries are removed, and the
    message names what changed.
    Steps, environment and paths travel as a JSON manifest, and no step goes
    through a shell. A Node script is run by the toolchain's Node; a shell
    script or native executable is executed directly.

    The tree's `runtime_env` is set for every step (the manifest's `tree_env`);
    the target's own `env` wins over it, name by name, in the runner. The
    tree's extra outputs are inputs of the action.
    """
    tree = ctx.attrs.node_modules[DefaultInfo].default_outputs[0]
    out = ctx.actions.declare_output("out", ctx.attrs.out)
    runner = ctx.actions.write("node_run.cjs", _NODE_RUN)
    env, extra = _tree_runtime(ctx)
    # A located path is relative to the project root, and the steps run
    # somewhere else. The placeholder before each one is replaced by the
    # runner with the project root it was started in.
    tree_env = {
        name: cmd_args(value, absolute_prefix = "%PUDU_ROOT%/")
        for name, value in env.items()
    }
    manifest = ctx.actions.write_json(
        "node_run_manifest.json",
        {
            "srcs": {src.short_path: src for src in ctx.attrs.srcs},
            "node_modules": tree,
            "steps": ctx.attrs.steps,
            "tree_env": tree_env,
            "env": ctx.attrs.env,
            "out": ctx.attrs.out,
        },
        with_inputs = True,
    )
    node = ctx.attrs._node_toolchain[NodeToolchainInfo].node
    ctx.actions.run(
        cmd_args(node, runner, manifest, out.as_output(), hidden = extra),
        category = "node_run",
    )
    return [DefaultInfo(default_output = out)]

node_run = rule(
    impl = _node_run_impl,
    attrs = {
        "srcs": attrs.list(attrs.source()),
        "node_modules": attrs.exec_dep(),
        "steps": attrs.list(attrs.list(attrs.string())),
        "env": attrs.dict(attrs.string(), attrs.string(), default = {}),
        "out": attrs.string(),
        "_node_toolchain": attrs.toolchain_dep(default = "toolchains//:node"),
    },
)
"##
);

/// The package extractor (spec §3.3), spliced into `pudu.bzl` and written by
/// `npm_package`'s extraction rule as `extract.cjs`.
pub const EXTRACT_CJS: &str = include_str!("scripts/extract.cjs");

/// The tree builder, spliced into `pudu.bzl` and written by
/// `node_modules_tree` as `build_tree.cjs`.
pub const BUILD_TREE_CJS: &str = include_str!("scripts/build_tree.cjs");

/// The app builder, spliced into `pudu.bzl` and written by `node_binary` and
/// `node_test` as `build_app.cjs`.
pub const BUILD_APP_CJS: &str = include_str!("scripts/build_app.cjs");

/// The build-step runner, spliced into `pudu.bzl` and written by `node_run`
/// as `node_run.cjs`.
pub const NODE_RUN_CJS: &str = include_str!("scripts/node_run.cjs");

/// The label `BODY` is written with; [`render`] swaps it for the configured
/// one. It is also `[buck] node_toolchain`'s default.
const TOOLCHAIN_ATTR: &str = "attrs.toolchain_dep(default = \"toolchains//:node\")";

/// `pudu.bzl`, with every rule taking Node from `node_toolchain`
/// (`[buck] node_toolchain` in `pudu.toml`).
///
/// `toolchain_bzl` (`[buck] toolchain_bzl`) is where `NodeToolchainInfo` is
/// loaded from; `None` is the `toolchains.bzl` in the same directory. Two
/// generated trees that load it from one shared file agree on the provider,
/// so one Node toolchain target can serve both.
pub fn render(node_toolchain: &str, toolchain_bzl: Option<&str>) -> String {
    use crate::buck::format::starlark_string;
    let attr = format!(
        "attrs.toolchain_dep(default = {})",
        starlark_string(node_toolchain)
    );
    let mut body = BODY.replace(TOOLCHAIN_ATTR, &attr);
    if let Some(label) = toolchain_bzl {
        body = body.replace(LOCAL_TOOLCHAIN_LOAD, &shared_toolchain_load(label));
    }
    format!("{}{}", crate::buck::HEADER, body)
}

/// The comment and `load` that `BODY` carries for a tree with its own
/// `toolchains.bzl`.
const LOCAL_TOOLCHAIN_LOAD: &str = r#"# `NodeToolchainInfo` is defined in `toolchains.bzl`, which `pudu init` writes
# into this same directory. That file is user-owned ("Safe to edit"), so this
# load is a contract between a generated file and a user-editable one.
load(":toolchains.bzl", "NodeToolchainInfo")
"#;

fn shared_toolchain_load(label: &str) -> String {
    format!(
        "# `NodeToolchainInfo` is loaded from the file `[buck] toolchain_bzl` names in\n\
         # pudu.toml, so that every generated tree loading it from there shares one\n\
         # provider, and one Node toolchain target can serve them all.\n\
         load({}, \"NodeToolchainInfo\")\n",
        crate::buck::format::starlark_string(label)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every script pudu writes into an action is `.cjs`. A project whose
    /// root `package.json` says `"type": "module"` makes Node read a `.js`
    /// file as ESM, where `require` does not exist; `.cjs` is CommonJS
    /// whatever the nearest `package.json` says.
    #[test]
    fn no_action_script_is_named_dot_js() {
        let s = render("toolchains//:node", None);
        let calls: Vec<&str> = s
            .match_indices("actions.write(")
            .map(|(i, _)| s[i..].lines().next().unwrap())
            .collect();
        assert!(!calls.is_empty(), "pudu.bzl writes no scripts at all");
        for call in calls {
            assert!(!call.contains(".js\""), "a script named .js: {call}");
        }
    }

    /// Starlark drops the backslash of an escaped quote even in a raw
    /// string, so `\'` in a script reaches Node as a bare `'` and ends a
    /// JavaScript string early: a syntax error that only a buck2 build shows.
    #[test]
    fn no_script_escapes_a_quote_with_a_backslash() {
        for script in [EXTRACT_CJS, BUILD_TREE_CJS, BUILD_APP_CJS, NODE_RUN_CJS] {
            assert!(!script.contains("\\'"));
            assert!(!script.contains("\\\""));
        }
    }

    /// The scripts sit inside Starlark `'''` strings; one containing that
    /// sequence would end the string early and the file would not parse.
    #[test]
    fn no_script_contains_a_starlark_triple_quote() {
        for script in [EXTRACT_CJS, BUILD_TREE_CJS, BUILD_APP_CJS, NODE_RUN_CJS] {
            assert!(!script.contains("'''"));
        }
    }

    #[test]
    fn the_macro_file_opens_with_the_generated_banner() {
        assert!(render("toolchains//:node", None).starts_with(crate::buck::HEADER));
    }

    /// A package's archive is an execution dependency, and the manifest reads its output.
    #[test]
    fn a_package_takes_its_archive_as_an_exec_dep() {
        let s = render("toolchains//:node", None);
        let attrs = s.split_once("_npm_package_dir = rule(").unwrap().1;
        let attrs = attrs.split_once("\n)\n").unwrap().0;
        assert!(attrs.contains("\"archive\": attrs.exec_dep(),"));
        assert!(s.contains("\"archive\": ctx.attrs.archive[DefaultInfo].default_outputs[0],"));
    }

    /// A tree's npm packages are execution dependencies; workspace packages are not.
    #[test]
    fn a_tree_takes_its_members_as_exec_deps() {
        let s = render("toolchains//:node", None);
        let attrs = s.split_once("node_modules_tree = rule(").unwrap().1;
        let attrs = attrs.split_once("\n)\n").unwrap().0;
        assert!(
            attrs.contains(
                "\"copies\": attrs.dict(attrs.string(), attrs.exec_dep(), default = {}),"
            )
        );
    }

    /// Workspace targets may be build results, so they follow the tree's configuration.
    #[test]
    fn a_tree_takes_workspace_packages_as_plain_deps() {
        let s = render("toolchains//:node", None);
        let attrs = s.split_once("node_modules_tree = rule(").unwrap().1;
        let attrs = attrs.split_once("\n)\n").unwrap().0;
        assert!(attrs.contains(
            "\"workspace_copies\": attrs.dict(attrs.string(), attrs.dep(), default = {}),"
        ));
    }

    /// The prelude's `http_archive` runs a fixed `tar` that trusts archive
    /// modes, and interpolates `strip_prefix` unquoted into a shell (spec
    /// §1.1, §3). Neither may come back.
    ///
    /// Asserts on the call and the attribute assignment, not the bare words:
    /// the docstring names both deliberately, so that a maintainer grepping
    /// for them finds the reason they are absent.
    #[test]
    fn the_macro_does_not_use_http_archive_or_strip_prefix() {
        let s = render("toolchains//:node", None);
        assert!(
            !s.contains("http_archive("),
            "pudu.bzl must not call http_archive"
        );
        assert!(
            !s.contains("strip_prefix ="),
            "pudu.bzl must never pass strip_prefix"
        );
    }

    #[test]
    fn the_download_is_an_http_file_checked_by_hash_and_size() {
        let s = render("toolchains//:node", None);
        assert!(s.contains("http_file(\n        name = name + \".tgz\","));
        assert!(s.contains("sha256 = sha256,"));
        assert!(s.contains("size_bytes = size,"));
    }

    /// The extraction's output directory is the package root, so there is
    /// nothing for a `[root]` sub-target to point at — and the macro no longer
    /// takes the archive's top-level name at all.
    #[test]
    fn there_is_no_root_sub_target_or_root_parameter() {
        let s = render("toolchains//:node", None);
        assert!(
            s.contains("def npm_package(name, url, sha256, size, bin = {}, visibility = None, labels = [], overlay = None):")
        );
        assert!(!s.contains("\"root\""));
    }

    #[test]
    fn bin_sub_targets_project_into_the_extracted_package() {
        let s = render("toolchains//:node", None);
        assert!(s.contains(
            "\"bin/\" + bin_name: [DefaultInfo(default_output = out.project(bin_path))]"
        ));
    }

    #[test]
    fn the_extractor_runs_under_the_node_toolchain_with_a_manifest() {
        let s = render("toolchains//:node", None);
        let rule = s
            .split_once("def _npm_package_dir_impl(ctx):")
            .expect("the extraction rule must be defined")
            .1
            .split_once("_npm_package_dir = rule(")
            .unwrap()
            .0;
        assert!(rule.contains("ctx.actions.write(\"extract.cjs\", _EXTRACT)"));
        assert!(rule.contains("ctx.attrs._node_toolchain[NodeToolchainInfo].node"));
        assert!(rule.contains("with_inputs = True"));
        assert!(rule.contains("cmd_args(node, extractor, manifest, out.as_output())"));
    }

    /// The scripts are spliced in verbatim, so a backslash in one (a regex,
    /// say) must reach Node as written. Only a raw string guarantees that.
    #[test]
    fn every_script_sits_in_a_raw_string() {
        let s = render("toolchains//:node", None);
        for name in ["_EXTRACT", "_BUILD_TREE", "_BUILD_APP", "_NODE_RUN"] {
            assert!(s.contains(&format!("{name} = r'''\n")), "{name}");
        }
    }

    #[test]
    fn sha512_is_not_passed_to_http_file() {
        // Buck2 cannot verify sha512 (design §4). It is verified at vendor
        // time and kept in packages.toml for audit. The docstring mentions
        // it; only the attribute is forbidden.
        assert!(!render("toolchains//:node", None).contains("sha512 ="));
    }

    #[test]
    fn the_macro_documents_why_http_archive_is_not_used() {
        // The absence is the whole point of the design; an undocumented
        // absence invites a future maintainer to add it back.
        let out = render("toolchains//:node", None);
        assert!(out.contains("http_archive"), "the docstring must name it");
        assert!(out.contains("strip_prefix"), "and the shell hazard");
        assert!(out.contains("node v22.20"), "with the concrete case");
        assert!(out.contains("execute bit"), "and the mode hazard");
    }

    #[test]
    fn the_file_is_constant() {
        // No interpolation of any kind, so there is no escaping risk here and
        // the file is byte-identical across every project.
        assert_eq!(
            render("toolchains//:node", None),
            render("toolchains//:node", None)
        );
    }

    #[test]
    fn the_tree_rule_is_defined() {
        let s = render("toolchains//:node", None);
        assert!(s.contains("node_modules_tree = rule("));
        assert!(s.contains("ctx.actions.declare_output(\"node_modules\", dir = True)"));
    }

    #[test]
    fn the_tree_rule_takes_node_from_the_toolchain() {
        let s = render("toolchains//:node", None);
        assert!(s.contains("load(\":toolchains.bzl\", \"NodeToolchainInfo\")"));
        assert!(s.contains("attrs.toolchain_dep(default = \"toolchains//:node\")"));
    }

    /// Package names, archive roots and bin paths reach the builder as JSON,
    /// never as command-line arguments. This is what retires the `strip_prefix`
    /// hazard class (S4 §1.4) by construction rather than by escaping.
    #[test]
    fn tree_inputs_travel_as_a_manifest_not_as_arguments() {
        let s = render("toolchains//:node", None);
        assert!(s.contains("ctx.actions.write_json("));
        assert!(s.contains("with_inputs = True"));
    }

    /// pnpm's own strategy, and what makes a tree cost O(entries) rather than
    /// O(bytes). The copy fallback covers a cross-filesystem buck-out.
    #[test]
    fn the_builder_hardlinks_with_a_copy_fallback() {
        let s = render("toolchains//:node", None);
        assert!(s.contains("fs.linkSync"));
        assert!(s.contains("fs.copyFileSync"));
    }

    #[test]
    fn the_macro_documents_why_the_tree_is_not_a_filegroup() {
        let s = render("toolchains//:node", None);
        assert!(
            s.contains("filegroup"),
            "the docstring must say why the obvious rule does not work, \
             or the next reader will try it again"
        );
    }

    /// A workspace package's directory is assembled by Buck itself, so the
    /// rule runs no Node and takes no toolchain; its only attribute is
    /// `srcs` (Buck adds `name` and `visibility`).
    #[test]
    fn the_workspace_package_rule_is_defined() {
        let s = render("toolchains//:node", None);
        let rule = s
            .split_once("def _workspace_package_impl(ctx):")
            .expect("workspace_package's implementation must be defined")
            .1;
        let (body, attrs) = rule
            .split_once("workspace_package = rule(")
            .expect("workspace_package must be a rule");
        assert!(
            body.contains("ctx.actions.copied_dir("),
            "the package directory must hold copies, not symlinks"
        );
        assert!(body.contains("{src.short_path: src for src in ctx.attrs.srcs}"));
        let attrs = attrs.split_once("\n)\n").unwrap().0;
        assert!(
            attrs.contains("\"srcs\": attrs.list(attrs.source(), default = []),"),
            "{attrs}"
        );
        assert_eq!(attrs.matches("attrs.").count(), 2, "only srcs: {attrs}");
        assert!(!attrs.contains("_node_toolchain"), "{attrs}");
    }

    #[test]
    fn node_binary_is_defined() {
        let s = render("toolchains//:node", None);
        assert!(s.contains("node_binary = rule("));
        assert!(s.contains("node_test = rule("));
    }

    /// The tree is reached through a symlink that leaves the app output, which
    /// is a dependency buck2 does not track structurally. Absent from either
    /// place, buck2 does not materialize it and the link dangles — and a
    /// dangling link builds clean (S5 design §1.3).
    #[test]
    fn node_binary_keeps_the_tree_materialized() {
        let s = render("toolchains//:node", None);
        // The tree stays in the list both places read; the extra outputs join it.
        assert!(s.contains("needed = [app, tree] + extra + associated"));
        assert!(s.contains("other_outputs = needed"));
        assert!(s.contains("hidden = needed"));
    }

    #[test]
    fn node_binary_places_the_tree_link_relative_to_the_app_directory() {
        let s = render("toolchains//:node", None);
        assert!(s.contains("relative_to = (app, 0)"));
    }

    /// `main` reaches a `/bin/sh` script by interpolation — the one place in
    /// the generated Starlark where user text does, since everything a
    /// package supplies travels as a JSON manifest instead.
    #[test]
    fn the_launcher_shell_quotes_main() {
        let s = render("toolchains//:node", None);
        assert!(
            s.contains(r#"main = ctx.attrs.main.replace("'", "'\\''")"#),
            "main must be single-quote escaped before it reaches the script"
        );
        assert!(
            s.contains(r#"cmd_args(app, format = "\"$pudu_root\"/'{}/" + main + "'")"#),
            "and interpolated inside the quotes"
        );
        assert!(
            !s.contains(r#"format = "{}/" + ctx.attrs.main"#),
            "the unquoted form must not come back"
        );
    }

    /// The whole point of `node_run` (spec §7.2): its tree is configured for
    /// the machine running the action, so an arm64 build on x86_64 still runs
    /// x86_64 native build tools. A plain `attrs.dep()` would follow the
    /// target platform through a `configured_alias` (spec §15 finding 2).
    #[test]
    fn pudu_bzl_defines_node_run_with_an_exec_dep() {
        let s = render("toolchains//:node", None);
        let rule = s
            .split_once("def _node_run_impl(ctx):")
            .expect("node_run's implementation must be defined")
            .1;
        let attrs = rule
            .split_once("node_run = rule(")
            .expect("node_run must be a rule")
            .1;
        assert!(attrs.contains("\"node_modules\": attrs.exec_dep(),"));
        assert!(attrs.contains("\"steps\": attrs.list(attrs.list(attrs.string())),"));
        assert!(
            attrs.contains("\"env\": attrs.dict(attrs.string(), attrs.string(), default = {}),")
        );
        assert!(attrs.contains("\"out\": attrs.string(),"));
        assert!(attrs.contains("\"srcs\": attrs.list(attrs.source()),"));
        assert!(rule.contains("ctx.actions.write(\"node_run.cjs\", _NODE_RUN)"));
        assert!(rule.contains("ctx.attrs._node_toolchain[NodeToolchainInfo].node"));
        assert!(rule.contains("with_inputs = True"));
        // Sources map to paths by `short_path`, as `node_binary`'s do.
        assert!(rule.contains("{src.short_path: src for src in ctx.attrs.srcs}"));
    }

    #[test]
    fn node_test_reports_itself_to_the_test_runner() {
        let s = render("toolchains//:node", None);
        assert!(s.contains("ExternalRunnerTestInfo"));
    }

    /// First-party sources are copied, never hardlinked: a hardlink would share
    /// an inode with a file the user is editing, so an in-place write would
    /// mutate a build output.
    ///
    /// The explanation has to sit in the app builder specifically. The tree
    /// builder is the one that *does* hardlink, so a bare search for the word
    /// anywhere in the file passes on `_BUILD_TREE`'s prose alone.
    #[test]
    fn node_binary_documents_why_first_party_sources_are_copied() {
        let s = render("toolchains//:node", None);
        let app = s
            .split_once("_BUILD_APP = ")
            .expect("the app builder script must be defined")
            .1;
        assert!(
            app.contains("never hardlinked"),
            "the app builder must say why it copies"
        );
        assert!(
            app.contains("a file in the user's working tree"),
            "and name the inode it would otherwise share"
        );
    }

    /// `[buck] node_toolchain` used to be parsed, validated and then dropped:
    /// every rule hardcoded `toolchains//:node`.
    #[test]
    fn every_rule_takes_node_from_the_configured_toolchain() {
        let default = render("toolchains//:node", None);
        let rules = default.matches(TOOLCHAIN_ATTR).count();
        assert_eq!(
            rules, 4,
            "npm_package, node_modules_tree, the app rules, node_run"
        );

        let s = render("//build/node:hermetic", None);
        assert!(!s.contains("toolchains//:node"));
        assert_eq!(
            s.matches("attrs.toolchain_dep(default = \"//build/node:hermetic\")")
                .count(),
            rules
        );
    }

    #[test]
    fn a_toolchain_label_is_written_as_a_starlark_string() {
        let s = render("//a:b\"c", None);
        assert!(s.contains("attrs.toolchain_dep(default = \"//a:b\\\"c\")"));
    }

    #[test]
    fn the_provider_is_loaded_from_the_tree_itself_by_default() {
        let s = render("toolchains//:node", None);
        assert_eq!(s.matches(LOCAL_TOOLCHAIN_LOAD).count(), 1);
    }

    /// Two trees each loading their own `toolchains.bzl` have two distinct
    /// `NodeToolchainInfo` types, and no one toolchain target satisfies both.
    #[test]
    fn a_shared_toolchain_file_replaces_the_local_load() {
        let s = render("toolchains//:node", Some("//build/node:toolchains.bzl"));
        assert!(!s.contains("load(\":toolchains.bzl\""));
        assert_eq!(
            s.matches("load(\"//build/node:toolchains.bzl\", \"NodeToolchainInfo\")")
                .count(),
            1
        );
    }

    /// The tree carries its packages' environment and extra targets as
    /// attributes, both empty by default, and returns them in a provider.
    #[test]
    fn a_tree_takes_runtime_env_and_extra_deps_and_returns_a_provider() {
        let s = render("toolchains//:node", None);
        let attrs = s.split_once("node_modules_tree = rule(").unwrap().1;
        let attrs = attrs.split_once("\n)\n").unwrap().0;
        assert!(
            attrs.contains(
                "\"runtime_env\": attrs.dict(attrs.string(), attrs.arg(), default = {}),"
            )
        );
        assert!(attrs.contains("\"extra_deps\": attrs.list(attrs.dep(), default = []),"));
        assert!(s.contains("NodeModulesInfo = provider("));
        assert!(s.contains("NodeModulesInfo(env = ctx.attrs.runtime_env, extra = extra)"));
        // The new attributes sit after `links`; the others are as before.
        assert!(s.contains("\"links\": attrs.dict(attrs.string(), attrs.string(), default = {}),"));
    }

    /// The launcher is started from any directory, so every path Buck gives it
    /// relative to the project root is joined to a root found from `$0`. The
    /// working directory is the caller's: the only `cd` is in a substitution.
    #[test]
    fn the_launcher_finds_the_project_root_from_its_own_path() {
        let s = render("toolchains//:node", None);
        let launcher = s
            .split_once("def _node_launcher(ctx, app, env):")
            .unwrap()
            .1;
        let launcher = launcher.split_once("def _node_binary_impl").unwrap().0;
        assert!(launcher.contains("script = ctx.actions.declare_output(\"run.sh\")"));
        assert!(
            launcher.contains("cmd_args(ctx.label.project_root, relative_to = (script, 1),"),
            "Buck computes the way up from the script's directory"
        );
        assert!(
            launcher.contains(
                r#"format = "pudu_root=$(d=${0%/*}; [ \"$d\" != \"$0\" ] || d=.; CDPATH= cd -- \"$d/{}\" && pwd)""#
            ),
            "and the script follows it from $0, which may have no slash"
        );
        assert!(
            launcher.contains(
                r#"cmd_args(app, format = "[ -e \"$pudu_root\"/'{}' ] || pudu_root=$PWD"),"#
            ),
            "a copy run from the project root finds the app there"
        );
        assert_eq!(launcher.matches("cd --").count(), 1);
        // A Node that is an artifact is prefixed; a command name is a plain
        // string, which `absolute_prefix` leaves alone.
        assert!(launcher.contains(r#"cmd_args(node, absolute_prefix = "\"$pudu_root\"/"),"#));
        assert!(
            !launcher.contains(r#"format = "'{}/""#),
            "nor the bare project-relative app path"
        );
        assert!(launcher.contains(r#"cmd_args(env[name], absolute_prefix = "%PUDU_ROOT%/"),"#));
    }

    /// A variable is set only when the process does not have it, even empty,
    /// and its value is single-quoted, leaving only the root to be expanded.
    #[test]
    fn the_launcher_sets_each_variable_unless_it_is_already_set() {
        let s = render("toolchains//:node", None);
        let launcher = s
            .split_once("def _node_launcher(ctx, app, env):")
            .unwrap()
            .1;
        let launcher = launcher.split_once("def _node_binary_impl").unwrap().0;
        assert!(
            launcher.contains("\"[ -n \\\"${\" + name + \"+x}\\\" ] || export \" + name + \"=\"")
        );
        assert!(launcher.contains(r#"("'", "'\\''"),"#));
        assert!(launcher.contains(r#"("%PUDU_ROOT%", "'\"$$pudu_root\"'"),"#));
        assert!(launcher.contains(r#"format = "'{}'","#));
        assert!(launcher.contains("for name in sorted(env.keys())"));
    }

    /// The extra outputs are hidden inputs and `other_outputs` of both rules;
    /// a `node_modules` without the provider contributes nothing.
    #[test]
    fn the_app_rules_carry_the_trees_extra_outputs() {
        let s = render("toolchains//:node", None);
        assert!(s.contains("if NodeModulesInfo in dep:"));
        assert!(s.contains("    return {}, []"));
        assert_eq!(
            s.matches("needed = [app, tree] + extra + associated")
                .count(),
            2
        );
        assert_eq!(
            s.matches("DefaultInfo(default_output = launcher, other_outputs = needed),")
                .count(),
            2
        );
        assert_eq!(
            s.matches("RunInfo(args = cmd_args(launcher, hidden = needed)),")
                .count(),
            2
        );
        assert!(s.contains("command = [cmd_args(launcher, hidden = needed)],"));
    }

    /// `node_run`: the tree's variables for every step, the target's own
    /// `env` over them, the extra outputs as inputs of the action.
    #[test]
    fn node_run_merges_the_trees_env_under_its_own() {
        let s = render("toolchains//:node", None);
        let rule = s.split_once("def _node_run_impl(ctx):").unwrap().1;
        assert!(rule.contains("env, extra = _tree_runtime(ctx)"));
        assert!(rule.contains("cmd_args(value, absolute_prefix = \"%PUDU_ROOT%/\")"));
        assert!(rule.contains("\"tree_env\": tree_env,"));
        assert!(rule.contains("\"env\": ctx.attrs.env,"));
        assert!(rule.contains("out.as_output(), hidden = extra)"));
    }
}
