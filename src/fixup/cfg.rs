//! `cfg()` predicates over a package version and a platform.
//!
//! Grammar: `key = "string"`, `all(p, ...)`, `any(p, ...)`, `not(p)`; trailing
//! commas are allowed in lists. Keys: `version` (a semver requirement),
//! `target_os`, `target_arch`, `target_env` (reindeer's vocabulary).

use semver::{Version, VersionReq};

use crate::config::Platform;
use crate::platform::{Cpu, Libc, Os};

#[derive(Debug, Clone, PartialEq)]
pub enum Predicate {
    Version(VersionReq),
    TargetOs(Os),
    TargetArch(Cpu),
    TargetEnv(Libc),
    All(Vec<Predicate>),
    Any(Vec<Predicate>),
    Not(Box<Predicate>),
}

impl Predicate {
    /// Parse the text inside `cfg(` ... `)`.
    pub fn parse(s: &str) -> Result<Predicate, String> {
        let mut p = Parser { rest: s, depth: 0 };
        let pred = p.predicate()?;
        p.skip_ws();
        if !p.rest.is_empty() {
            return Err(format!("unexpected text `{}`", p.rest));
        }
        Ok(pred)
    }

    /// With `platform = None` every `target_*` leaf is false. A version that
    /// is not semver matches no `version` leaf.
    pub fn eval(&self, version: &str, platform: Option<&Platform>) -> bool {
        match self {
            Predicate::Version(req) => Version::parse(version).is_ok_and(|v| req.matches(&v)),
            Predicate::TargetOs(os) => platform.is_some_and(|p| p.os == *os),
            Predicate::TargetArch(cpu) => platform.is_some_and(|p| p.cpu == *cpu),
            Predicate::TargetEnv(libc) => platform.is_some_and(|p| p.libc == Some(*libc)),
            Predicate::All(ps) => ps.iter().all(|p| p.eval(version, platform)),
            Predicate::Any(ps) => ps.iter().any(|p| p.eval(version, platform)),
            Predicate::Not(p) => !p.eval(version, platform),
        }
    }

    /// Whether any leaf is a `target_*` key.
    pub fn mentions_platform(&self) -> bool {
        match self {
            Predicate::Version(_) => false,
            Predicate::TargetOs(_) | Predicate::TargetArch(_) | Predicate::TargetEnv(_) => true,
            Predicate::All(ps) | Predicate::Any(ps) => ps.iter().any(Predicate::mentions_platform),
            Predicate::Not(p) => p.mentions_platform(),
        }
    }
}

/// The deepest `all`/`any`/`not` nesting a predicate may have.
const MAX_DEPTH: usize = 64;

struct Parser<'a> {
    rest: &'a str,
    /// How many `all`/`any`/`not` enclose the predicate being parsed.
    depth: usize,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn eat(&mut self, c: char) -> bool {
        self.skip_ws();
        match self.rest.strip_prefix(c) {
            Some(r) => {
                self.rest = r;
                true
            }
            None => false,
        }
    }

    fn expect(&mut self, c: char) -> Result<(), String> {
        if self.eat(c) {
            Ok(())
        } else if self.rest.is_empty() {
            Err(format!("expected `{c}` but the predicate ended"))
        } else {
            Err(format!("expected `{c}` before `{}`", self.rest))
        }
    }

    fn ident(&mut self) -> Result<&str, String> {
        self.skip_ws();
        let end = self
            .rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(self.rest.len());
        if end == 0 {
            return Err(if self.rest.is_empty() {
                "expected a predicate but the text ended".to_string()
            } else {
                format!("expected a predicate before `{}`", self.rest)
            });
        }
        let (id, rest) = self.rest.split_at(end);
        self.rest = rest;
        Ok(id)
    }

    fn string(&mut self) -> Result<&str, String> {
        self.skip_ws();
        let Some(r) = self.rest.strip_prefix('"') else {
            return Err("expected a quoted string".to_string());
        };
        let Some(end) = r.find('"') else {
            return Err("unterminated string".to_string());
        };
        self.rest = &r[end + 1..];
        Ok(&r[..end])
    }

    fn list(&mut self) -> Result<Vec<Predicate>, String> {
        self.expect('(')?;
        let mut out = Vec::new();
        loop {
            if self.eat(')') {
                return Ok(out);
            }
            out.push(self.predicate()?);
            if !self.eat(',') {
                self.expect(')')?;
                return Ok(out);
            }
        }
    }

    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
        if self.depth >= MAX_DEPTH {
            return Err(format!(
                "the predicate is nested too deeply (more than {MAX_DEPTH} levels)"
            ));
        }
        self.depth += 1;
        let out = f(self);
        self.depth -= 1;
        out
    }

    fn predicate(&mut self) -> Result<Predicate, String> {
        let id = self.ident()?.to_string();
        match id.as_str() {
            "all" => Ok(Predicate::All(self.nested(Self::list)?)),
            "any" => Ok(Predicate::Any(self.nested(Self::list)?)),
            "not" => self.nested(|s| {
                s.expect('(')?;
                let p = s.predicate()?;
                s.eat(',');
                s.expect(')')?;
                Ok(Predicate::Not(Box::new(p)))
            }),
            "version" | "target_os" | "target_arch" | "target_env" => {
                self.expect('=')?;
                let v = self.string()?.to_string();
                leaf(&id, &v)
            }
            other => Err(format!(
                "unknown predicate `{other}` (expected version, target_os, target_arch, \
                 target_env, all, any or not)"
            )),
        }
    }
}

fn leaf(key: &str, value: &str) -> Result<Predicate, String> {
    let bad = |expected: &str| format!("`{key} = \"{value}\"` is not valid; expected {expected}");
    match key {
        "version" => VersionReq::parse(value)
            .map(Predicate::Version)
            .map_err(|e| format!("`{value}` is not a semver requirement: {e}")),
        "target_os" => match value {
            "linux" => Ok(Predicate::TargetOs(Os::Linux)),
            "macos" => Ok(Predicate::TargetOs(Os::Darwin)),
            "windows" => Ok(Predicate::TargetOs(Os::Win32)),
            _ => Err(bad("linux, macos or windows")),
        },
        "target_arch" => match value {
            "x86_64" => Ok(Predicate::TargetArch(Cpu::X64)),
            "aarch64" => Ok(Predicate::TargetArch(Cpu::Arm64)),
            _ => Err(bad("x86_64 or aarch64")),
        },
        _ => match value {
            "gnu" => Ok(Predicate::TargetEnv(Libc::Glibc)),
            "musl" => Ok(Predicate::TargetEnv(Libc::Musl)),
            _ => Err(bad("gnu or musl")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plat(os: Os, cpu: Cpu, libc: Option<Libc>) -> Platform {
        Platform {
            os,
            cpu,
            libc,
            constraints: None,
        }
    }

    fn p(s: &str) -> Predicate {
        Predicate::parse(s).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    #[test]
    fn version_req_matches() {
        let q = p(r#"version = ">=0.33, <1""#);
        assert!(q.eval("0.33.5", None));
        assert!(!q.eval("1.0.0", None));
        assert!(!q.eval("0.32.9", None));
    }

    #[test]
    fn a_non_semver_version_matches_no_version_predicate() {
        let v = "https://x/y.tgz";
        assert!(!p(r#"version = "*""#).eval(v, None));
        assert!(p(r#"not(version = "*")"#).eval(v, None));
    }

    #[test]
    fn target_os_macos_matches_darwin() {
        let q = p(r#"target_os = "macos""#);
        assert!(q.eval("1.0.0", Some(&plat(Os::Darwin, Cpu::Arm64, None))));
        assert!(!q.eval("1.0.0", Some(&plat(Os::Linux, Cpu::X64, None))));
        assert!(!q.eval("1.0.0", None));
    }

    #[test]
    fn target_arch_aarch64_matches_arm64() {
        let q = p(r#"target_arch = "aarch64""#);
        assert!(q.eval("1.0.0", Some(&plat(Os::Linux, Cpu::Arm64, None))));
        assert!(!q.eval("1.0.0", Some(&plat(Os::Linux, Cpu::X64, None))));
    }

    #[test]
    fn target_env_musl_matches_libc_musl_and_nothing_without_libc() {
        let q = p(r#"target_env = "musl""#);
        assert!(q.eval("1.0.0", Some(&plat(Os::Linux, Cpu::X64, Some(Libc::Musl)))));
        assert!(!q.eval("1.0.0", Some(&plat(Os::Linux, Cpu::X64, Some(Libc::Glibc)))));
        assert!(!q.eval("1.0.0", Some(&plat(Os::Linux, Cpu::X64, None))));
        let n = p(r#"target_env = "gnu""#);
        assert!(!n.eval("1.0.0", Some(&plat(Os::Darwin, Cpu::X64, None))));
    }

    #[test]
    fn all_any_not_combine() {
        assert!(p("all()").eval("1.0.0", None));
        assert!(!p("any()").eval("1.0.0", None));
        let q = p(r#"all(target_os = "linux", not(target_env = "musl"))"#);
        assert!(q.eval("1.0.0", Some(&plat(Os::Linux, Cpu::X64, Some(Libc::Glibc)))));
        assert!(!q.eval("1.0.0", Some(&plat(Os::Linux, Cpu::X64, Some(Libc::Musl)))));
        assert!(!q.eval("1.0.0", Some(&plat(Os::Darwin, Cpu::X64, None))));
        let a = p(r#"any(target_os = "macos", target_os = "windows",)"#);
        assert!(a.eval("1.0.0", Some(&plat(Os::Win32, Cpu::X64, None))));
        assert!(!a.eval("1.0.0", Some(&plat(Os::Linux, Cpu::X64, None))));
    }

    #[test]
    fn mentions_platform_sees_nested_leaves() {
        assert!(!p(r#"version = "1""#).mentions_platform());
        assert!(p(r#"all(version = "1", not(target_os = "linux"))"#).mentions_platform());
        assert!(!p("all()").mentions_platform());
    }

    #[test]
    fn an_unknown_key_or_value_is_an_error() {
        assert!(Predicate::parse(r#"target_os = "darwin""#).is_err());
        assert!(Predicate::parse(r#"os = "linux""#).is_err());
        assert!(Predicate::parse(r#"target_arch = "x64""#).is_err());
        assert!(Predicate::parse(r#"version = "not a req""#).is_err());
    }

    #[test]
    fn trailing_text_and_unbalanced_parens_are_errors() {
        assert!(Predicate::parse(r#"target_os = "linux" extra"#).is_err());
        assert!(Predicate::parse(r#"all(target_os = "linux""#).is_err());
        assert!(Predicate::parse(r#"all(target_os = "linux"))"#).is_err());
        assert!(Predicate::parse(r#"not()"#).is_err());
        assert!(Predicate::parse("").is_err());
        assert!(Predicate::parse(r#"target_os = "linux"#).is_err());
    }

    #[test]
    fn whitespace_is_free() {
        let a = p(r#"all( target_os="linux" ,  not ( target_env = "musl" ) )"#);
        let b = p(r#"all(target_os = "linux", not(target_env = "musl"))"#);
        assert_eq!(a, b);
    }

    #[test]
    fn nesting_is_capped_at_64() {
        let nest = |n: usize| format!("{}version = \"1\"{}", "not(".repeat(n), ")".repeat(n));
        assert!(Predicate::parse(&nest(64)).is_ok());
        let e = Predicate::parse(&nest(65)).unwrap_err();
        assert!(e.contains("nested too deeply"), "{e}");
        let e = Predicate::parse(&nest(20_000)).unwrap_err();
        assert!(e.contains("nested too deeply"), "{e}");
        let all = format!("{}version = \"1\"{}", "all(".repeat(65), ")".repeat(65));
        assert!(Predicate::parse(&all).is_err());
    }
}
