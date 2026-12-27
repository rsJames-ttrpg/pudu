//! `node_run.cjs`, the Node script the generated `node_run` rule runs build
//! steps with (spec §7.2), run directly against a pnpm-shaped tree built here.
//!
//! The tree is the shape `build_tree.cjs` produces: a `.pnpm` store of real
//! directories, top-level entries and `.bin` entries that are relative
//! symlinks into it, and a scoped package under a real `@sc/` directory. Its
//! one bin, `tool`, is a small command interpreter, so each test spells its
//! steps as `["tool", <command>, …]`.
//!
//! Node is required. A missing `node` binary fails these tests rather than
//! skipping them, as in `tests/extractor.rs`.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Output;

use pudu::buck::bzl::NODE_RUN_CJS;
use serde_json::{Value, json};

/// The tree's one bin. Every command writes what it observed to a file, so a
/// test can read it back from `out`.
const TOOL_CLI: &str = r#"
const fs = require("fs");
const path = require("path");
const [cmd, ...a] = process.argv.slice(2);
function put(file, text) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, text);
}
switch (cmd) {
  case "write": put(a[0], a[1]); break;
  case "copy": put(a[1], fs.readFileSync(a[0], "utf8") + "+copied"); break;
  case "fail": process.exit(3);
  case "resolve": put(a[1], require.resolve(a[0])); break;
  case "env": put(a[1], String(process.env[a[0]])); break;
  case "cwd": put(a[0], process.cwd()); break;
  case "spawn": {
    const r = require("child_process").spawnSync(a[0], a.slice(1), { stdio: "inherit" });
    process.exit(r.error ? 1 : r.status === null ? 1 : r.status);
  }
  case "lstat": {
    const st = fs.lstatSync(a[0]);
    put(a[1], st.isSymbolicLink() ? "link" : st.isDirectory() ? "dir" : "file");
    break;
  }
  case "require-from-cwd": {
    const p = require.resolve(a[0], { paths: [process.cwd()] });
    put(a[1], require(p) + " " + p);
    break;
  }
  case "write-in-pkg": put(path.join(__dirname, a[0]), a[1]); break;
  case "append-self": fs.appendFileSync(__filename, "\n"); break;
  case "remove-in-pkg": fs.rmSync(path.join(__dirname, a[0])); break;
  case "locked-dir": {
    const d = path.join(__dirname, a[0]);
    put(path.join(d, "f"), "1");
    fs.chmodSync(d, 0o555);
    break;
  }
  case "link-in-pkg": fs.symlinkSync(a[1], path.join(__dirname, a[0])); break;
  default: throw new Error("unknown command " + cmd);
}
"#;

/// A pnpm-shaped tree: `tool` (with a dependency `dep`, reachable only as its
/// sibling in the store) and a scoped package `@sc/pkg`.
fn fake_tree(root: &Path) {
    let w = |rel: &str, body: &str| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    };
    let l = |rel: &str, target: &str| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        symlink(target, p).unwrap();
    };
    let tool = ".pnpm/tool@1.0.0/node_modules/tool";
    w(&format!("{tool}/package.json"), r#"{"name":"tool"}"#);
    w(&format!("{tool}/cli.js"), TOOL_CLI);
    l(
        ".pnpm/tool@1.0.0/node_modules/dep",
        "../../dep@1.0.0/node_modules/dep",
    );
    w(
        ".pnpm/dep@1.0.0/node_modules/dep/package.json",
        r#"{"name":"dep"}"#,
    );
    w(
        ".pnpm/dep@1.0.0/node_modules/dep/index.js",
        "module.exports = 'dep';",
    );
    w(
        ".pnpm/@sc+pkg@1.0.0/node_modules/@sc/pkg/package.json",
        r#"{"name":"@sc/pkg"}"#,
    );
    w(
        ".pnpm/@sc+pkg@1.0.0/node_modules/@sc/pkg/index.js",
        "module.exports = 'scoped';",
    );
    l("tool", ".pnpm/tool@1.0.0/node_modules/tool");
    l("@sc/pkg", "../.pnpm/@sc+pkg@1.0.0/node_modules/@sc/pkg");
    l(".bin/tool", "../.pnpm/tool@1.0.0/node_modules/tool/cli.js");
    let sh = ".pnpm/sh-tool@1.0.0/node_modules/sh-tool/run.sh";
    w(
        sh,
        "#!/bin/sh\nmkdir -p \"$(dirname \"$2\")\" && printf '%s' \"$1\" > \"$2\"\n",
    );
    std::fs::set_permissions(root.join(sh), std::fs::Permissions::from_mode(0o755)).unwrap();
    l(
        ".bin/sh-tool",
        "../.pnpm/sh-tool@1.0.0/node_modules/sh-tool/run.sh",
    );
}

/// One run of the script.
struct Run {
    output: Output,
    root: PathBuf,
    _dir: tempfile::TempDir,
}

impl Run {
    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }

    fn tree(&self) -> PathBuf {
        self.root.join("tree")
    }

    fn scratch(&self) -> PathBuf {
        self.root.join("scratch")
    }

    fn out(&self) -> PathBuf {
        self.root.join("result")
    }

    fn assert_ok(&self) -> &Self {
        assert!(
            self.output.status.success(),
            "node_run.cjs failed:\n{}",
            self.stderr()
        );
        self
    }

    fn assert_failed_naming(&self, needles: &[&str]) {
        assert!(
            !self.output.status.success(),
            "node_run.cjs should have failed"
        );
        for needle in needles {
            assert!(
                self.stderr().contains(needle),
                "stderr should name `{needle}`:\n{}",
                self.stderr()
            );
        }
    }

    /// Reads `rel` inside the copied `out` directory.
    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.out().join(rel)).unwrap()
    }
}

/// The arguments of one run; the tree, sources and paths are filled in by
/// [`node_run`].
struct Spec<'a> {
    srcs: &'a [(&'a str, &'a str)],
    /// Sources that are directories, as another target's output can be:
    /// each is a path in the working directory and the files inside it.
    dir_srcs: &'a [(&'a str, &'a [(&'a str, &'a str)])],
    steps: Value,
    env: Value,
    /// The tree's `runtime_env`, as the manifest's `tree_env` carries it.
    tree_env: Value,
    out: &'a str,
    /// Runs Node by absolute path with `PATH=""`.
    empty_path: bool,
}

impl Default for Spec<'_> {
    fn default() -> Self {
        Spec {
            srcs: &[],
            dir_srcs: &[],
            steps: json!([]),
            env: json!({}),
            tree_env: json!({}),
            out: "out",
            empty_path: false,
        }
    }
}

/// Builds the tree and the sources, writes the manifest and the script to
/// separate places, then runs `node node_run.cjs <manifest> <outPath>` — the
/// script's whole CLI. `{root}` in any step argument becomes the temp root.
fn node_run(spec: Spec) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fake_tree(&root.join("tree"));
    std::fs::create_dir(root.join("scratch")).unwrap();
    let mut srcs = serde_json::Map::new();
    for (i, (rel, body)) in spec.srcs.iter().enumerate() {
        let file = root.join("src").join(i.to_string());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, body).unwrap();
        srcs.insert(rel.to_string(), json!(file));
    }
    for (i, (rel, files)) in spec.dir_srcs.iter().enumerate() {
        let dir = root.join("src-dir").join(i.to_string());
        for (name, body) in *files {
            let file = dir.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, body).unwrap();
        }
        srcs.insert(rel.to_string(), json!(dir));
    }
    let steps: Value = serde_json::from_str(
        &spec
            .steps
            .to_string()
            .replace("{root}", root.to_str().unwrap()),
    )
    .unwrap();
    let manifest = root.join("manifest.json");
    std::fs::write(
        &manifest,
        json!({
            "srcs": srcs,
            "node_modules": root.join("tree"),
            "steps": steps,
            "env": spec.env,
            "tree_env": spec.tree_env,
            "out": spec.out,
            "scratch": root.join("scratch"),
        })
        .to_string(),
    )
    .unwrap();
    let scripts = root.join("scripts");
    std::fs::create_dir(&scripts).unwrap();
    let script = scripts.join("node_run.cjs");
    std::fs::write(&script, NODE_RUN_CJS).unwrap();

    let mut command = if spec.empty_path {
        let node = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|d| d.join("node"))
            .find(|p| p.is_file())
            .expect("node on PATH");
        let mut c = std::process::Command::new(node);
        c.env("PATH", "");
        c
    } else {
        std::process::Command::new("node")
    };
    let output = match command
        .current_dir(&root)
        .arg(&script)
        .arg(&manifest)
        .arg(root.join("result"))
        .output()
    {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => panic!(
            "`node` is not on PATH. The node_run tests need Node 22 \
             (CI installs it with actions/setup-node); they fail rather \
             than skip so that an untested node_run cannot pass CI."
        ),
        Err(e) => panic!("cannot run node: {e}"),
    };
    Run {
        output,
        root,
        _dir: dir,
    }
}

/// Every path under `root`, relative, with its mode bits and — for a
/// symlink — its target, for a byte-for-byte comparison of the tree.
fn listing(root: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, acc: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let mode = meta.permissions().mode() & 0o7777;
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path).unwrap();
                acc.insert(rel, format!("{mode:o} -> {}", target.display()));
            } else if meta.is_dir() {
                acc.insert(format!("{rel}/"), format!("{mode:o}"));
                walk(root, &path, acc);
            } else {
                let body = std::fs::read_to_string(&path).unwrap();
                acc.insert(rel, format!("{mode:o} {body}"));
            }
        }
    }
    let mut acc = BTreeMap::new();
    walk(root, root, &mut acc);
    acc
}

#[test]
fn steps_run_in_order_and_out_is_copied() {
    let run = node_run(Spec {
        srcs: &[("src/in.txt", "hello")],
        steps: json!([
            ["tool", "copy", "src/in.txt", "stage/mid.txt"],
            ["tool", "copy", "stage/mid.txt", "out/final.txt"],
        ]),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(run.read("final.txt"), "hello+copied+copied");
    assert_eq!(
        std::fs::read_dir(run.scratch()).unwrap().count(),
        0,
        "the working directory must be removed afterwards"
    );
}

#[test]
fn a_failing_step_fails_the_action_and_later_steps_do_not_run() {
    let run = node_run(Spec {
        steps: json!([["tool", "fail"], ["tool", "write", "{root}/marker", "ran"]]),
        ..Spec::default()
    });
    run.assert_failed_naming(&["tool fail", "status 3"]);
    assert!(
        !run.root.join("marker").exists(),
        "the step after a failure ran"
    );
    assert!(
        !run.out().exists(),
        "a failed run must not write its output"
    );
}

#[test]
fn a_write_into_node_modules_lands_in_scratch_not_in_the_tree() {
    let before = {
        let dir = tempfile::tempdir().unwrap();
        fake_tree(dir.path());
        listing(dir.path())
    };
    let run = node_run(Spec {
        steps: json!([
            ["tool", "write", "node_modules/.cache/x", "cached"],
            ["tool", "copy", "node_modules/.cache/x", "out/x"],
            ["tool", "cwd", "out/cwd"],
        ]),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(
        run.read("x"),
        "cached+copied",
        "the step read its own write"
    );
    assert_eq!(listing(&run.tree()), before, "the tree was written to");
    let cwd = run.read("cwd");
    assert!(
        !Path::new(&cwd).starts_with(run.tree()),
        "the working directory {cwd} is inside the tree"
    );
}

#[test]
fn resolution_still_goes_through_the_real_store() {
    let run = node_run(Spec {
        steps: json!([["tool", "resolve", "dep", "out/dep"]]),
        ..Spec::default()
    });
    run.assert_ok();
    let resolved = run.read("dep");
    assert!(resolved.contains("/.pnpm/"), "resolved to {resolved}");
    assert!(
        Path::new(&resolved).starts_with(run.tree()),
        "resolved outside the tree: {resolved}"
    );
}

#[test]
fn a_scoped_top_level_entry_is_linked_one_level_down() {
    let run = node_run(Spec {
        steps: json!([
            ["tool", "lstat", "node_modules/@sc", "out/scope"],
            ["tool", "lstat", "node_modules/@sc/pkg", "out/pkg"],
            ["tool", "require-from-cwd", "@sc/pkg", "out/required"],
        ]),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(
        run.read("scope"),
        "dir",
        "the scope must be a real directory"
    );
    assert_eq!(run.read("pkg"), "link");
    let required = run.read("required");
    assert!(
        required.starts_with("scoped ") && required.contains("/.pnpm/"),
        "{required}"
    );
}

#[test]
fn a_bin_that_is_not_in_dot_bin_is_named_in_the_error() {
    let run = node_run(Spec {
        steps: json!([["no-such-tool", "build"]]),
        ..Spec::default()
    });
    run.assert_failed_naming(&["no-such-tool", ".bin"]);
}

#[test]
fn a_source_that_is_a_directory_is_copied_whole() {
    let run = node_run(Spec {
        dir_srcs: &[("gen", &[("a.txt", "A"), ("sub/b.txt", "B")])],
        steps: json!([
            ["tool", "copy", "gen/a.txt", "out/a"],
            ["tool", "copy", "gen/sub/b.txt", "out/b"]
        ]),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(run.read("a"), "A+copied");
    assert_eq!(run.read("b"), "B+copied");
}

/// A step that names no bin must fail before any step runs, naming the step,
/// and not with a Node stack trace.
fn assert_step_rejected(bad: Value, number: &str) {
    let run = node_run(Spec {
        steps: json!([["tool", "write", "{root}/marker", "ran"], bad]),
        ..Spec::default()
    });
    run.assert_failed_naming(&[&format!("step {number}"), ".bin"]);
    assert!(
        !run.stderr().contains("    at "),
        "a stack trace, not a message:\n{}",
        run.stderr()
    );
    assert!(
        !run.root.join("marker").exists(),
        "an earlier step ran although a later one is malformed"
    );
}

#[test]
fn an_empty_step_is_rejected_naming_its_number() {
    assert_step_rejected(json!([]), "2");
}

#[test]
fn a_step_with_an_empty_bin_name_is_rejected_naming_its_number() {
    assert_step_rejected(json!(["", "build"]), "2");
}

#[test]
fn a_missing_out_is_an_error_naming_the_path() {
    let run = node_run(Spec {
        steps: json!([["tool", "write", "elsewhere/x", "y"]]),
        out: "dist/app",
        ..Spec::default()
    });
    run.assert_failed_naming(&["dist/app"]);
}

#[test]
fn env_reaches_the_steps() {
    let run = node_run(Spec {
        steps: json!([["tool", "env", "NODE_ENV", "out/env"]]),
        env: json!({"NODE_ENV": "production"}),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(run.read("env"), "production");
}

#[test]
fn the_trees_env_reaches_the_steps_unchanged() {
    // Space, both quotes and a dollar sign: JSON in, environment out.
    let value = "a b'c\"d$e `x` \\";
    let run = node_run(Spec {
        steps: json!([["tool", "env", "PUDU_PROBE", "out/env"]]),
        tree_env: json!({"PUDU_PROBE": value}),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(run.read("env"), value);
}

#[test]
fn the_targets_own_env_wins_over_the_trees() {
    let run = node_run(Spec {
        steps: json!([
            ["tool", "env", "PUDU_PROBE", "out/probe"],
            ["tool", "env", "PUDU_OTHER", "out/other"]
        ]),
        env: json!({"PUDU_PROBE": "target"}),
        tree_env: json!({"PUDU_PROBE": "tree", "PUDU_OTHER": "tree"}),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(run.read("probe"), "target");
    assert_eq!(run.read("other"), "tree");
}

/// A located path is written after `%PUDU_ROOT%/`; the steps run in scratch,
/// so it is made absolute against the directory the runner started in.
#[test]
fn a_located_path_in_the_trees_env_is_made_absolute() {
    let run = node_run(Spec {
        steps: json!([["tool", "env", "PUDU_FILE", "out/file"]]),
        tree_env: json!({"PUDU_FILE": ["%PUDU_ROOT%/", "buck-out/x y/probe.txt"]}),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(
        run.read("file"),
        format!("{}/buck-out/x y/probe.txt", run.root.display())
    );
}

/// An `out` that is not a clean relative path must fail before any step runs.
fn assert_out_rejected(out: &str) {
    let run = node_run(Spec {
        steps: json!([["tool", "write", "{root}/marker", "ran"]]),
        out,
        ..Spec::default()
    });
    run.assert_failed_naming(&["out", &format!("got `{out}`")]);
    assert!(
        !run.root.join("marker").exists(),
        "a step ran although out = {out:?} is not allowed"
    );
}

#[test]
fn an_out_of_dot_is_rejected_before_any_step_runs() {
    assert_out_rejected(".");
}

#[test]
fn an_out_that_escapes_the_working_directory_is_rejected() {
    assert_out_rejected("../escape");
    assert_out_rejected("a/../../escape");
}

#[test]
fn an_absolute_out_is_rejected() {
    assert_out_rejected("/etc");
}

#[test]
fn an_empty_out_is_rejected() {
    assert_out_rejected("");
}

#[test]
fn the_working_directory_is_stable_under_buck_scratch_path() {
    // The manifest names no scratch, so the root comes from BUCK_SCRATCH_PATH
    // and the working directory under it must not be random.
    let cwd_of_one_run = || {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fake_tree(&root.join("tree"));
        let scratch = root.join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        let manifest = root.join("manifest.json");
        std::fs::write(
            &manifest,
            json!({
                "srcs": {},
                "node_modules": root.join("tree"),
                "steps": [["tool", "cwd", "out/cwd"]],
                "env": {},
                "out": "out",
            })
            .to_string(),
        )
        .unwrap();
        let script = root.join("node_run.cjs");
        std::fs::write(&script, NODE_RUN_CJS).unwrap();
        let output = std::process::Command::new("node")
            .arg(&script)
            .arg(&manifest)
            .arg(root.join("result"))
            .env("BUCK_SCRATCH_PATH", &scratch)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let cwd = std::fs::read_to_string(root.join("result/cwd")).unwrap();
        // The scratch directory itself differs between runs here; what
        // Buck fixes is the path, so compare relative to it.
        cwd.strip_prefix(scratch.to_str().unwrap())
            .unwrap()
            .to_owned()
    };
    let first = cwd_of_one_run();
    assert_eq!(first, cwd_of_one_run());
    assert_eq!(first, "/work");
}

/// Like [`node_run`], but `extra` first adds to the tree (more bins). The
/// manifest has no sources.
fn node_run_with(spec: Spec, extra: impl FnOnce(&Path)) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fake_tree(&root.join("tree"));
    extra(&root.join("tree"));
    std::fs::create_dir(root.join("scratch")).unwrap();
    let manifest = root.join("manifest.json");
    std::fs::write(
        &manifest,
        json!({
            "srcs": {},
            "node_modules": root.join("tree"),
            "steps": spec.steps,
            "env": spec.env,
            "out": spec.out,
            "scratch": root.join("scratch"),
        })
        .to_string(),
    )
    .unwrap();
    let script = root.join("node_run.cjs");
    std::fs::write(&script, NODE_RUN_CJS).unwrap();
    let output = std::process::Command::new("node")
        .arg(&script)
        .arg(&manifest)
        .arg(root.join("result"))
        .output()
        .unwrap();
    Run {
        output,
        root,
        _dir: dir,
    }
}

/// Adds a bin `name` whose store file has `body` and `mode`.
fn add_bin(tree: &Path, name: &str, body: &[u8], mode: u32) {
    let rel = format!(".pnpm/{name}@1.0.0/node_modules/{name}/bin");
    let file = tree.join(&rel);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, body).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
    symlink(format!("../{rel}"), tree.join(".bin").join(name)).unwrap();
}

#[test]
fn a_step_can_name_a_shell_script_bin() {
    let run = node_run(Spec {
        steps: json!([["sh-tool", "hello", "out/x"]]),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(run.read("x"), "hello");
}

#[test]
fn a_step_finds_the_trees_bins_by_name() {
    let run = node_run(Spec {
        steps: json!([["tool", "spawn", "sh-tool", "hi", "out/x"]]),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(run.read("x"), "hi");
}

#[test]
fn a_step_finds_node_by_name() {
    let run = node_run(Spec {
        steps: json!([[
            "tool",
            "spawn",
            "node",
            "-e",
            "require('fs').mkdirSync('out');require('fs').writeFileSync('out/n','n')"
        ]]),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(run.read("n"), "n");
}

#[test]
fn path_starts_with_the_bin_directory_then_nodes_directory() {
    let run = node_run(Spec {
        steps: json!([["tool", "env", "PATH", "out/p"]]),
        ..Spec::default()
    });
    run.assert_ok();
    let p = run.read("p");
    let mut segs = p.split(':');
    assert!(segs.next().unwrap().ends_with("/node_modules/.bin"), "{p}");
    assert!(
        Path::new(segs.next().unwrap()).join("node").is_file(),
        "{p}"
    );
}

#[test]
fn a_path_in_env_wins() {
    let run = node_run(Spec {
        steps: json!([["tool", "env", "PATH", "out/p"]]),
        env: json!({"PATH": "/nonexistent"}),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(run.read("p"), "/nonexistent");
}

#[test]
fn a_native_executable_bin_is_run_directly() {
    let sh = std::fs::canonicalize("/bin/sh").unwrap();
    let run = node_run_with(
        Spec {
            steps: json!([["native", "-c", "mkdir -p out && printf ok > out/x"]]),
            ..Spec::default()
        },
        |tree| {
            let rel = ".pnpm/native@1.0.0/node_modules/native/bin";
            let file = tree.join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::copy(&sh, &file).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            symlink(format!("../{rel}"), tree.join(".bin/native")).unwrap();
        },
    );
    run.assert_ok();
    assert_eq!(run.read("x"), "ok");
}

#[test]
fn a_node_shebang_bin_that_is_not_executable_still_runs() {
    let run = node_run_with(
        Spec {
            steps: json!([["njs", "x"]]),
            ..Spec::default()
        },
        |tree| {
            add_bin(
                tree,
                "njs",
                b"#!/usr/bin/env node\nconst fs = require('fs');\nfs.mkdirSync('out');\nfs.writeFileSync('out/x', 'y');\n",
                0o644,
            )
        },
    );
    run.assert_ok();
    assert_eq!(run.read("x"), "y");
}

#[test]
fn a_non_node_bin_that_is_not_executable_fails() {
    let run = node_run_with(
        Spec {
            steps: json!([["shy", "x"]]),
            ..Spec::default()
        },
        |tree| add_bin(tree, "shy", b"#!/bin/sh\ntrue\n", 0o644),
    );
    run.assert_failed_naming(&["shy", "not executable"]);
}

const PKG: &str = ".pnpm/tool@1.0.0/node_modules/tool";

#[test]
fn a_step_that_creates_a_file_in_a_package_fails_and_the_file_is_removed() {
    let run = node_run(Spec {
        steps: json!([["tool", "write-in-pkg", ".cache/x", "1"]]),
        ..Spec::default()
    });
    run.assert_failed_naming(&[
        "wrote into the node_modules tree",
        &format!("created   {PKG}/.cache"),
        "The created entries have been removed.",
        "Code generators",
    ]);
    assert!(!run.stderr().contains("buck2 clean"), "{}", run.stderr());
    assert!(!run.stderr().contains(".cache/x"), "{}", run.stderr());
    assert!(!run.tree().join(PKG).join(".cache").exists());
    assert!(!run.out().exists());
}

#[test]
fn a_step_that_modifies_a_tree_file_fails_as_damaged() {
    let run = node_run(Spec {
        steps: json!([["tool", "append-self"]]),
        ..Spec::default()
    });
    run.assert_failed_naming(&[&format!("modified  {PKG}/cli.js"), "buck2 clean"]);
    assert!(
        !run.stderr()
            .contains("The created entries have been removed."),
        "{}",
        run.stderr()
    );
    assert!(!run.out().exists());
}

#[test]
fn a_step_that_removes_a_tree_file_fails_as_damaged() {
    let run = node_run(Spec {
        steps: json!([["tool", "remove-in-pkg", "package.json"]]),
        ..Spec::default()
    });
    run.assert_failed_naming(&[&format!("removed   {PKG}/package.json"), "buck2 clean"]);
    assert!(!run.out().exists());
}

#[test]
fn a_created_symlink_is_reported_and_removed() {
    let run = node_run(Spec {
        steps: json!([["tool", "link-in-pkg", "stray", "../dep"]]),
        ..Spec::default()
    });
    run.assert_failed_naming(&[&format!("created   {PKG}/stray")]);
    assert!(
        std::fs::symlink_metadata(run.tree().join(PKG).join("stray")).is_err(),
        "the link is still there"
    );
    assert!(!run.out().exists());
}

#[test]
fn a_failing_step_after_a_write_reports_both() {
    let run = node_run(Spec {
        steps: json!([["tool", "write-in-pkg", "a", "1"], ["tool", "fail"]]),
        ..Spec::default()
    });
    run.assert_failed_naming(&["exited with status 3", &format!("created   {PKG}/a")]);
    let err = run.stderr();
    assert!(
        err.find("exited with status 3") < err.find("wrote into"),
        "{err}"
    );
    assert!(!run.tree().join(PKG).join("a").exists());
    assert!(!run.out().exists());
}

#[test]
fn more_than_ten_entries_are_summarised() {
    let steps: Vec<Value> = (1..=12)
        .map(|i| json!(["tool", "write-in-pkg", format!("f{i:02}"), "1"]))
        .collect();
    let run = node_run(Spec {
        steps: Value::Array(steps),
        ..Spec::default()
    });
    run.assert_failed_naming(&["  … and 2 more"]);
    assert_eq!(run.stderr().matches("created   ").count(), 10);
    for i in 1..=12 {
        assert!(!run.tree().join(PKG).join(format!("f{i:02}")).exists());
    }
    assert!(!run.out().exists());
}

#[test]
fn a_new_top_level_node_modules_entry_is_not_a_tree_write() {
    let run = node_run(Spec {
        steps: json!([
            ["tool", "write", "node_modules/.cache/x", "c"],
            ["tool", "copy", "node_modules/.cache/x", "out/x"],
        ]),
        ..Spec::default()
    });
    run.assert_ok();
    assert_eq!(run.read("x"), "c+copied");
}

#[test]
fn an_empty_inherited_path_does_not_put_the_working_directory_on_path() {
    let run = node_run(Spec {
        steps: json!([["tool", "env", "PATH", "out/p"]]),
        empty_path: true,
        ..Spec::default()
    });
    run.assert_ok();
    let p = run.read("p");
    let segs: Vec<&str> = p.split(':').collect();
    assert_eq!(segs.len(), 2, "{p}");
    assert!(segs.iter().all(|s| !s.is_empty()), "{p}");
}

#[test]
fn a_removal_that_fails_is_reported_and_the_tree_is_called_damaged() {
    let run = node_run(Spec {
        steps: json!([["tool", "locked-dir", "locked"]]),
        ..Spec::default()
    });
    // Let the temp directory be dropped.
    let locked = run.tree().join(PKG).join("locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    run.assert_failed_naming(&[
        &format!("created   {PKG}/locked (could not be removed)"),
        "buck2 clean",
    ]);
    assert!(
        !run.stderr()
            .contains("The created entries have been removed."),
        "{}",
        run.stderr()
    );
    assert!(!run.stderr().contains("    at "), "{}", run.stderr());
}

#[test]
fn a_step_that_cannot_be_started_still_gets_the_tree_check() {
    let run = node_run_with(
        Spec {
            steps: json!([["tool", "write-in-pkg", "stray", "1"], ["dirbin", "x"]]),
            ..Spec::default()
        },
        |tree| {
            let rel = ".pnpm/dirbin@1.0.0/node_modules/dirbin/bin";
            std::fs::create_dir_all(tree.join(rel)).unwrap();
            symlink(format!("../{rel}"), tree.join(".bin/dirbin")).unwrap();
        },
    );
    run.assert_failed_naming(&["step 2", "dirbin", &format!("created   {PKG}/stray")]);
    assert!(!run.stderr().contains("    at "), "{}", run.stderr());
    assert!(
        std::fs::symlink_metadata(run.tree().join(PKG).join("stray")).is_err(),
        "stray is still in the tree"
    );
}
