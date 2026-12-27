//! The shape of a `fixups.toml`, its parsing, and section merging.

use std::collections::BTreeMap;

use toml::{Table, Value};

use super::cfg::Predicate;
use crate::buck::format::validate_bin_name;
use crate::config::Platform;
use crate::tarball::contained_path;

/// Keys that are planned but not acted on yet; rejected so a fixup never
/// silently does nothing.
const RESERVED: &[&str] = &[
    "extra_deps",
    "replace_deps",
    "runtime_env",
    "prefer_tarball",
    "scripts",
    "replace_community",
];

/// A problem found in one fixup file. The loader attaches the file path to
/// make a [`crate::error::FixupError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixupProblem {
    /// The file is not valid TOML.
    Syntax {
        reason: String,
        /// The text has a table header starting `[cfg(`, unquoted.
        quote_cfg_hint: bool,
    },
    UnknownKey {
        key: String,
        /// The `cfg(...)` section the key is in, without the brackets.
        section: Option<String>,
    },
    /// A bin name Buck cannot address as a sub-target.
    BadBinName {
        name: String,
    },
    /// A bin path that is empty, absolute or escapes the package.
    BadBinPath {
        name: String,
        path: String,
    },
    EmptyVisibility,
    /// A string with a control character (so it would not print on one line).
    ControlCharacter {
        key: String,
    },
    NotSupportedYet {
        key: String,
    },
    BadPredicate {
        predicate: String,
        reason: String,
    },
    /// A package-wide field inside a section whose predicate mentions a
    /// `target_*` key.
    PlatformVaryingField {
        field: String,
        predicate: String,
    },
    WrongType {
        key: String,
        expected: &'static str,
    },
}

/// The fields a fixup can set. Empty / `None` means "not set".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fields {
    pub omit_deps: Vec<String>,
    pub exclude_platforms: Vec<String>,
    pub bin: Option<BTreeMap<String, String>>,
    pub overlay: Option<String>,
    pub visibility: Vec<String>,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FixupFile {
    pub top: Fields,
    /// In file order.
    pub sections: Vec<(Predicate, Fields)>,
}

fn quote(s: &str) -> String {
    Value::String(s.to_string()).to_string()
}

fn list(items: &[String]) -> String {
    let inner: Vec<String> = items.iter().map(|s| quote(s)).collect();
    format!("[{}]", inner.join(", "))
}

fn key(k: &str) -> String {
    if !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        k.to_string()
    } else {
        quote(k)
    }
}

impl Fields {
    /// Set keys only, in schema order, one `key = value` per line.
    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        let mut put = |name: &str, value: String| {
            out.push_str(name);
            out.push_str(" = ");
            out.push_str(&value);
            out.push('\n');
        };
        if !self.omit_deps.is_empty() {
            put("omit_deps", list(&self.omit_deps));
        }
        if !self.exclude_platforms.is_empty() {
            put("exclude_platforms", list(&self.exclude_platforms));
        }
        if let Some(bin) = &self.bin {
            let entries: Vec<String> = bin
                .iter()
                .map(|(k, v)| format!("{} = {}", key(k), quote(v)))
                .collect();
            let body = if entries.is_empty() {
                "{}".to_string()
            } else {
                format!("{{ {} }}", entries.join(", "))
            };
            put("bin", body);
        }
        if let Some(overlay) = &self.overlay {
            put("overlay", quote(overlay));
        }
        if !self.visibility.is_empty() {
            put("visibility", list(&self.visibility));
        }
        if !self.labels.is_empty() {
            put("labels", list(&self.labels));
        }
        out
    }

    /// Lists union (first occurrence first); `bin` and `overlay` replace.
    fn merge(&mut self, other: &Fields) {
        fn union(into: &mut Vec<String>, from: &[String]) {
            for s in from {
                if !into.contains(s) {
                    into.push(s.clone());
                }
            }
        }
        union(&mut self.omit_deps, &other.omit_deps);
        union(&mut self.exclude_platforms, &other.exclude_platforms);
        union(&mut self.visibility, &other.visibility);
        union(&mut self.labels, &other.labels);
        if other.bin.is_some() {
            self.bin = other.bin.clone();
        }
        if other.overlay.is_some() {
            self.overlay = other.overlay.clone();
        }
    }
}

fn has_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

fn string_list(k: &str, v: &Value, problems: &mut Vec<FixupProblem>) -> Vec<String> {
    let out = string_list_unchecked(k, v, problems);
    if out.iter().any(|s| has_control(s)) {
        problems.push(FixupProblem::ControlCharacter { key: k.to_string() });
    }
    out
}

fn string_list_unchecked(k: &str, v: &Value, problems: &mut Vec<FixupProblem>) -> Vec<String> {
    let strings = v.as_array().and_then(|a| {
        a.iter()
            .map(|x| x.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()
    });
    strings.unwrap_or_else(|| {
        problems.push(FixupProblem::WrongType {
            key: k.to_string(),
            expected: "an array of strings",
        });
        Vec::new()
    })
}

/// Check each bin name and path the way vendor checks a packaged bin, and
/// return the map with each path normalised.
fn normalise_bin(
    bin: BTreeMap<String, String>,
    problems: &mut Vec<FixupProblem>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut control = false;
    for (name, path) in bin {
        if has_control(&name) || has_control(&path) {
            control = true;
            continue;
        }
        if validate_bin_name("", &name).is_err() {
            problems.push(FixupProblem::BadBinName { name: name.clone() });
        }
        // A packaged bin may start with `/` (pnpm joins it onto the package
        // path); a fixup is written by hand, so an absolute path is a mistake.
        match contained_path(&path).filter(|_| !path.starts_with('/')) {
            Some(p) => {
                out.insert(name, p);
            }
            None => problems.push(FixupProblem::BadBinPath { name, path }),
        }
    }
    if control {
        problems.push(FixupProblem::ControlCharacter {
            key: "bin".to_string(),
        });
    }
    out
}

/// Parse one table of fields. `section` is the predicate of a section, or
/// `None` for the top level.
fn fields(table: &Table, section: Option<&Predicate>, problems: &mut Vec<FixupProblem>) -> Fields {
    let mut f = Fields::default();
    for (k, v) in table {
        let package_wide = matches!(k.as_str(), "bin" | "overlay" | "visibility" | "labels");
        if package_wide && section.is_some_and(Predicate::mentions_platform) {
            problems.push(FixupProblem::PlatformVaryingField {
                field: k.clone(),
                predicate: String::new(),
            });
            continue;
        }
        match k.as_str() {
            "omit_deps" => f.omit_deps = string_list(k, v, problems),
            "exclude_platforms" => f.exclude_platforms = string_list(k, v, problems),
            "visibility" => {
                f.visibility = string_list(k, v, problems);
                if f.visibility.is_empty() && v.as_array().is_some_and(Vec::is_empty) {
                    problems.push(FixupProblem::EmptyVisibility);
                }
            }
            "labels" => f.labels = string_list(k, v, problems),
            "overlay" => match v.as_str() {
                Some(s) => {
                    if has_control(s) {
                        problems.push(FixupProblem::ControlCharacter { key: k.clone() });
                    }
                    f.overlay = Some(s.to_string());
                }
                None => problems.push(FixupProblem::WrongType {
                    key: k.clone(),
                    expected: "a string",
                }),
            },
            "bin" => {
                let map = v.as_table().and_then(|t| {
                    t.iter()
                        .map(|(n, p)| p.as_str().map(|p| (n.clone(), p.to_string())))
                        .collect::<Option<BTreeMap<_, _>>>()
                });
                match map {
                    Some(m) => f.bin = Some(normalise_bin(m, problems)),
                    None => problems.push(FixupProblem::WrongType {
                        key: k.clone(),
                        expected: "a table of strings",
                    }),
                }
            }
            r if RESERVED.contains(&r) => {
                problems.push(FixupProblem::NotSupportedYet { key: k.clone() })
            }
            _ => problems.push(FixupProblem::UnknownKey {
                key: k.clone(),
                section: None,
            }),
        }
    }
    f
}

impl FixupFile {
    /// Parse a fixup file. Every problem found is returned, not just the first.
    pub fn parse(text: &str) -> Result<FixupFile, Vec<FixupProblem>> {
        let table: Table = match text.parse() {
            Ok(t) => t,
            Err(e) => {
                return Err(vec![FixupProblem::Syntax {
                    reason: e.to_string(),
                    quote_cfg_hint: text.lines().any(|l| l.starts_with("[cfg(")),
                }]);
            }
        };
        let mut problems = Vec::new();
        let mut top_table = Table::new();
        let mut sections = Vec::new();
        for (k, v) in &table {
            let Some(inner) = k.strip_prefix("cfg(") else {
                top_table.insert(k.clone(), v.clone());
                continue;
            };
            let Some(body) = v.as_table() else {
                problems.push(FixupProblem::WrongType {
                    key: k.clone(),
                    expected: "a table",
                });
                continue;
            };
            let Some(pred_text) = inner.strip_suffix(')') else {
                problems.push(FixupProblem::BadPredicate {
                    predicate: k.clone(),
                    reason: "a section name must end with `)`".to_string(),
                });
                continue;
            };
            match Predicate::parse(pred_text) {
                Ok(pred) => {
                    let before = problems.len();
                    let f = fields(body, Some(&pred), &mut problems);
                    for p in &mut problems[before..] {
                        match p {
                            FixupProblem::PlatformVaryingField { predicate, .. } => {
                                *predicate = pred_text.to_string();
                            }
                            FixupProblem::UnknownKey { section, .. } => {
                                *section = Some(k.clone());
                            }
                            _ => {}
                        }
                    }
                    sections.push((pred, f));
                }
                Err(reason) => problems.push(FixupProblem::BadPredicate {
                    predicate: pred_text.to_string(),
                    reason,
                }),
            }
        }
        let top = fields(&top_table, None, &mut problems);
        if problems.is_empty() {
            Ok(FixupFile { top, sections })
        } else {
            Err(problems)
        }
    }

    /// The top level, then each matching section in file order.
    pub fn effective(&self, version: &str, platform: Option<&Platform>) -> Fields {
        let mut out = self.top.clone();
        for (pred, f) in &self.sections {
            if pred.eval(version, platform) {
                out.merge(f);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{Cpu, Os};

    fn linux() -> Platform {
        Platform {
            os: Os::Linux,
            cpu: Cpu::X64,
            libc: None,
            constraints: None,
        }
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn top_level_fields_parse() {
        let f = FixupFile::parse(
            r#"
omit_deps = ["a", "b"]
exclude_platforms = ["linux-x64"]
labels = ["l"]
visibility = ["PUBLIC"]
overlay = "files"
bin = { tool = "bin/tool.js" }
"#,
        )
        .unwrap();
        assert_eq!(f.top.omit_deps, s(&["a", "b"]));
        assert_eq!(f.top.exclude_platforms, s(&["linux-x64"]));
        assert_eq!(f.top.labels, s(&["l"]));
        assert_eq!(f.top.visibility, s(&["PUBLIC"]));
        assert_eq!(f.top.overlay.as_deref(), Some("files"));
        assert_eq!(f.top.bin.unwrap()["tool"], "bin/tool.js");
        assert!(f.sections.is_empty());
    }

    #[test]
    fn a_cfg_section_parses_with_its_predicate() {
        let f = FixupFile::parse("['cfg(target_os = \"linux\")']\nomit_deps = [\"x\"]\n").unwrap();
        assert_eq!(f.sections.len(), 1);
        assert_eq!(
            f.sections[0].0,
            Predicate::parse(r#"target_os = "linux""#).unwrap()
        );
        assert_eq!(f.sections[0].1.omit_deps, s(&["x"]));
        assert_eq!(f.top, Fields::default());
    }

    #[test]
    fn sections_keep_file_order() {
        let f = FixupFile::parse(
            "['cfg(version = \"2\")']\nlabels = [\"z\"]\n\
             ['cfg(version = \"1\")']\nlabels = [\"m\"]\n\
             ['cfg(version = \"0\")']\nlabels = [\"a\"]\n",
        )
        .unwrap();
        let labels: Vec<_> = f
            .sections
            .iter()
            .map(|(_, f)| f.labels[0].clone())
            .collect();
        assert_eq!(labels, s(&["z", "m", "a"]));
    }

    #[test]
    fn an_unknown_key_is_reported_with_its_name() {
        let e = FixupFile::parse("bogus = 1\n").unwrap_err();
        assert_eq!(
            e,
            vec![FixupProblem::UnknownKey {
                key: "bogus".into(),
                section: None
            }]
        );
    }

    #[test]
    fn each_reserved_key_is_reported_as_not_supported_yet() {
        for k in RESERVED {
            let e = FixupFile::parse(&format!("{k} = []\n")).unwrap_err();
            assert_eq!(
                e,
                vec![FixupProblem::NotSupportedYet { key: k.to_string() }]
            );
        }
        assert_eq!(RESERVED.len(), 6);
    }

    #[test]
    fn a_package_field_in_a_platform_section_is_an_error() {
        for (k, v) in [
            ("bin", "{ a = \"b\" }"),
            ("overlay", "\"d\""),
            ("visibility", "[\"PUBLIC\"]"),
            ("labels", "[\"l\"]"),
        ] {
            let text = format!("['cfg(target_os = \"linux\")']\n{k} = {v}\n");
            let e = FixupFile::parse(&text).unwrap_err();
            assert_eq!(
                e,
                vec![FixupProblem::PlatformVaryingField {
                    field: k.into(),
                    predicate: "target_os = \"linux\"".into()
                }]
            );
            // Fine under a version-only section.
            let ok = format!("['cfg(version = \"1\")']\n{k} = {v}\n");
            assert!(FixupFile::parse(&ok).is_ok(), "{k}");
        }
        // omit_deps and exclude_platforms may vary by platform.
        assert!(
            FixupFile::parse(
                "['cfg(target_os = \"linux\")']\nomit_deps = [\"a\"]\nexclude_platforms = [\"p\"]\n"
            )
            .is_ok()
        );
    }

    #[test]
    fn a_bad_predicate_and_wrong_types_are_reported() {
        let e = FixupFile::parse("['cfg(os = \"x\")']\nlabels = []\n").unwrap_err();
        assert!(matches!(e[0], FixupProblem::BadPredicate { .. }));
        let e = FixupFile::parse("labels = \"x\"\noverlay = 3\nbin = [1]\n").unwrap_err();
        assert_eq!(e.len(), 3);
        assert!(
            e.iter()
                .all(|p| matches!(p, FixupProblem::WrongType { .. }))
        );
        assert!(matches!(
            FixupFile::parse("= nope").unwrap_err()[0],
            FixupProblem::Syntax { .. }
        ));
    }

    #[test]
    fn every_problem_in_a_file_is_reported() {
        let e = FixupFile::parse("bogus = 1\nscripts = {}\n").unwrap_err();
        assert_eq!(e.len(), 2);
    }

    #[test]
    fn lists_union_in_first_occurrence_order() {
        let f = FixupFile::parse(
            "omit_deps = [\"b\", \"a\"]\nlabels = [\"x\"]\n\
             ['cfg(version = \"*\")']\nomit_deps = [\"a\", \"c\"]\nlabels = [\"x\", \"y\"]\n",
        )
        .unwrap();
        let e = f.effective("1.0.0", None);
        assert_eq!(e.omit_deps, s(&["b", "a", "c"]));
        assert_eq!(e.labels, s(&["x", "y"]));
    }

    #[test]
    fn bin_and_overlay_are_replaced_by_a_later_section() {
        let f = FixupFile::parse(
            "overlay = \"one\"\nbin = { a = \"1\" }\n\
             ['cfg(version = \"*\")']\noverlay = \"two\"\nbin = { b = \"2\" }\n",
        )
        .unwrap();
        let e = f.effective("1.0.0", None);
        assert_eq!(e.overlay.as_deref(), Some("two"));
        assert_eq!(e.bin.unwrap().keys().collect::<Vec<_>>(), vec!["b"]);
    }

    #[test]
    fn a_section_that_does_not_match_adds_nothing() {
        let f = FixupFile::parse(
            "labels = [\"t\"]\n['cfg(target_os = \"macos\")']\nomit_deps = [\"a\"]\n",
        )
        .unwrap();
        let e = f.effective("1.0.0", Some(&linux()));
        assert_eq!(e.omit_deps, Vec::<String>::new());
        assert_eq!(e.labels, s(&["t"]));
        assert_eq!(e, f.top);
    }

    #[test]
    fn to_toml_prints_set_keys_only_in_schema_order() {
        let f = Fields {
            labels: s(&["l"]),
            visibility: s(&["PUBLIC", "//a:b"]),
            overlay: Some("ov".into()),
            bin: Some(BTreeMap::from([
                ("z".to_string(), "z.js".to_string()),
                ("a".to_string(), "a.js".to_string()),
            ])),
            omit_deps: s(&["d"]),
            exclude_platforms: vec![],
        };
        assert_eq!(
            f.to_toml(),
            "omit_deps = [\"d\"]\n\
             bin = { a = \"a.js\", z = \"z.js\" }\n\
             overlay = \"ov\"\n\
             visibility = [\"PUBLIC\", \"//a:b\"]\n\
             labels = [\"l\"]\n"
        );
    }

    #[test]
    fn to_toml_of_default_is_empty() {
        assert_eq!(Fields::default().to_toml(), "");
    }

    fn problems(text: &str) -> Vec<FixupProblem> {
        FixupFile::parse(text).unwrap_err()
    }

    #[test]
    fn bin_paths_are_normalised() {
        let f =
            FixupFile::parse("bin = { isa = \"./cli/run.js\", b = \"a/../b\", c = \"x//y.js\" }\n")
                .unwrap();
        let bin = f.top.bin.unwrap();
        // `contained_path`, as for a packaged bin: `.` and `..` fold away.
        assert_eq!(bin["isa"], "cli/run.js");
        assert_eq!(bin["b"], "b");
        assert_eq!(bin["c"], "x/y.js");
    }

    #[test]
    fn a_bin_path_that_escapes_or_is_empty_is_refused_with_all_the_others() {
        let e = problems(
            "bin = { up = \"../x\", ok = \"a.js\", dot = \".\" }\nlabels = \"x\"\nbogus = 1\n",
        );
        assert!(e.contains(&FixupProblem::BadBinPath {
            name: "up".into(),
            path: "../x".into()
        }));
        assert!(e.contains(&FixupProblem::BadBinPath {
            name: "dot".into(),
            path: ".".into()
        }));
        assert_eq!(e.len(), 4, "{e:?}");
    }

    #[test]
    fn an_absolute_bin_path_is_refused() {
        // Packaged bins accept a leading `/` (pnpm joins it onto the package
        // path); a fixup is stricter, because nobody writes it on purpose.
        assert_eq!(
            problems("bin = { a = \"/x\" }\n"),
            vec![FixupProblem::BadBinPath {
                name: "a".into(),
                path: "/x".into()
            }]
        );
    }

    #[test]
    fn a_bad_bin_name_is_refused() {
        let e = problems("bin = { \"bad name\" = \"a.js\", \"bang!\" = \"b.js\" }\n");
        assert_eq!(e.len(), 2);
        assert!(e.contains(&FixupProblem::BadBinName {
            name: "bad name".into()
        }));
    }

    #[test]
    fn an_empty_visibility_is_refused_at_top_level_and_in_a_section() {
        assert_eq!(
            problems("visibility = []\n"),
            vec![FixupProblem::EmptyVisibility]
        );
        assert_eq!(
            problems("['cfg(version = \"1\")']\nvisibility = []\n"),
            vec![FixupProblem::EmptyVisibility]
        );
    }

    #[test]
    fn a_control_character_in_a_string_is_refused() {
        for text in [
            "labels = [\"a\\nb\"]\n",
            "visibility = [\"//a\\t:b\"]\n",
            "overlay = \"a\\nb\"\n",
            "omit_deps = [\"a\\u0007\"]\n",
            "exclude_platforms = [\"a\\rb\"]\n",
            "bin = { \"a\\nb\" = \"x.js\" }\n",
            "bin = { a = \"x\\ny.js\" }\n",
        ] {
            let e = problems(text);
            assert!(
                e.iter()
                    .any(|p| matches!(p, FixupProblem::ControlCharacter { .. })),
                "{text}: {e:?}"
            );
        }
        assert_eq!(
            problems("labels = [\"a\\nb\"]\n"),
            vec![FixupProblem::ControlCharacter {
                key: "labels".into()
            }]
        );
    }

    #[test]
    fn an_unknown_key_in_a_section_names_the_section() {
        assert_eq!(
            problems("['cfg(version = \"1\")']\nbogus = 1\n"),
            vec![FixupProblem::UnknownKey {
                key: "bogus".into(),
                section: Some("cfg(version = \"1\")".into())
            }]
        );
    }

    #[test]
    fn an_unquoted_cfg_table_name_gets_a_hint() {
        let e = problems("[cfg(target_os = \"linux\")]\nlabels = []\n");
        assert!(matches!(
            &e[0],
            FixupProblem::Syntax {
                quote_cfg_hint: true,
                ..
            }
        ));
        let e = problems("= nope\n");
        assert!(matches!(
            &e[0],
            FixupProblem::Syntax {
                quote_cfg_hint: false,
                ..
            }
        ));
    }

    #[test]
    fn a_later_section_wins_a_scalar_whatever_its_key_sorts_as() {
        // `*` sorts before `>=0`, so a key-sorted table would put it first;
        // file order holds only while the `toml` crate keeps it
        // (`preserve_order`).
        let f = FixupFile::parse(
            "['cfg(version = \">=0\")']\noverlay = \"first-in-file\"\n\
             ['cfg(version = \"*\")']\noverlay = \"last-in-file\"\n",
        )
        .unwrap();
        assert_eq!(
            f.effective("1.5.0", None).overlay.as_deref(),
            Some("last-in-file")
        );
    }
}
