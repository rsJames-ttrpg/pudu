//! Differential test: pudu's hoisting plan against pnpm's own hoisted
//! directory.
//!
//! Each `oracle/hoist-<platform>.txt` is the content of
//! `node_modules/.pnpm/node_modules/` after a real pnpm install of the
//! fixture pinned to one platform, and `hoist-prod-<platform>.txt` the same
//! after a `--prod` install. See `oracle/capture-hoist.sh` for provenance.
//!
//! pnpm hoists the whole workspace into one directory: one plan over every
//! importer's roots, with only the root importer's names pre-claimed (design
//! §5.4). The test calls `hoist_plan` exactly that way, so it checks the port
//! of the algorithm rather than buckify's per-importer use of it.

use std::collections::{BTreeMap, BTreeSet};

use pudu::buck::store::hoist_plan;
use pudu::config::Platform;
use pudu::lock::graph::{Graph, RootKind};
use pudu::lock::parse_lockfile;
use pudu::lock::snapshot_key::target_name;
use pudu::platform::prune::prune;
use pudu::platform::{Cpu, Libc, Os};

const FIXTURE: &str = "tests/fixtures/lock/real";

/// The oracle's marker for a workspace package pnpm hoists by name. Pudu's
/// plan covers registry packages only, so these lines are excluded, by name.
const WORKSPACE: &str = "WORKSPACE";

fn read(rel: &str) -> String {
    std::fs::read_to_string(format!("{FIXTURE}/{rel}"))
        .unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// `alias → <store dir>/node_modules/<name>`, without the workspace lines.
fn oracle(file: &str) -> BTreeMap<String, String> {
    read(&format!("oracle/{file}.txt"))
        .lines()
        .map(|l| {
            let (alias, target) = l
                .split_once('\t')
                .unwrap_or_else(|| panic!("{file}: malformed line {l:?}"));
            (alias.to_string(), target.to_string())
        })
        .filter(|(_, target)| target != WORKSPACE)
        .collect()
}

/// Optional dependencies pnpm skipped for `engines` rather than platform;
/// see `platform_oracle.rs`.
fn engine_excluded() -> BTreeSet<String> {
    read("oracle/engine-excluded.txt")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect()
}

fn platform(os: Os, cpu: Cpu, libc: Option<Libc>) -> Platform {
    Platform {
        os,
        cpu,
        libc,
        constraints: None,
    }
}

fn planned(name: &str, p: Platform, kinds: &[RootKind]) -> BTreeMap<String, String> {
    let text = read("pnpm-lock.yaml");
    let (lockfile, _) = parse_lockfile(&text, std::path::Path::new("pnpm-lock.yaml"))
        .expect("fixture lockfile parses");
    let graph = Graph::build(&lockfile).expect("fixture graph builds");

    // What pnpm installs on this platform: the pruned view, less the
    // packages it skips for `engines`, which pudu does not model.
    let platforms = BTreeMap::from([(name.to_string(), p)]);
    let (matrix, _) = prune(&graph, &platforms);
    let skip = engine_excluded();
    let installed: BTreeSet<String> = matrix.views[name]
        .nodes
        .iter()
        .filter(|k| !skip.contains(*k))
        .cloned()
        .collect();

    // pnpm's `currentSpecifiers`: the root importer's installed names.
    let importers: Vec<&str> = lockfile.importers.keys().map(String::as_str).collect();
    let preclaimed: BTreeSet<String> = graph
        .roots
        .iter()
        .filter(|r| r.importer == "." && kinds.contains(&r.kind))
        .filter(|r| r.target.as_ref().is_none_or(|t| installed.contains(t)))
        .map(|r| r.link_name.clone())
        .collect();
    let plan = hoist_plan(&graph, &installed, &importers, kinds, &preclaimed);

    plan.into_iter()
        .filter(|(_, key)| installed.contains(key))
        .map(|(alias, key)| {
            let node = &graph.nodes[&key];
            (
                alias,
                format!("{}/node_modules/{}", target_name(&key), node.name),
            )
        })
        .collect()
}

fn assert_reproduces(name: &str, p: Platform, prod: bool) {
    let (file, kinds): (String, &[RootKind]) = if prod {
        (
            format!("hoist-prod-{name}"),
            &[RootKind::Prod, RootKind::Optional],
        )
    } else {
        (
            format!("hoist-{name}"),
            &[RootKind::Prod, RootKind::Dev, RootKind::Optional],
        )
    };
    let got = planned(name, p, kinds);
    let want = oracle(&file);
    assert!(!want.is_empty(), "{file}: the oracle is empty");

    let only_pudu: Vec<_> = got
        .iter()
        .filter(|(a, t)| want.get(*a) != Some(t))
        .collect();
    let only_pnpm: Vec<_> = want
        .iter()
        .filter(|(a, t)| got.get(*a) != Some(t))
        .collect();
    assert!(
        only_pudu.is_empty() && only_pnpm.is_empty(),
        "{file}: pudu planned {} entries pnpm did not {only_pudu:#?}\n\
         pnpm hoisted {} entries pudu did not {only_pnpm:#?}",
        only_pudu.len(),
        only_pnpm.len(),
    );
}

fn linux_x64_gnu() -> Platform {
    platform(Os::Linux, Cpu::X64, Some(Libc::Glibc))
}
fn linux_x64_musl() -> Platform {
    platform(Os::Linux, Cpu::X64, Some(Libc::Musl))
}
fn linux_arm64_gnu() -> Platform {
    platform(Os::Linux, Cpu::Arm64, Some(Libc::Glibc))
}
fn darwin_arm64() -> Platform {
    platform(Os::Darwin, Cpu::Arm64, None)
}

#[test]
fn reproduces_pnpms_hoisting_on_linux_x64_gnu() {
    assert_reproduces("linux-x64-gnu", linux_x64_gnu(), false);
}

#[test]
fn reproduces_pnpms_hoisting_prod_on_linux_x64_gnu() {
    assert_reproduces("linux-x64-gnu", linux_x64_gnu(), true);
}

#[test]
fn reproduces_pnpms_hoisting_on_linux_x64_musl() {
    assert_reproduces("linux-x64-musl", linux_x64_musl(), false);
}

#[test]
fn reproduces_pnpms_hoisting_prod_on_linux_x64_musl() {
    assert_reproduces("linux-x64-musl", linux_x64_musl(), true);
}

#[test]
fn reproduces_pnpms_hoisting_on_linux_arm64_gnu() {
    assert_reproduces("linux-arm64-gnu", linux_arm64_gnu(), false);
}

#[test]
fn reproduces_pnpms_hoisting_prod_on_linux_arm64_gnu() {
    assert_reproduces("linux-arm64-gnu", linux_arm64_gnu(), true);
}

#[test]
fn reproduces_pnpms_hoisting_on_darwin_arm64() {
    assert_reproduces("darwin-arm64", darwin_arm64(), false);
}

#[test]
fn reproduces_pnpms_hoisting_prod_on_darwin_arm64() {
    assert_reproduces("darwin-arm64", darwin_arm64(), true);
}
