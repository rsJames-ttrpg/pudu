//! `BUCK` — one `npm_package` per package table entry.
//!
//! Facts are inline rather than loaded from a generated data file
//! (TD-S4-01, decided against in spec §10): `packages.toml` is already the
//! committed, reviewable hash record, so a `vendor.bzl` would put the same
//! several hundred hashes in a third generated file and add a Starlark writer
//! whose escaping must track a reader.

use std::collections::BTreeMap;

use crate::buck::HEADER;
use crate::buck::format::{starlark_string, validate_bin_name};
use crate::buck::store;
use crate::error::BuckError;
use crate::lock::snapshot_key::target_name;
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
    /// The target-name stem: the importer's name, plus `_prod` for the
    /// production tree. Two trees must not share one.
    fn stem(&self) -> String {
        let name = importer_target_name(&self.importer);
        if self.prod {
            format!("{name}_prod")
        } else {
            name
        }
    }

    /// The target's name: `<importer>_node_modules`, plus `_prod`.
    fn target(&self) -> String {
        let name = importer_target_name(&self.importer);
        if self.prod {
            format!("{name}_node_modules_prod")
        } else {
            format!("{name}_node_modules")
        }
    }

    /// How an error names this tree to the person who must fix it.
    fn describe(&self) -> String {
        if self.prod {
            format!("{} (production tree)", self.importer)
        } else {
            self.importer.clone()
        }
    }
}

pub fn render(
    entries: &BTreeMap<String, Entry>,
    trees: &BTreeMap<TreeId, store::Tree>,
    third_party_label: &str,
) -> Result<String, BuckError> {
    let mut out = String::from(HEADER);
    out.push('\n');
    let symbols: Vec<String> = LOADED_SYMBOLS.iter().map(|s| starlark_string(s)).collect();
    out.push_str(&format!(
        "load(\"//{third_party_label}:pudu.bzl\", {})\n",
        symbols.join(", ")
    ));

    // BTreeMap iteration is key order — lexicographic by `name@version`,
    // the same order packages.toml is written in.
    for (key, e) in entries {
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
        out.push_str(")\n");
    }

    // Two `node_modules_tree`s per importer, in `BTreeMap` order (importer
    // path, then full before production). Two importers can flatten to the
    // same target name (`a/b` and `a_b`), which would produce a
    // duplicate-target error from buck2 naming neither importer — caught
    // here instead. The check is on the stem including `_prod`, so an
    // importer named `x_prod` and the production tree of `x` are rejected
    // too, though buck2 would see distinct target names: they read as the
    // same thing.
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for (id, tree) in trees {
        let importer = &id.importer;
        let stem = id.stem();
        if let Some(first) = seen.get(&stem) {
            return Err(BuckError::ImporterNameCollision {
                target: stem,
                first: first.clone(),
                second: id.describe(),
            });
        }
        seen.insert(stem, id.describe());

        out.push_str("\nnode_modules_tree(\n");
        out.push_str(&format!("    name = {},\n", starlark_string(&id.target())));
        if !tree.copies.is_empty() {
            out.push_str("    copies = {\n");
            for (dest, key) in &tree.copies {
                if !entries.contains_key(key) {
                    return Err(BuckError::MissingPackage {
                        importer: importer.clone(),
                        instance: dest.clone(),
                        package: key.clone(),
                    });
                }
                out.push_str(&format!(
                    "        {}: {},\n",
                    starlark_string(dest),
                    starlark_string(&format!("//{third_party_label}:{}", target_name(key)))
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
        // A tree is consumed by a `node_binary` in the importer's own
        // package, which is outside `third_party_dir`, so the target cannot
        // be private. PUBLIC is sufficient rather than necessary: pudu knows
        // each tree's single consumer, so a list naming just that importer's
        // package would work too, and would be tighter. PUBLIC is what
        // `npm_package` already defaults to inside the macro, and matching it
        // keeps one story for the whole generated file; `node_modules_tree`
        // is a rule, not a macro, so it has to be stated here.
        out.push_str("    visibility = [\"PUBLIC\"],\n");
        out.push_str(")\n");
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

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

    #[test]
    fn the_file_opens_with_the_banner_and_loads_the_macro() {
        let t = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        let out = render(&t, &BTreeMap::new(), "third-party/js").unwrap();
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
        let bzl = crate::buck::bzl::render();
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
        let out = render(&t, &BTreeMap::new(), "vendor/npm").unwrap();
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
        let out = render(&t, &BTreeMap::new(), "third-party/js").unwrap();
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
        let out = render(&t, &BTreeMap::new(), "third-party/js").unwrap();
        assert!(!out.contains("root ="), "{out}");
        assert!(!out.contains("node v22.20"), "{out}");
        assert!(!out.contains("strip_prefix"));
    }

    #[test]
    fn bin_is_omitted_when_empty_and_sorted_when_present() {
        let empty = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        assert!(
            !render(&empty, &BTreeMap::new(), "third-party/js")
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
        let out = render(&two, &BTreeMap::new(), "third-party/js").unwrap();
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
        let out = render(&t, &BTreeMap::new(), "third-party/js").unwrap();
        assert!(out.find("alpha@1.0.0").unwrap() < out.find("zeta@1.0.0").unwrap());
    }

    #[test]
    fn two_versions_of_one_package_get_two_targets() {
        let mut t = one("semver@7.6.3", entry("https://r/s7.tgz", "package", &[]));
        t.insert(
            "semver@6.3.1".to_string(),
            entry("https://r/s6.tgz", "package", &[]),
        );
        let out = render(&t, &BTreeMap::new(), "third-party/js").unwrap();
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
        let err = render(&t, &BTreeMap::new(), "third-party/js").unwrap_err();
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
            render(&t, &BTreeMap::new(), "third-party/js").unwrap(),
            render(&t, &BTreeMap::new(), "third-party/js").unwrap()
        );
    }

    #[test]
    fn sha512_and_has_install_script_do_not_reach_the_output() {
        // sha512 is unverifiable by Buck2 (design §4); has_install_script is
        // S6's gate, not an npm_package attribute.
        let t = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        let out = render(&t, &BTreeMap::new(), "third-party/js").unwrap();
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
        }
    }

    fn tid(importer: &str, prod: bool) -> TreeId {
        TreeId {
            importer: importer.to_string(),
            prod,
        }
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
            tree_of(
                &[("left-pad", ".pnpm/left-pad@1.3.0/node_modules/left-pad")],
                &[(
                    ".pnpm/left-pad@1.3.0/node_modules/left-pad",
                    "left-pad@1.3.0",
                )],
            ),
        )]);
        let table = one("left-pad@1.3.0", entry("https://r/lp.tgz", "package", &[]));
        let out = render(&table, &trees, "third-party/js").unwrap();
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
            tree_of(&[("p", a)], &[(a, "p@1.0.0"), (b, "p@1.0.0")]),
        )]);
        let table = one("p@1.0.0", entry("https://r/p.tgz", "package", &[]));
        let out = render(&table, &trees, "third-party/js").unwrap();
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
            tree_of(
                &[],
                &[(".pnpm/ghost@1.0.0/node_modules/ghost", "ghost@1.0.0")],
            ),
        )]);
        let err = render(&BTreeMap::new(), &trees, "third-party/js").unwrap_err();
        assert!(
            matches!(&err, BuckError::MissingPackage { package, .. } if package == "ghost@1.0.0"),
            "{err:?}"
        );
    }

    /// A tree is consumed from the importer's own package, outside
    /// `third_party_dir`. Buck2 rules default to private visibility, so
    /// without this every `node_binary` fails analysis with "is not visible
    /// to" — a failure no unit test on the store layout can reach.
    #[test]
    fn a_tree_target_is_visible_outside_the_third_party_directory() {
        let trees = BTreeMap::from([(tid("packages/app", false), tree_of(&[], &[]))]);
        let out = render(&BTreeMap::new(), &trees, "third-party/js").unwrap();
        assert!(out.contains("    visibility = [\"PUBLIC\"],\n)"), "{out}");
    }

    #[test]
    fn the_tree_macro_is_loaded() {
        let trees = BTreeMap::from([(tid(".", false), tree_of(&[], &[]))]);
        let out = render(&BTreeMap::new(), &trees, "third-party/js").unwrap();
        assert!(out.contains("\"node_modules_tree\""));
    }

    /// Two importers can flatten to the same target name. Emitting both would
    /// produce a duplicate-target error from buck2 naming neither importer.
    #[test]
    fn colliding_importer_names_are_rejected() {
        let trees = BTreeMap::from([
            (tid("a/b", false), tree_of(&[], &[])),
            (tid("a_b", false), tree_of(&[], &[])),
        ]);
        let err = render(&BTreeMap::new(), &trees, "third-party/js").unwrap_err();
        assert!(matches!(err, BuckError::ImporterNameCollision { .. }));
    }

    #[test]
    fn an_empty_tree_still_renders_a_valid_target() {
        let trees = BTreeMap::from([(tid(".", true), tree_of(&[], &[]))]);
        let out = render(&BTreeMap::new(), &trees, "third-party/js").unwrap();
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
            (tid("packages/app", true), tree_of(&[], &[])),
            (tid("packages/app", false), tree_of(&[], &[])),
        ]);
        let out = render(&BTreeMap::new(), &trees, "third-party/js").unwrap();
        let full = out.find("name = \"packages_app_node_modules\",").unwrap();
        let prod = out
            .find("name = \"packages_app_node_modules_prod\",")
            .unwrap();
        assert!(full < prod, "full tree first: {out}");
    }

    /// An importer literally named `x_prod` and the production tree of `x`
    /// both stem `x_prod`.
    #[test]
    fn an_importer_named_for_another_importers_prod_tree_is_rejected() {
        let trees = BTreeMap::from([
            (tid("x", true), tree_of(&[], &[])),
            (tid("x_prod", false), tree_of(&[], &[])),
        ]);
        let err = render(&BTreeMap::new(), &trees, "third-party/js").unwrap_err();
        match err {
            BuckError::ImporterNameCollision {
                target,
                first,
                second,
            } => {
                assert_eq!(target, "x_prod");
                assert_eq!(first, "x (production tree)");
                assert_eq!(second, "x_prod");
            }
            other => panic!("{other:?}"),
        }
    }
}
