//! `BUCK` — one `npm_package` per package table entry.
//!
//! Facts are inline rather than loaded from a generated data file
//! (TD-S4-01, decided against in spec §10): `packages.toml` is already the
//! committed, reviewable hash record, so a `vendor.bzl` would put the same
//! several hundred hashes in a third generated file and add a Starlark writer
//! whose escaping must track a reader.

use std::collections::{BTreeMap, BTreeSet};

use crate::buck::HEADER;
use crate::buck::format::{starlark_string, validate_bin_name};
use crate::buck::store;
use crate::error::BuckError;
use crate::lock::snapshot_key::{SnapshotKey, target_name};
use crate::packages::Entry;

/// The symbols the generated `BUCK` loads from the generated `pudu.bzl`.
///
/// The two files are written by different modules from different strings, so
/// nothing but this constant and the test below ties the load line to what
/// `bzl::render` actually defines. Renaming a rule in one and not the other
/// yields a `BUCK` that fails to parse — caught by the slow buck2 CI job, or
/// here.
const LOADED_SYMBOLS: [&str; 2] = ["node_modules_tree", "npm_package"];

/// An importer path as a Buck target-name stem.
///
/// The root importer is `.`, which is not a name; everything else is a
/// workspace-relative directory path, and `/` is not legal in a target name.
pub fn importer_target_name(importer: &str) -> String {
    if importer == "." {
        "root".to_string()
    } else {
        importer.replace('/', "_")
    }
}

/// Which tree: an importer's full `node_modules`, or its production-only
/// one (design §6.2). Orders by importer, then full before production.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TreeId {
    pub importer: String,
    pub prod: bool,
}

impl TreeId {
    /// The public target's name: `<importer>_node_modules`, plus `_prod`.
    fn target(&self) -> String {
        let name = importer_target_name(&self.importer);
        if self.prod {
            format!("{name}_node_modules_prod")
        } else {
            format!("{name}_node_modules")
        }
    }

    /// How an error names this tree to the person who must fix it.
    pub fn describe(&self) -> String {
        if self.prod {
            format!("importer `{}` (production tree)", self.importer)
        } else {
            format!("importer `{}`", self.importer)
        }
    }
}

/// One tree's targets: a single `node_modules_tree` under the public name
/// when every platform yields the same tree, or one per distinct tree plus
/// an `alias` selecting between them (design §6.1).
struct TreeTargets<'t> {
    /// Each `node_modules_tree` to emit: its name, the platform it is
    /// named after (`None` for the shared tree under the public name), and
    /// its contents.
    concrete: Vec<(String, Option<&'t str>, &'t store::Tree)>,
    /// One `select()` arm per platform, in key order: platform key →
    /// concrete target name. Empty when there is no alias.
    arms: Vec<(&'t str, String)>,
}

impl<'t> TreeTargets<'t> {
    fn plan(id: &TreeId, per_platform: &'t BTreeMap<String, store::Tree>) -> Self {
        debug_assert!(
            !per_platform.is_empty(),
            "{} has no per-platform trees; every tree is built once per configured platform",
            id.describe()
        );
        let public = id.target();
        // Distinct trees in first-seen order; each is named after the first
        // platform key (in key order) that produces it.
        let mut distinct: Vec<(&'t str, &'t store::Tree)> = Vec::new();
        let mut arm_of: Vec<(&'t str, usize)> = Vec::new();
        for (platform, tree) in per_platform {
            let i = match distinct.iter().position(|(_, t)| *t == tree) {
                Some(i) => i,
                None => {
                    distinct.push((platform, tree));
                    distinct.len() - 1
                }
            };
            arm_of.push((platform, i));
        }
        if distinct.len() <= 1 {
            return TreeTargets {
                concrete: distinct
                    .into_iter()
                    .map(|(_, t)| (public.clone(), None, t))
                    .collect(),
                arms: Vec::new(),
            };
        }
        let concrete: Vec<_> = distinct
            .into_iter()
            .map(|(platform, t)| (format!("{public}--{platform}"), Some(platform), t))
            .collect();
        let arms = arm_of
            .into_iter()
            .map(|(platform, i)| (platform, concrete[i].0.clone()))
            .collect();
        TreeTargets { concrete, arms }
    }
}

/// The table rows some emitted tree places: the packages that get an
/// `npm_package`. The table is lockfile-wide (`pudu vendor` fetches for every
/// platform), so a package pruned everywhere, or reachable only through a
/// pruned parent, has a row but no consumer. `buckify` reports this count.
/// A workspace copy names an importer, not a row, so it counts for nothing.
pub fn placed_packages<'a>(
    entries: &'a BTreeMap<String, Entry>,
    trees: &BTreeMap<TreeId, BTreeMap<String, store::Tree>>,
) -> Vec<(&'a String, &'a Entry)> {
    let placed: BTreeSet<&str> = trees
        .values()
        .flat_map(BTreeMap::values)
        .flat_map(|t| t.copies.values().map(String::as_str))
        .collect();
    entries
        .iter()
        .filter(|(k, _)| placed.contains(k.as_str()))
        .collect()
}

/// `workspace_targets` maps each workspace package's importer key to the
/// Buck label whose default output is that package's directory.
pub fn render(
    entries: &BTreeMap<String, Entry>,
    trees: &BTreeMap<TreeId, BTreeMap<String, store::Tree>>,
    third_party_label: &str,
    workspace_targets: &BTreeMap<String, String>,
) -> Result<String, BuckError> {
    render_with(
        entries,
        trees,
        third_party_label,
        workspace_targets,
        &BTreeMap::new(),
    )
}

/// What a package's fixup changes on its `npm_package`. The default changes
/// nothing, and a package with it renders exactly as it did without fixups.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageEmit {
    /// Replaces `["PUBLIC"]`.
    pub visibility: Option<Vec<String>>,
    /// Emitted in the order given.
    pub labels: Vec<String>,
    /// The overlay directory, relative to the package's fixup directory.
    pub overlay: Option<String>,
    /// The directory the overlay is relative to: the local `fixups/<name>` or
    /// the snapshot's `community-fixups/<name>`.
    pub overlay_layer: crate::fixup::Layer,
}

/// The emit overrides for the packages whose fixup sets any. Package-level
/// fields only: these three do not vary by platform.
pub fn package_overrides<'a>(
    keys: impl IntoIterator<Item = &'a String>,
    fixups: &crate::fixup::FixupSet,
) -> BTreeMap<String, PackageEmit> {
    keys.into_iter()
        .filter_map(|key| {
            let f = fixups.effective(key, None);
            let o = PackageEmit {
                visibility: (!f.visibility.is_empty()).then_some(f.visibility),
                labels: f.labels,
                overlay: f.overlay,
                overlay_layer: f.overlay_layer.unwrap_or_default(),
            };
            (o != PackageEmit::default()).then(|| (key.clone(), o))
        })
        .collect()
}

/// The overlay's path from the generated `BUCK`: the fixup directory is
/// `fixups/<name>` or `community-fixups/<name>`, beside it.
fn overlay_path(key: &str, layer: crate::fixup::Layer, overlay: &str) -> String {
    let name = SnapshotKey::parse(key).map_or_else(|_| key.to_string(), |k| k.name);
    let rel: Vec<&str> = overlay
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let dir = match layer {
        crate::fixup::Layer::Community => crate::fixup::snapshot::DIR,
        crate::fixup::Layer::Local => "fixups",
    };
    format!("{dir}/{name}/{}", rel.join("/"))
}

/// `render`, with each package's fixup overrides, keyed by package.
pub fn render_with(
    entries: &BTreeMap<String, Entry>,
    trees: &BTreeMap<TreeId, BTreeMap<String, store::Tree>>,
    third_party_label: &str,
    workspace_targets: &BTreeMap<String, String>,
    overrides: &BTreeMap<String, PackageEmit>,
) -> Result<String, BuckError> {
    // Every copy must name a package the table has, and every workspace copy
    // an importer with a target.
    for (id, per_platform) in trees {
        for tree in per_platform.values() {
            if let Some((dest, key)) = tree.copies.iter().find(|(_, k)| !entries.contains_key(*k)) {
                return Err(BuckError::MissingPackage {
                    importer: id.importer.clone(),
                    instance: dest.clone(),
                    package: key.clone(),
                });
            }
            if let Some(importer) = tree
                .workspace_copies
                .values()
                .find(|i| !workspace_targets.contains_key(*i))
            {
                return Err(BuckError::MissingWorkspaceTarget {
                    importer: importer.clone(),
                });
            }
        }
    }

    // TD-S2-01: only packages some emitted tree places get an `npm_package`.
    let packages = placed_packages(entries, trees);

    let planned: Vec<(&TreeId, TreeTargets)> = trees
        .iter()
        .map(|(id, per_platform)| (id, TreeTargets::plan(id, per_platform)))
        .collect();

    // Every emitted target name must be distinct, or buck2 fails with a
    // duplicate-target error naming none of the importers or platforms that
    // caused it. Two importers can flatten to one name (`a/b` and `a_b`), and
    // a platform key is part of a concrete tree's name.
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    let mut claim = |target: String, what: String| match seen.get(&target) {
        Some(first) => Err(BuckError::ImporterNameCollision {
            target,
            first: first.clone(),
            second: what,
        }),
        None => {
            seen.insert(target, what);
            Ok(())
        }
    };
    for (key, _) in &packages {
        let name = target_name(key);
        claim(name.clone(), format!("package `{key}`"))?;
        claim(
            format!("{name}.tgz"),
            format!("package `{key}` (its download)"),
        )?;
    }
    for (id, targets) in &planned {
        for (name, platform, _) in &targets.concrete {
            let what = match platform {
                Some(p) => format!("{}, platform `{p}`", id.describe()),
                None => id.describe(),
            };
            claim(name.clone(), what)?;
        }
        if !targets.arms.is_empty() {
            claim(id.target(), id.describe())?;
        }
    }

    let mut out = String::from(HEADER);
    out.push('\n');
    let symbols: Vec<String> = LOADED_SYMBOLS.iter().map(|s| starlark_string(s)).collect();
    out.push_str(&format!(
        "load(\"//{third_party_label}:pudu.bzl\", {})\n",
        symbols.join(", ")
    ));

    // BTreeMap iteration is key order — lexicographic by `name@version`,
    // the same order packages.toml is written in.
    for (key, e) in &packages {
        for name in e.bin.keys() {
            validate_bin_name(key, name)?;
        }

        out.push_str("\nnpm_package(\n");
        out.push_str(&format!(
            "    name = {},\n",
            starlark_string(&target_name(key))
        ));
        out.push_str(&format!("    url = {},\n", starlark_string(&e.url)));
        out.push_str(&format!("    sha256 = {},\n", starlark_string(&e.sha256)));
        out.push_str(&format!("    size = {},\n", e.size));
        if !e.bin.is_empty() {
            let rendered: Vec<String> = e
                .bin
                .iter()
                .map(|(k, v)| format!("{}: {}", starlark_string(k), starlark_string(v)))
                .collect();
            out.push_str(&format!("    bin = {{{}}},\n", rendered.join(", ")));
        }
        if let Some(o) = overrides.get(key.as_str()) {
            let list = |items: &[String]| {
                let items: Vec<String> = items.iter().map(|s| starlark_string(s)).collect();
                format!("[{}]", items.join(", "))
            };
            if let Some(v) = &o.visibility {
                out.push_str(&format!("    visibility = {},\n", list(v)));
            }
            if !o.labels.is_empty() {
                out.push_str(&format!("    labels = {},\n", list(&o.labels)));
            }
            if let Some(dir) = &o.overlay {
                out.push_str(&format!(
                    "    overlay = {},\n",
                    starlark_string(&overlay_path(key, o.overlay_layer, dir))
                ));
            }
        }
        out.push_str(")\n");
    }

    // Two trees per importer, in `BTreeMap` order (importer path, then full
    // before production), each followed by its alias when it has one.
    for (id, targets) in &planned {
        for (name, _, tree) in &targets.concrete {
            render_tree(&mut out, name, tree, third_party_label, workspace_targets);
        }
        if !targets.arms.is_empty() {
            render_alias(&mut out, &id.target(), &targets.arms, third_party_label);
        }
    }

    Ok(out)
}

/// `render` has already checked that every workspace copy's importer has a
/// target in `workspace_targets`.
fn render_tree(
    out: &mut String,
    name: &str,
    tree: &store::Tree,
    third_party_label: &str,
    workspace_targets: &BTreeMap<String, String>,
) {
    out.push_str("\nnode_modules_tree(\n");
    out.push_str(&format!("    name = {},\n", starlark_string(name)));
    // npm packages go in `copies` (execution dependencies in the rule).
    // Workspace packages go in `workspace_copies` (ordinary dependencies):
    // a workspace target can be a build result that depends on the platform.
    let copies: BTreeMap<&str, String> = tree
        .copies
        .iter()
        .map(|(dest, key)| {
            (
                dest.as_str(),
                format!("//{third_party_label}:{}", target_name(key)),
            )
        })
        .collect();
    let workspace_copies: BTreeMap<&str, String> = tree
        .workspace_copies
        .iter()
        .filter_map(|(dest, importer)| {
            Some((dest.as_str(), workspace_targets.get(importer)?.clone()))
        })
        .chain(
            tree.replaced_copies
                .iter()
                .map(|(dest, label)| (dest.as_str(), label.clone())),
        )
        .collect();
    for (attr, dict) in [("copies", &copies), ("workspace_copies", &workspace_copies)] {
        if dict.is_empty() {
            continue;
        }
        out.push_str(&format!("    {attr} = {{\n"));
        for (dest, label) in dict {
            out.push_str(&format!(
                "        {}: {},\n",
                starlark_string(dest),
                starlark_string(label)
            ));
        }
        out.push_str("    },\n");
    }
    if !tree.links.is_empty() {
        out.push_str("    links = {\n");
        for (dest, target) in &tree.links {
            out.push_str(&format!(
                "        {}: {},\n",
                starlark_string(dest),
                starlark_string(target)
            ));
        }
        out.push_str("    },\n");
    }
    if !tree.runtime_env.is_empty() {
        out.push_str("    runtime_env = {\n");
        for (name, value) in &tree.runtime_env {
            out.push_str(&format!(
                "        {}: {},\n",
                starlark_string(name),
                starlark_string(value)
            ));
        }
        out.push_str("    },\n");
    }
    if !tree.extra_deps.is_empty() {
        out.push_str("    extra_deps = [\n");
        for label in &tree.extra_deps {
            out.push_str(&format!("        {},\n", starlark_string(label)));
        }
        out.push_str("    ],\n");
    }
    // A tree is consumed by a `node_binary` in the importer's own
    // package, which is outside `third_party_dir`, so the target cannot
    // be private. PUBLIC is sufficient rather than necessary: pudu knows
    // each tree's single consumer, so a list naming just that importer's
    // package would work too, and would be tighter. PUBLIC is what
    // `npm_package` already defaults to inside the macro, and matching it
    // keeps one story for the whole generated file; `node_modules_tree`
    // is a rule, not a macro, so it has to be stated here. A per-platform
    // tree is PUBLIC only because the alias that selects it must see it.
    // Its `--<platform>` name is not a stable handle: it exists only for
    // the first platform of each distinct tree and goes away when the trees
    // become identical. A cross-build names the alias through a
    // `configured_alias`.
    out.push_str("    visibility = [\"PUBLIC\"],\n");
    out.push_str(")\n");
}

/// The public name, choosing a per-platform tree by `config/`'s
/// `config_setting`s (design §15 finding 1). There is no `DEFAULT` arm: a
/// configuration matching no platform fails in buck2's own words, where a
/// fallback would build another architecture's tree in silence.
fn render_alias(out: &mut String, name: &str, arms: &[(&str, String)], third_party_label: &str) {
    out.push_str("\nalias(\n");
    out.push_str(&format!("    name = {},\n", starlark_string(name)));
    out.push_str("    actual = select({\n");
    for (platform, concrete) in arms {
        out.push_str(&format!(
            "        {}: {},\n",
            starlark_string(&format!("//{third_party_label}/config:{platform}")),
            starlark_string(&format!(":{concrete}"))
        ));
    }
    out.push_str("    }),\n");
    out.push_str("    visibility = [\"PUBLIC\"],\n");
    out.push_str(")\n");
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    type Trees = BTreeMap<TreeId, BTreeMap<String, store::Tree>>;

    fn entry(url: &str, root: &str, bin: &[(&str, &str)]) -> Entry {
        Entry {
            url: url.to_string(),
            sha512: "sha512-AAAA".to_string(),
            sha256: "0123456789abcdef".to_string(),
            size: 1234,
            root: root.to_string(),
            bin: bin
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            has_install_script: false,
        }
    }

    fn one(key: &str, e: Entry) -> BTreeMap<String, Entry> {
        BTreeMap::from([(key.to_string(), e)])
    }

    /// The root importer's tree on one platform, copying every package in
    /// `table` — a package only reaches `BUCK` if some tree places it.
    fn placing(table: &BTreeMap<String, Entry>) -> Trees {
        let copies: Vec<(String, &str)> = table
            .keys()
            .map(|k| {
                (
                    format!(".pnpm/{}/node_modules/x", target_name(k)),
                    k.as_str(),
                )
            })
            .collect();
        let copies: Vec<(&str, &str)> = copies.iter().map(|(d, k)| (d.as_str(), *k)).collect();
        BTreeMap::from([(tid(".", false), everywhere(tree_of(&[], &copies)))])
    }

    fn with_overrides(key: &str, o: PackageEmit) -> String {
        let t = one(key, entry("https://r/x.tgz", "package", &[]));
        render_with(
            &t,
            &placing(&t),
            "third-party/js",
            &BTreeMap::new(),
            &BTreeMap::from([(key.to_string(), o)]),
        )
        .unwrap()
    }

    #[test]
    fn a_visibility_fixup_replaces_public() {
        let out = with_overrides(
            "ms@2.1.2",
            PackageEmit {
                visibility: Some(vec!["//app/...".into(), "PUBLIC".into()]),
                ..PackageEmit::default()
            },
        );
        assert!(
            out.contains("    visibility = [\"//app/...\", \"PUBLIC\"],\n)\n"),
            "{out}"
        );
    }

    #[test]
    fn labels_are_emitted_sorted_as_given() {
        let out = with_overrides(
            "ms@2.1.2",
            PackageEmit {
                labels: vec!["zeta".into(), "alpha".into()],
                ..PackageEmit::default()
            },
        );
        assert!(
            out.contains("    labels = [\"zeta\", \"alpha\"],\n"),
            "{out}"
        );
    }

    #[test]
    fn an_overlay_is_emitted_as_a_path_under_the_third_party_dir() {
        let out = with_overrides(
            "@scope/ms@2.1.2",
            PackageEmit {
                overlay: Some("files".into()),
                ..PackageEmit::default()
            },
        );
        assert!(
            out.contains("    overlay = \"fixups/@scope/ms/files\",\n"),
            "{out}"
        );
    }

    #[test]
    fn a_community_overlay_is_emitted_from_the_snapshot_directory() {
        let out = with_overrides(
            "@scope/ms@2.1.2",
            PackageEmit {
                overlay: Some("./files".into()),
                overlay_layer: crate::fixup::Layer::Community,
                ..PackageEmit::default()
            },
        );
        assert!(
            out.contains("    overlay = \"community-fixups/@scope/ms/files\",\n"),
            "{out}"
        );
    }

    #[test]
    fn a_package_without_a_fixup_renders_as_before() {
        let t = one("ms@2.1.2", entry("https://r/x.tgz", "package", &[]));
        let plain = render(&t, &placing(&t), "third-party/js", &BTreeMap::new()).unwrap();
        let with = with_overrides("ms@2.1.2", PackageEmit::default());
        assert_eq!(plain, with);
        assert!(!plain.contains("labels ="));
        assert!(!plain.contains("overlay"));
    }

    #[test]
    fn the_file_opens_with_the_banner_and_loads_the_macro() {
        let t = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        let out = render(&t, &placing(&t), "third-party/js", &BTreeMap::new()).unwrap();
        assert!(out.starts_with(crate::buck::HEADER));
        assert!(
            out.contains(
                r#"load("//third-party/js:pudu.bzl", "node_modules_tree", "npm_package")"#
            )
        );
    }

    /// `BUCK` and `pudu.bzl` are rendered by different modules from different
    /// strings; a rename in one leaves the other stale, and the only thing
    /// that notices is the slow buck2 CI job. This notices in milliseconds.
    #[test]
    fn every_symbol_the_buck_file_loads_is_defined_by_pudu_bzl() {
        let bzl = crate::buck::bzl::render("toolchains//:node", None);
        for symbol in LOADED_SYMBOLS {
            assert!(
                bzl.contains(&format!("def {symbol}("))
                    || bzl.contains(&format!("{symbol} = rule(")),
                "BUCK loads {symbol}, but pudu.bzl defines neither a macro \
                 `def {symbol}(` nor a rule `{symbol} = rule(`"
            );
        }
    }

    #[test]
    fn the_load_label_follows_the_configured_third_party_dir() {
        let t = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        let out = render(&t, &BTreeMap::new(), "vendor/npm", &BTreeMap::new()).unwrap();
        assert!(
            out.contains(r#"load("//vendor/npm:pudu.bzl", "node_modules_tree", "npm_package")"#)
        );
    }

    #[test]
    fn a_scoped_name_is_mangled_through_target_name() {
        // pnpm's virtual-store convention: `/` becomes `+`. Reusing
        // `target_name` keeps package targets and S5's `.pnpm` paths spelled
        // identically. buck2 accepts the raw form too, so nothing but this
        // test stops the convention diverging.
        let t = one(
            "@types/node@22.20.0",
            entry("https://r/node.tgz", "node v22.20", &[]),
        );
        let out = render(&t, &placing(&t), "third-party/js", &BTreeMap::new()).unwrap();
        assert!(out.contains(r#"name = "@types+node@22.20.0","#), "{out}");
        assert!(!out.contains("@types/node@22.20.0"));
    }

    /// The extractor drops the archive's first component by position, so
    /// the recorded root (`node v22.20`, with its space) has no consumer in
    /// the generated `BUCK` (spec §3.2).
    #[test]
    fn the_archive_root_is_not_emitted() {
        let t = one(
            "@types/node@22.20.0",
            entry("https://r/node.tgz", "node v22.20", &[]),
        );
        let out = render(&t, &placing(&t), "third-party/js", &BTreeMap::new()).unwrap();
        assert!(!out.contains("root ="), "{out}");
        assert!(!out.contains("node v22.20"), "{out}");
        assert!(!out.contains("strip_prefix"));
    }

    #[test]
    fn bin_is_omitted_when_empty_and_sorted_when_present() {
        let empty = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        assert!(
            !render(&empty, &placing(&empty), "third-party/js", &BTreeMap::new())
                .unwrap()
                .contains("bin =")
        );

        let two = one(
            "tool@1.0.0",
            entry(
                "https://r/t.tgz",
                "package",
                &[("zed", "z.js"), ("abe", "a.js")],
            ),
        );
        let out = render(&two, &placing(&two), "third-party/js", &BTreeMap::new()).unwrap();
        let abe = out.find("\"abe\"").unwrap();
        let zed = out.find("\"zed\"").unwrap();
        assert!(abe < zed, "bin entries must be sorted");
    }

    #[test]
    fn packages_are_emitted_in_key_order() {
        let mut t = one("zeta@1.0.0", entry("https://r/z.tgz", "package", &[]));
        t.insert(
            "alpha@1.0.0".to_string(),
            entry("https://r/a.tgz", "package", &[]),
        );
        let out = render(&t, &placing(&t), "third-party/js", &BTreeMap::new()).unwrap();
        assert!(out.find("alpha@1.0.0").unwrap() < out.find("zeta@1.0.0").unwrap());
    }

    #[test]
    fn two_versions_of_one_package_get_two_targets() {
        let mut t = one("semver@7.6.3", entry("https://r/s7.tgz", "package", &[]));
        t.insert(
            "semver@6.3.1".to_string(),
            entry("https://r/s6.tgz", "package", &[]),
        );
        let out = render(&t, &placing(&t), "third-party/js", &BTreeMap::new()).unwrap();
        assert_eq!(out.matches("npm_package(").count(), 2);
        assert!(out.contains(r#"name = "semver@6.3.1","#));
        assert!(out.contains(r#"name = "semver@7.6.3","#));
    }

    #[test]
    fn an_unaddressable_bin_name_fails_naming_the_package() {
        let t = one(
            "tool@1.0.0",
            entry("https://r/t.tgz", "package", &[("bang!", "b.js")]),
        );
        let err = render(&t, &placing(&t), "third-party/js", &BTreeMap::new()).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("tool@1.0.0"), "{msg}");
        assert!(msg.contains("bang!"), "{msg}");
    }

    #[test]
    fn rendering_is_deterministic() {
        let mut t = one("zeta@1.0.0", entry("https://r/z.tgz", "package", &[]));
        t.insert(
            "alpha@1.0.0".to_string(),
            entry("https://r/a.tgz", "package", &[("x", "x.js")]),
        );
        assert_eq!(
            render(&t, &placing(&t), "third-party/js", &BTreeMap::new()).unwrap(),
            render(&t, &placing(&t), "third-party/js", &BTreeMap::new()).unwrap()
        );
    }

    #[test]
    fn sha512_and_has_install_script_do_not_reach_the_output() {
        // sha512 is unverifiable by Buck2 (design §4); has_install_script is
        // S6's gate, not an npm_package attribute.
        let t = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        let out = render(&t, &placing(&t), "third-party/js", &BTreeMap::new()).unwrap();
        assert!(!out.contains("sha512"));
        assert!(!out.contains("has_install_script"));
    }

    fn tree_of(links: &[(&str, &str)], copies: &[(&str, &str)]) -> store::Tree {
        store::Tree {
            copies: copies
                .iter()
                .map(|(d, k)| (d.to_string(), k.to_string()))
                .collect(),
            links: links
                .iter()
                .map(|(d, t)| (d.to_string(), t.to_string()))
                .collect(),
            ..Default::default()
        }
    }

    fn tid(importer: &str, prod: bool) -> TreeId {
        TreeId {
            importer: importer.to_string(),
            prod,
        }
    }

    /// One tree per platform, keyed by platform key.
    fn on<const N: usize>(trees: [(&str, store::Tree); N]) -> BTreeMap<String, store::Tree> {
        trees.into_iter().map(|(p, t)| (p.to_string(), t)).collect()
    }

    /// The same tree on the one configured platform.
    fn everywhere(tree: store::Tree) -> BTreeMap<String, store::Tree> {
        on([("linux-x64-gnu", tree)])
    }

    #[test]
    fn the_root_importer_is_named_root() {
        assert_eq!(importer_target_name("."), "root");
    }

    #[test]
    fn a_nested_importer_flattens_its_path() {
        assert_eq!(importer_target_name("packages/legacy"), "packages_legacy");
    }

    #[test]
    fn a_tree_target_is_emitted_per_importer() {
        let trees = BTreeMap::from([(
            tid(".", false),
            everywhere(tree_of(
                &[("left-pad", ".pnpm/left-pad@1.3.0/node_modules/left-pad")],
                &[(
                    ".pnpm/left-pad@1.3.0/node_modules/left-pad",
                    "left-pad@1.3.0",
                )],
            )),
        )]);
        let table = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        let out = render(&table, &trees, "third-party/js", &BTreeMap::new()).unwrap();
        assert!(out.contains("node_modules_tree(\n    name = \"root_node_modules\","));
        assert!(out.contains("\"left-pad\": \".pnpm/left-pad@1.3.0/node_modules/left-pad\""));
        assert!(out.contains(
            "\".pnpm/left-pad@1.3.0/node_modules/left-pad\": \
             \"//third-party/js:left-pad@1.3.0\""
        ));
    }

    /// Peer-suffixed instances are separate copies in the tree but one
    /// archive: the package table has one entry, so one `npm_package`.
    #[test]
    fn two_peer_instances_of_one_package_share_one_archive_target() {
        let a = ".pnpm/p@1.0.0_x@1.0.0/node_modules/p";
        let b = ".pnpm/p@1.0.0_x@2.0.0/node_modules/p";
        let trees = BTreeMap::from([(
            tid(".", false),
            everywhere(tree_of(&[("p", a)], &[(a, "p@1.0.0"), (b, "p@1.0.0")])),
        )]);
        let table = one("p@1.0.0", entry("https://r/p.tgz", "package", &[]));
        let out = render(&table, &trees, "third-party/js", &BTreeMap::new()).unwrap();
        assert_eq!(out.matches("name = \"p@1.0.0\"").count(), 1, "{out}");
        for path in [a, b] {
            assert!(
                out.contains(&format!("\"{path}\": \"//third-party/js:p@1.0.0\"")),
                "{out}"
            );
        }
    }

    #[test]
    fn a_tree_naming_a_package_absent_from_the_table_is_an_error() {
        let trees = BTreeMap::from([(
            tid(".", false),
            everywhere(tree_of(
                &[],
                &[(".pnpm/ghost@1.0.0/node_modules/ghost", "ghost@1.0.0")],
            )),
        )]);
        let err = render(&BTreeMap::new(), &trees, "third-party/js", &BTreeMap::new()).unwrap_err();
        assert!(
            matches!(&err, BuckError::MissingPackage { package, .. } if package == "ghost@1.0.0"),
            "{err:?}"
        );
    }

    fn lib_target() -> BTreeMap<String, String> {
        BTreeMap::from([("packages/lib".to_string(), "//packages/lib:pkg".to_string())])
    }

    /// A tree holding one workspace copy of `packages/lib` and one archive
    /// copy of `left-pad`.
    fn with_workspace_copy() -> Trees {
        let mut tree = left_pad();
        tree.workspace_copies.insert(
            ".pnpm/lib@file+packages+lib/node_modules/lib".to_string(),
            "packages/lib".to_string(),
        );
        BTreeMap::from([(tid("packages/app", false), everywhere(tree))])
    }

    #[test]
    fn a_workspace_copy_is_rendered_under_workspace_copies() {
        let table = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        let out = render(
            &table,
            &with_workspace_copy(),
            "third-party/js",
            &lib_target(),
        )
        .unwrap();
        assert!(
            out.contains(
                "    copies = {\n        \
                 \".pnpm/left-pad@1.3.0/node_modules/left-pad\": \"//third-party/js:left-pad@1.3.0\",\n    \
                 },\n    workspace_copies = {\n        \
                 \".pnpm/lib@file+packages+lib/node_modules/lib\": \"//packages/lib:pkg\",\n    },\n"
            ),
            "{out}"
        );
        assert_eq!(out.matches("copies = {").count(), 2, "{out}");
        assert!(
            !out.contains("\"//packages/lib:pkg\",\n    },\n    workspace"),
            "{out}"
        );
    }

    /// A tree that is nothing but a workspace copy renders only `workspace_copies`.
    #[test]
    fn a_tree_with_only_a_workspace_copy_renders_workspace_copies() {
        let mut tree = tree_of(&[], &[]);
        tree.workspace_copies.insert(
            ".pnpm/lib@file+packages+lib/node_modules/lib".to_string(),
            "packages/lib".to_string(),
        );
        let trees = BTreeMap::from([(tid("packages/app", false), everywhere(tree))]);
        let out = render(&BTreeMap::new(), &trees, "third-party/js", &lib_target()).unwrap();
        assert!(
            out.contains(
                "    workspace_copies = {\n        \
                 \".pnpm/lib@file+packages+lib/node_modules/lib\": \"//packages/lib:pkg\",\n    },\n"
            ),
            "{out}"
        );
        assert!(!out.contains("    copies = {"), "{out}");
    }

    #[test]
    fn a_workspace_copy_with_no_label_is_an_error() {
        let table = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        let err = render(
            &table,
            &with_workspace_copy(),
            "third-party/js",
            &BTreeMap::new(),
        )
        .unwrap_err();
        assert!(
            matches!(&err, BuckError::MissingWorkspaceTarget { importer } if importer == "packages/lib"),
            "{err:?}"
        );
        let code = miette::Diagnostic::code(&err).unwrap().to_string();
        assert_eq!(code, "pudu::buckify::missing_workspace_target");
    }

    /// A workspace copy names an importer, not a package-table row, even
    /// when the two strings coincide.
    #[test]
    fn placed_packages_ignores_workspace_copies() {
        let mut table = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        table.insert(
            "packages/lib".to_string(),
            entry("https://r/x.tgz", "package", &[]),
        );
        let placed: Vec<&String> = placed_packages(&table, &with_workspace_copy())
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(placed, vec!["left-pad@1.3.0"]);
    }

    /// A tree is consumed from the importer's own package, outside
    /// `third_party_dir`. Buck2 rules default to private visibility, so
    /// without this every `node_binary` fails analysis with "is not visible
    /// to" — a failure no unit test on the store layout can reach.
    #[test]
    fn a_tree_target_is_visible_outside_the_third_party_directory() {
        let trees = BTreeMap::from([(tid("packages/app", false), everywhere(tree_of(&[], &[])))]);
        let out = render(&BTreeMap::new(), &trees, "third-party/js", &BTreeMap::new()).unwrap();
        assert!(out.contains("    visibility = [\"PUBLIC\"],\n)"), "{out}");
    }

    #[test]
    fn the_tree_macro_is_loaded() {
        let trees = BTreeMap::from([(tid(".", false), everywhere(tree_of(&[], &[])))]);
        let out = render(&BTreeMap::new(), &trees, "third-party/js", &BTreeMap::new()).unwrap();
        assert!(out.contains("\"node_modules_tree\""));
    }

    /// Two importers can flatten to the same target name. Emitting both would
    /// produce a duplicate-target error from buck2 naming neither importer.
    #[test]
    fn colliding_importer_names_are_rejected() {
        let trees = BTreeMap::from([
            (tid("a/b", false), everywhere(tree_of(&[], &[]))),
            (tid("a_b", false), everywhere(tree_of(&[], &[]))),
        ]);
        let err = render(&BTreeMap::new(), &trees, "third-party/js", &BTreeMap::new()).unwrap_err();
        match err {
            BuckError::ImporterNameCollision {
                target,
                first,
                second,
            } => {
                assert_eq!(target, "a_b_node_modules");
                assert_eq!(first, "importer `a/b`");
                assert_eq!(second, "importer `a_b`");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_empty_tree_still_renders_a_valid_target() {
        let trees = BTreeMap::from([(tid(".", true), everywhere(tree_of(&[], &[])))]);
        let out = render(&BTreeMap::new(), &trees, "third-party/js", &BTreeMap::new()).unwrap();
        assert!(
            out.ends_with(
                "\nnode_modules_tree(\n    name = \"root_node_modules_prod\",\n    \
                 visibility = [\"PUBLIC\"],\n)\n"
            ),
            "{out}"
        );
        assert!(!out.contains("copies ="), "{out}");
        assert!(!out.contains("links ="), "{out}");
    }

    #[test]
    fn the_prod_tree_is_named_with_a_prod_suffix() {
        let trees = BTreeMap::from([
            (tid("packages/app", true), everywhere(tree_of(&[], &[]))),
            (tid("packages/app", false), everywhere(tree_of(&[], &[]))),
        ]);
        let out = render(&BTreeMap::new(), &trees, "third-party/js", &BTreeMap::new()).unwrap();
        let full = out.find("name = \"packages_app_node_modules\",").unwrap();
        let prod = out
            .find("name = \"packages_app_node_modules_prod\",")
            .unwrap();
        assert!(full < prod, "full tree first: {out}");
    }

    /// An importer literally named `x_prod` and the production tree of `x`
    /// read alike, but their targets are `x_prod_node_modules` and
    /// `x_node_modules_prod`: buck2 sees two names, so pudu does too.
    #[test]
    fn an_importer_named_for_another_importers_prod_tree_is_accepted() {
        let trees = BTreeMap::from([
            (tid("x", true), everywhere(tree_of(&[], &[]))),
            (tid("x_prod", false), everywhere(tree_of(&[], &[]))),
        ]);
        let out = render(&BTreeMap::new(), &trees, "third-party/js", &BTreeMap::new()).unwrap();
        assert!(out.contains("name = \"x_node_modules_prod\","), "{out}");
        assert!(out.contains("name = \"x_prod_node_modules\","), "{out}");
    }

    // --- one tree per platform (design §6.1) -----------------------------

    fn left_pad() -> store::Tree {
        tree_of(
            &[("left-pad", ".pnpm/left-pad@1.3.0/node_modules/left-pad")],
            &[(
                ".pnpm/left-pad@1.3.0/node_modules/left-pad",
                "left-pad@1.3.0",
            )],
        )
    }

    fn with_native(native: &str) -> store::Tree {
        let mut t = left_pad();
        let dest = format!(".pnpm/{native}/node_modules/{native}");
        t.copies.insert(dest, native.to_string());
        t
    }

    fn native_table() -> BTreeMap<String, Entry> {
        let mut t = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        for k in ["arm@1.0.0", "x64@1.0.0"] {
            t.insert(k.to_string(), entry("https://r/n.tgz", "package", &[]));
        }
        t
    }

    #[test]
    fn identical_trees_on_every_platform_emit_one_target_and_no_select() {
        let trees = BTreeMap::from([(
            tid(".", false),
            on([
                ("linux-arm64-gnu", left_pad()),
                ("linux-x64-gnu", left_pad()),
            ]),
        )]);
        let table = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        let out = render(&table, &trees, "third-party/js", &BTreeMap::new()).unwrap();
        assert_eq!(out.matches("node_modules_tree(\n").count(), 1, "{out}");
        assert!(out.contains("name = \"root_node_modules\","), "{out}");
        assert!(!out.contains("--"), "{out}");
        assert!(!out.contains("alias("), "{out}");
        assert!(!out.contains("select("), "{out}");
    }

    #[test]
    fn differing_trees_emit_one_target_each_and_an_alias_selecting_between_them() {
        let trees = BTreeMap::from([(
            tid(".", false),
            on([
                ("linux-arm64-gnu", with_native("arm@1.0.0")),
                ("linux-x64-gnu", with_native("x64@1.0.0")),
            ]),
        )]);
        let out = render(&native_table(), &trees, "third-party/js", &BTreeMap::new()).unwrap();
        assert_eq!(out.matches("node_modules_tree(\n").count(), 2, "{out}");
        assert!(
            out.contains(
                "\nnode_modules_tree(\n    name = \"root_node_modules--linux-arm64-gnu\",\n"
            ),
            "{out}"
        );
        assert!(
            out.contains(
                "\nnode_modules_tree(\n    name = \"root_node_modules--linux-x64-gnu\",\n"
            ),
            "{out}"
        );
        assert!(
            out.ends_with(
                "\nalias(\n    \
                 name = \"root_node_modules\",\n    \
                 actual = select({\n        \
                 \"//third-party/js/config:linux-arm64-gnu\": \":root_node_modules--linux-arm64-gnu\",\n        \
                 \"//third-party/js/config:linux-x64-gnu\": \":root_node_modules--linux-x64-gnu\",\n    \
                 }),\n    \
                 visibility = [\"PUBLIC\"],\n\
                 )\n"
            ),
            "{out}"
        );
        // Each concrete tree holds its own platform's native package only.
        let arm = out.find("root_node_modules--linux-arm64-gnu\",\n").unwrap();
        let x64 = out.find("root_node_modules--linux-x64-gnu\",\n").unwrap();
        let arm_body = &out[arm..x64];
        assert!(arm_body.contains("//third-party/js:arm@1.0.0"), "{out}");
        assert!(!arm_body.contains("//third-party/js:x64@1.0.0"), "{out}");
    }

    /// Two platforms that share a tree share its target, named after the
    /// first of them in key order — but each still gets its own arm, or
    /// buck2 finds no match on the other.
    #[test]
    fn three_platforms_with_two_distinct_trees_get_three_arms_and_two_targets() {
        let trees = BTreeMap::from([(
            tid(".", false),
            on([
                ("a-arm64", with_native("arm@1.0.0")),
                ("b-x64-gnu", with_native("x64@1.0.0")),
                ("c-x64-musl", with_native("x64@1.0.0")),
            ]),
        )]);
        let out = render(&native_table(), &trees, "vendor/npm", &BTreeMap::new()).unwrap();
        assert_eq!(out.matches("node_modules_tree(\n").count(), 2, "{out}");
        assert!(
            out.contains("name = \"root_node_modules--a-arm64\","),
            "{out}"
        );
        assert!(
            out.contains("name = \"root_node_modules--b-x64-gnu\","),
            "{out}"
        );
        assert!(
            !out.contains("name = \"root_node_modules--c-x64-musl\""),
            "{out}"
        );
        for arm in [
            "\"//vendor/npm/config:a-arm64\": \":root_node_modules--a-arm64\",",
            "\"//vendor/npm/config:b-x64-gnu\": \":root_node_modules--b-x64-gnu\",",
            "\"//vendor/npm/config:c-x64-musl\": \":root_node_modules--b-x64-gnu\",",
        ] {
            assert!(out.contains(arm), "missing arm {arm}: {out}");
        }
        assert_eq!(out.matches("alias(").count(), 1, "{out}");
    }

    /// A configuration matching no platform must fail in buck2's own words,
    /// not silently build another architecture's tree.
    #[test]
    fn the_select_has_no_default_arm() {
        let trees = BTreeMap::from([(
            tid(".", false),
            on([
                ("linux-arm64-gnu", with_native("arm@1.0.0")),
                ("linux-x64-gnu", with_native("x64@1.0.0")),
            ]),
        )]);
        let out = render(&native_table(), &trees, "third-party/js", &BTreeMap::new()).unwrap();
        assert!(out.contains("select("), "{out}");
        assert!(!out.contains("DEFAULT"), "{out}");
    }

    /// TD-S2-01: the package table is lockfile-wide, but a package no tree
    /// places would be an archive fetched for nothing.
    #[test]
    fn a_package_no_tree_places_is_not_emitted() {
        let trees = BTreeMap::from([(
            tid(".", false),
            on([
                ("linux-arm64-gnu", with_native("arm@1.0.0")),
                ("linux-x64-gnu", left_pad()),
            ]),
        )]);
        let out = render(&native_table(), &trees, "third-party/js", &BTreeMap::new()).unwrap();
        assert_eq!(out.matches("npm_package(").count(), 2, "{out}");
        assert!(out.contains("name = \"arm@1.0.0\","), "{out}");
        assert!(out.contains("name = \"left-pad@1.3.0\","), "{out}");
        assert!(!out.contains("x64@1.0.0"), "{out}");
    }

    /// Importer `x`'s tree for platform `a_node_modules` is the concrete
    /// target `x_node_modules--a_node_modules`, which is also the public
    /// name of importer `x_node_modules--a`.
    #[test]
    fn a_concrete_tree_name_colliding_with_another_target_is_an_error() {
        let trees = BTreeMap::from([
            (
                tid("x", false),
                on([
                    ("a_node_modules", with_native("arm@1.0.0")),
                    ("b", with_native("x64@1.0.0")),
                ]),
            ),
            (
                tid("x_node_modules--a", false),
                on([("a_node_modules", left_pad()), ("b", left_pad())]),
            ),
        ]);
        let err = render(&native_table(), &trees, "third-party/js", &BTreeMap::new()).unwrap_err();
        match err {
            BuckError::ImporterNameCollision {
                target,
                first,
                second,
            } => {
                assert_eq!(target, "x_node_modules--a_node_modules");
                assert_eq!(first, "importer `x`, platform `a_node_modules`");
                assert_eq!(second, "importer `x_node_modules--a`");
            }
            other => panic!("{other:?}"),
        }
    }

    /// A package's two targets, `<name>` and `<name>.tgz`, are in the same
    /// namespace as the trees.
    /// Real package keys carry an `@`, so this needs contrived names: a
    /// platform key `a.tgz` makes the concrete tree
    /// `root_node_modules--a.tgz`, the download target of package
    /// `root_node_modules--a`.
    #[test]
    fn a_tree_named_like_a_package_download_is_an_error() {
        let table = one(
            "root_node_modules--a",
            entry("https://r/x.tgz", "package", &[]),
        );
        let odd = tree_of(
            &[],
            &[(".pnpm/odd/node_modules/odd", "root_node_modules--a")],
        );
        let trees = BTreeMap::from([(
            tid(".", false),
            on([("a.tgz", odd), ("b", tree_of(&[], &[]))]),
        )]);
        let err = render(&table, &trees, "third-party/js", &BTreeMap::new()).unwrap_err();
        match err {
            BuckError::ImporterNameCollision {
                target,
                first,
                second,
            } => {
                assert_eq!(target, "root_node_modules--a.tgz");
                assert_eq!(first, "package `root_node_modules--a` (its download)");
                assert_eq!(second, "importer `.`, platform `a.tgz`");
            }
            other => panic!("{other:?}"),
        }
    }

    // --- runtime_env and extra_deps --------------------------------------

    fn lp_table() -> BTreeMap<String, Entry> {
        one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]))
    }

    fn render_trees(per_platform: BTreeMap<String, store::Tree>) -> String {
        let trees = BTreeMap::from([(tid(".", false), per_platform)]);
        render(&lp_table(), &trees, "third-party/js", &BTreeMap::new()).unwrap()
    }

    #[test]
    fn a_tree_without_env_or_extra_deps_renders_neither_attribute() {
        let out = render_trees(everywhere(left_pad()));
        assert!(!out.contains("runtime_env"), "{out}");
        assert!(!out.contains("extra_deps"), "{out}");
    }

    #[test]
    fn runtime_env_and_extra_deps_are_emitted_sorted_on_the_tree() {
        let mut t = left_pad();
        t.runtime_env = BTreeMap::from([
            ("B_VAR".to_string(), "$(location //t:f)".to_string()),
            ("A_VAR".to_string(), "a b'c\"d$e".to_string()),
        ]);
        t.extra_deps = ["//t:z".to_string(), "//t:f".to_string()].into();
        let out = render_trees(everywhere(t));
        assert!(
            out.contains(
                "    runtime_env = {\n        \"A_VAR\": \"a b'c\\\"d$e\",\n        \
                 \"B_VAR\": \"$(location //t:f)\",\n    },\n    \
                 extra_deps = [\n        \"//t:f\",\n        \"//t:z\",\n    ],\n    \
                 visibility"
            ),
            "{out}"
        );
    }

    /// Two platforms whose trees differ only in `runtime_env` get one target
    /// each, as trees that differ in contents do.
    #[test]
    fn trees_differing_only_in_env_are_distinct_targets() {
        let mut a = left_pad();
        a.runtime_env = BTreeMap::from([("X".to_string(), "1".to_string())]);
        let b = left_pad();
        let out = render_trees(on([("linux-x64-gnu", a), ("darwin-arm64", b)]));
        assert!(
            out.contains("name = \"root_node_modules--darwin-arm64\""),
            "{out}"
        );
        assert!(
            out.contains("name = \"root_node_modules--linux-x64-gnu\""),
            "{out}"
        );
        assert_eq!(out.matches("runtime_env").count(), 1, "{out}");
    }
}
