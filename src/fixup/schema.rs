//! The shape of a `fixups.toml`, its parsing, and section merging.

use std::collections::BTreeMap;

use toml::{Table, Value};

use super::cfg::Predicate;
use crate::buck::format::validate_bin_name;
use crate::config::{Platform, is_buck_label};
use crate::tarball::contained_path;

/// Keys that are planned but not acted on yet; rejected so a fixup never
/// silently does nothing.
const RESERVED: &[&str] = &["prefer_tarball", "scripts"];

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
    /// A `runtime_env` name that is not `[A-Za-z_][A-Za-z0-9_]*`.
    BadEnvName {
        name: String,
    },
    /// A `$(` in a `runtime_env` value that is not `$(location <label>)`.
    BadEnvValue {
        name: String,
        text: String,
    },
    /// `runtime_env` setting `PATH`.
    EnvPath,
    /// A `runtime_env` value containing the reserved text `%PUDU_ROOT%`.
    EnvReserved {
        name: String,
    },
    /// `replace_deps`, which `replace_with` supersedes.
    ReplaceDeps,
    /// A key that only the top level may hold, found in a section.
    TopLevelOnly {
        key: String,
    },
    /// A key or value a community fixup may not hold.
    CommunityForbidden {
        key: String,
    },
    /// A `runtime_env` value of a community fixup holding `$(...)`, which
    /// names a target in the consuming repository. The key itself is allowed.
    CommunityEnvMacro {
        name: String,
    },
}

/// Which directory a fixup file was read from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Layer {
    /// `<third_party_dir>/community-fixups/`, the vendored snapshot.
    Community,
    /// `<third_party_dir>/fixups/`.
    #[default]
    Local,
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
    pub replace_with: Option<String>,
    pub runtime_env: Option<BTreeMap<String, String>>,
    pub extra_deps: Vec<String>,
    /// The layer `overlay` was set in. Filled in when the layers are merged
    /// (`FixupSet::effective`); never parsed or printed.
    pub overlay_layer: Option<Layer>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FixupFile {
    pub top: Fields,
    /// `replace_community = true`: ignore the community layer. Top level only.
    pub replace_community: bool,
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
        if let Some(label) = &self.replace_with {
            put("replace_with", quote(label));
        }
        if let Some(env) = &self.runtime_env {
            let entries: Vec<String> = env
                .iter()
                .map(|(k, v)| format!("{} = {}", key(k), quote(v)))
                .collect();
            let body = if entries.is_empty() {
                "{}".to_string()
            } else {
                format!("{{ {} }}", entries.join(", "))
            };
            put("runtime_env", body);
        }
        if !self.extra_deps.is_empty() {
            put("extra_deps", list(&self.extra_deps));
        }
        out
    }

    /// Lists union (first occurrence first); `bin` and `overlay` replace.
    pub(crate) fn merge(&mut self, other: &Fields) {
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
        union(&mut self.extra_deps, &other.extra_deps);
        if other.runtime_env.is_some() {
            self.runtime_env = other.runtime_env.clone();
        }
        if other.replace_with.is_some() {
            self.replace_with = other.replace_with.clone();
        }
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

/// `[A-Za-z_][A-Za-z0-9_]*`.
fn is_env_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Check each `runtime_env` name and value.
fn check_env(env: &BTreeMap<String, String>, problems: &mut Vec<FixupProblem>) {
    for name in env.keys().filter(|n| !is_env_name(n)) {
        problems.push(FixupProblem::BadEnvName { name: name.clone() });
    }
    if env.contains_key("PATH") {
        problems.push(FixupProblem::EnvPath);
    }
    if env.values().any(|v| has_control(v)) {
        problems.push(FixupProblem::ControlCharacter {
            key: "runtime_env".to_string(),
        });
    }
    for (name, value) in env {
        if let Some(text) = bad_macro(value) {
            problems.push(FixupProblem::BadEnvValue {
                name: name.clone(),
                text,
            });
        }
        if value.contains("%PUDU_ROOT%") {
            problems.push(FixupProblem::EnvReserved { name: name.clone() });
        }
    }
}

/// The first `$(` in `value` that does not open `$(location <label>)`, with
/// the text up to its closing `)` (or the end of the value).
fn bad_macro(value: &str) -> Option<String> {
    let mut rest = value;
    while let Some(at) = rest.find("$(") {
        let tail = &rest[at..];
        let close = tail.find(')');
        let ok = close.is_some_and(|c| {
            tail[2..c]
                .strip_prefix("location ")
                .is_some_and(|label| is_buck_label(label.trim()))
        });
        if !ok {
            return Some(tail[..close.map_or(tail.len(), |c| c + 1)].to_string());
        }
        rest = &tail[close.unwrap() + 1..];
    }
    None
}

/// Parse one table of fields. `section` is the predicate of a section, or
/// `None` for the top level.
fn fields(table: &Table, section: Option<&Predicate>, problems: &mut Vec<FixupProblem>) -> Fields {
    let mut f = Fields::default();
    for (k, v) in table {
        let package_wide = matches!(
            k.as_str(),
            "bin" | "overlay" | "visibility" | "labels" | "replace_with"
        );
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
            "extra_deps" => f.extra_deps = string_list(k, v, problems),
            "replace_with" => match v.as_str() {
                Some(s) => {
                    if has_control(s) {
                        problems.push(FixupProblem::ControlCharacter { key: k.clone() });
                    }
                    f.replace_with = Some(s.to_string());
                }
                None => problems.push(FixupProblem::WrongType {
                    key: k.clone(),
                    expected: "a string",
                }),
            },
            "runtime_env" => {
                let map = v.as_table().and_then(|t| {
                    t.iter()
                        .map(|(n, p)| p.as_str().map(|p| (n.clone(), p.to_string())))
                        .collect::<Option<BTreeMap<_, _>>>()
                });
                match map {
                    Some(m) => {
                        check_env(&m, problems);
                        f.runtime_env = Some(m);
                    }
                    None => problems.push(FixupProblem::WrongType {
                        key: k.clone(),
                        expected: "a table of strings",
                    }),
                }
            }
            "replace_deps" => problems.push(FixupProblem::ReplaceDeps),
            "replace_community" => problems.push(FixupProblem::TopLevelOnly { key: k.clone() }),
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

/// The keys and values a community fixup cannot hold: they name a target or
/// a platform in the consuming repository. One problem per key per table.
pub fn community_problems(file: &FixupFile) -> Vec<FixupProblem> {
    let mut out = Vec::new();
    let mut env_macros: Vec<String> = Vec::new();
    let mut forbid = |key: &str| out.push(FixupProblem::CommunityForbidden { key: key.into() });
    for f in std::iter::once(&file.top).chain(file.sections.iter().map(|(_, f)| f)) {
        if f.replace_with.is_some() {
            forbid("replace_with");
        }
        if !f.extra_deps.is_empty() {
            forbid("extra_deps");
        }
        if !f.visibility.is_empty() {
            forbid("visibility");
        }
        for (name, value) in f.runtime_env.iter().flatten() {
            if value.contains("$(") {
                env_macros.push(name.clone());
            }
        }
        if !f.exclude_platforms.is_empty() {
            forbid("exclude_platforms");
        }
    }
    if file.replace_community {
        forbid("replace_community");
    }
    env_macros.sort();
    env_macros.dedup();
    out.extend(
        env_macros
            .into_iter()
            .map(|name| FixupProblem::CommunityEnvMacro { name }),
    );
    out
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
        let replace_community = match top_table.remove("replace_community") {
            None => false,
            Some(Value::Boolean(b)) => b,
            Some(_) => {
                problems.push(FixupProblem::WrongType {
                    key: "replace_community".to_string(),
                    expected: "a boolean",
                });
                false
            }
        };
        let top = fields(&top_table, None, &mut problems);
        if problems.is_empty() {
            Ok(FixupFile {
                top,
                replace_community,
                sections,
            })
        } else {
            Err(problems)
        }
    }

    /// The `replace_with` label in force for `version`: the last matching
    /// section's, else the top level's.
    pub fn replace_with(&self, version: &str) -> Option<&str> {
        self.sections
            .iter()
            .rev()
            .filter(|(pred, _)| pred.eval(version, None))
            .find_map(|(_, f)| f.replace_with.as_deref())
            .or(self.top.replace_with.as_deref())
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
        assert_eq!(RESERVED.len(), 2);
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
            ..Fields::default()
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
    fn the_three_target_keys_parse() {
        let f = FixupFile::parse(
            "replace_with = \"//t:b\"\nruntime_env = { A = \"$(location //c:l)\", _b1 = \"x\" }\nextra_deps = [\"//c:l\", \"x//d:e\"]\n",
        )
        .unwrap();
        assert_eq!(f.top.replace_with.as_deref(), Some("//t:b"));
        let env = f.top.runtime_env.unwrap();
        assert_eq!(env["A"], "$(location //c:l)");
        assert_eq!(env["_b1"], "x");
        assert_eq!(f.top.extra_deps, s(&["//c:l", "x//d:e"]));
        assert!(FixupFile::parse("replace_with = 1\n").is_err());
        assert!(FixupFile::parse("runtime_env = [\"a\"]\n").is_err());
        assert!(FixupFile::parse("runtime_env = { A = 1 }\n").is_err());
    }

    #[test]
    fn replace_with_in_a_platform_section_is_an_error() {
        assert_eq!(
            problems("['cfg(target_os = \"linux\")']\nreplace_with = \"//a:b\"\n"),
            vec![FixupProblem::PlatformVaryingField {
                field: "replace_with".into(),
                predicate: "target_os = \"linux\"".into()
            }]
        );
        let f = FixupFile::parse("['cfg(version = \"1\")']\nreplace_with = \"//a:b\"\n").unwrap();
        assert_eq!(f.replace_with("1.0.0"), Some("//a:b"));
        assert_eq!(f.replace_with("2.0.0"), None);
    }

    #[test]
    fn runtime_env_and_extra_deps_may_vary_by_platform() {
        let f = FixupFile::parse(
            "['cfg(target_os = \"linux\")']\nruntime_env = { A = \"1\" }\nextra_deps = [\"//a:b\"]\n",
        )
        .unwrap();
        let e = f.effective("1.0.0", Some(&linux()));
        assert_eq!(e.runtime_env.unwrap()["A"], "1");
        assert_eq!(e.extra_deps, s(&["//a:b"]));
        assert_eq!(f.effective("1.0.0", None), Fields::default());
    }

    #[test]
    fn runtime_env_is_replaced_whole_by_a_later_section() {
        let f = FixupFile::parse(
            "runtime_env = { A = \"1\", B = \"2\" }\n\
             ['cfg(version = \"*\")']\nruntime_env = { C = \"3\" }\n",
        )
        .unwrap();
        let env = f.effective("1.0.0", None).runtime_env.unwrap();
        assert_eq!(env.keys().collect::<Vec<_>>(), vec!["C"]);
    }

    #[test]
    fn extra_deps_union_in_first_occurrence_order() {
        let f = FixupFile::parse(
            "extra_deps = [\"//b:b\", \"//a:a\"]\n\
             ['cfg(version = \"*\")']\nextra_deps = [\"//a:a\", \"//c:c\"]\n",
        )
        .unwrap();
        assert_eq!(
            f.effective("1.0.0", None).extra_deps,
            s(&["//b:b", "//a:a", "//c:c"])
        );
    }

    #[test]
    fn replace_deps_is_an_error_naming_replace_with() {
        assert_eq!(
            problems("replace_deps = {}\n"),
            vec![FixupProblem::ReplaceDeps]
        );
    }

    #[test]
    fn a_bad_env_name_is_an_error() {
        for name in ["\"1X\"", "\"A-B\"", "\"\""] {
            let e = problems(&format!("runtime_env = {{ {name} = \"v\" }}\n"));
            assert!(
                matches!(&e[..], [FixupProblem::BadEnvName { .. }]),
                "{name}: {e:?}"
            );
        }
    }

    fn env_problems(value: &str) -> Vec<FixupProblem> {
        problems(&format!("runtime_env = {{ A = '{value}' }}\n"))
    }

    #[test]
    fn only_location_macros_may_follow_a_dollar_paren() {
        for ok in [
            "a$b",
            "$HOME",
            "cost $",
            "$(location //x:y)",
            "p=$(location //x:y)/z:$(location c//a:b)",
            "$(location  //x:y)",
            "$(location //x:y )",
        ] {
            assert!(
                FixupFile::parse(&format!("runtime_env = {{ A = '{ok}' }}\n")).is_ok(),
                "{ok}"
            );
        }
        for (bad, text) in [
            ("$(whoami)", "$(whoami)"),
            ("x $(exe //x:y) y", "$(exe //x:y)"),
            ("$(location //x:y", "$(location //x:y"),
            ("$(location nope)", "$(location nope)"),
            ("$(location )", "$(location )"),
            ("$(location //a b:c)", "$(location //a b:c)"),
            ("$(", "$("),
        ] {
            assert_eq!(
                env_problems(bad),
                vec![FixupProblem::BadEnvValue {
                    name: "A".into(),
                    text: text.into()
                }],
                "{bad}"
            );
        }
    }

    #[test]
    fn runtime_env_cannot_set_path() {
        assert_eq!(
            problems("runtime_env = { PATH = \"/x\" }\n"),
            vec![FixupProblem::EnvPath]
        );
        assert!(FixupFile::parse("runtime_env = { PATHS = \"/x\" }\n").is_ok());
    }

    #[test]
    fn a_value_cannot_contain_the_reserved_root_text() {
        assert_eq!(
            env_problems("a%PUDU_ROOT%/b"),
            vec![FixupProblem::EnvReserved { name: "A".into() }]
        );
        assert!(FixupFile::parse("runtime_env = { A = '%PUDU_ROOT' }\n").is_ok());
    }

    #[test]
    fn a_control_character_in_an_env_value_is_an_error() {
        assert_eq!(
            problems("runtime_env = { A = \"a\\nb\" }\n"),
            vec![FixupProblem::ControlCharacter {
                key: "runtime_env".into()
            }]
        );
        assert_eq!(
            problems("replace_with = \"//a\\n:b\"\n"),
            vec![FixupProblem::ControlCharacter {
                key: "replace_with".into()
            }]
        );
    }

    #[test]
    fn to_toml_prints_the_target_keys_after_labels() {
        let f = Fields {
            labels: s(&["l"]),
            replace_with: Some("//a:b".into()),
            runtime_env: Some(BTreeMap::from([
                ("Z".to_string(), "z".to_string()),
                ("A".to_string(), "$(location //c:d)".to_string()),
            ])),
            extra_deps: s(&["//c:d"]),
            ..Fields::default()
        };
        assert_eq!(
            f.to_toml(),
            "labels = [\"l\"]\n\
             replace_with = \"//a:b\"\n\
             runtime_env = { A = \"$(location //c:d)\", Z = \"z\" }\n\
             extra_deps = [\"//c:d\"]\n"
        );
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

    #[test]
    fn replace_community_parses_at_the_top_level() {
        let f = FixupFile::parse("replace_community = true\n").unwrap();
        assert!(f.replace_community);
        assert_eq!(f.top, Fields::default());
        assert!(
            !FixupFile::parse("replace_community = false\n")
                .unwrap()
                .replace_community
        );
        assert!(!FixupFile::parse("").unwrap().replace_community);
    }

    #[test]
    fn replace_community_in_a_section_is_an_error() {
        let e =
            FixupFile::parse("['cfg(version = \"1\")']\nreplace_community = true\n").unwrap_err();
        assert_eq!(
            e,
            vec![FixupProblem::TopLevelOnly {
                key: "replace_community".into()
            }]
        );
    }

    #[test]
    fn community_problems_names_each_forbidden_key() {
        let f = FixupFile::parse(
            "replace_with = \"//a:b\"\nextra_deps = [\"//a:c\"]\nvisibility = [\"PUBLIC\"]\n\
             runtime_env = { X = \"$(location //a:d)\" }\nreplace_community = true\n\
             exclude_platforms = [\"linux-x64\"]\n",
        )
        .unwrap();
        let keys: Vec<String> = community_problems(&f)
            .into_iter()
            .map(|p| match p {
                FixupProblem::CommunityForbidden { key } => key,
                FixupProblem::CommunityEnvMacro { name } => {
                    assert_eq!(name, "X");
                    "runtime_env".to_string()
                }
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(keys.len(), 6, "{keys:?}");
        for k in [
            "replace_with",
            "extra_deps",
            "visibility",
            "runtime_env",
            "replace_community",
            "exclude_platforms",
        ] {
            assert!(keys.iter().any(|x| x == k), "{k} missing from {keys:?}");
        }
    }

    #[test]
    fn a_forbidden_key_in_a_section_is_found() {
        let f = FixupFile::parse("['cfg(version = \"1\")']\nextra_deps = [\"//a:c\"]\n").unwrap();
        assert_eq!(community_problems(&f).len(), 1);
    }

    #[test]
    fn a_plain_runtime_env_value_is_allowed_in_a_community_fixup() {
        let f = FixupFile::parse(
            "runtime_env = { X = \"1\" }\nomit_deps = [\"a\"]\nlabels = [\"l\"]\nbin = { t = \"b/t\" }\noverlay = \"o\"\n",
        )
        .unwrap();
        assert_eq!(community_problems(&f), vec![]);
    }
}
