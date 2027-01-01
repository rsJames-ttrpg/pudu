//! A community fixup registry fetched from GitHub as a tarball (S8b).
//!
//! Only `fixups/` is unpacked, only plain files and directories are written,
//! and the result is renamed into `<cache>/fixups/<commit>/` in one step, so
//! a half-unpacked or hostile archive never leaves a cache entry behind.

use std::cell::Cell;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::cache::Cache;
use crate::config::is_commit_hash;
use crate::error::{ArchiveProblem, RegistryError};
use crate::fetch::{HttpFailure, get_with_retry};

pub const MAX_ARCHIVE: u64 = 64 * 1024 * 1024;
/// Bytes the archive may decompress to: tar headers and entries outside
/// `fixups/` count too.
pub const MAX_UNPACKED: u64 = 256 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 20_000;

pub struct GithubRegistry {
    pub owner: String,
    pub repo: String,
}

impl GithubRegistry {
    /// The registry as written in `pudu.toml`.
    pub fn value(&self) -> String {
        format!("github.com/{}/{}", self.owner, self.repo)
    }

    /// The registry as shown in diagnostics: `github.com/o/r@<sha7>`.
    pub fn shown(&self, sha: &str) -> PathBuf {
        let short = sha.get(..7).unwrap_or(sha);
        PathBuf::from(format!("{}@{short}", self.value()))
    }
}

pub struct Endpoints {
    pub api: String,
    pub codeload: String,
}

impl Endpoints {
    /// `PUDU_GITHUB_API_URL` and `PUDU_GITHUB_CODELOAD_URL`, which exist so
    /// the tests never reach a real host; deliberately not advertised.
    pub fn from_env() -> Self {
        Self::from_values(
            std::env::var("PUDU_GITHUB_API_URL").ok(),
            std::env::var("PUDU_GITHUB_CODELOAD_URL").ok(),
        )
    }

    /// Set-but-empty counts as unset; a trailing `/` is trimmed.
    fn from_values(api: Option<String>, codeload: Option<String>) -> Self {
        let pick = |v: Option<String>, default: &str| {
            v.filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.to_string())
                .trim_end_matches('/')
                .to_string()
        };
        Self {
            api: pick(api, "https://api.github.com"),
            codeload: pick(codeload, "https://codeload.github.com"),
        }
    }
}

fn http_error(registry: &str, rev: &str, failure: HttpFailure) -> RegistryError {
    let registry = registry.to_string();
    match failure {
        HttpFailure::Status(404) => RegistryError::NotFound {
            registry,
            rev: rev.to_string(),
        },
        HttpFailure::Status(403 | 429) => RegistryError::RateLimited { registry },
        HttpFailure::Status(status) => RegistryError::HttpStatus { registry, status },
        HttpFailure::Transport(source) => RegistryError::Transport { registry, source },
    }
}

/// Percent-encode a revision for a URL path, keeping `/` so `feature/x` works.
fn encode_rev(rev: &str) -> String {
    let mut out = String::new();
    for b in rev.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The commit a revision names. A revision that is already a commit hash is
/// used as is, with no request.
pub fn resolve(
    agent: &ureq::Agent,
    ep: &Endpoints,
    reg: &GithubRegistry,
    rev: &str,
    no_network: bool,
) -> Result<String, RegistryError> {
    if is_commit_hash(rev) {
        return Ok(rev.to_string());
    }
    if rev.split('/').any(|seg| matches!(seg, "" | "." | "..")) {
        return Err(RegistryError::BadRev {
            registry: reg.value(),
            rev: rev.to_string(),
        });
    }
    if no_network {
        return Err(RegistryError::NetworkDisabled {
            registry: reg.value(),
            sha: None,
            cache_path: None,
        });
    }
    let url = format!(
        "{}/repos/{}/{}/commits/{}",
        ep.api,
        reg.owner,
        reg.repo,
        encode_rev(rev)
    );
    let body = get_with_retry(agent, &url, Some("application/vnd.github.sha"), 4096).map_err(
        |f| match f {
            // GitHub answers an unknown revision with 422, not 404.
            HttpFailure::Status(422) => http_error(&reg.value(), rev, HttpFailure::Status(404)),
            f => http_error(&reg.value(), rev, f),
        },
    )?;
    let sha = String::from_utf8_lossy(&body).trim().to_string();
    if !is_commit_hash(&sha) {
        return Err(RegistryError::BadResolveBody {
            registry: reg.value(),
            rev: rev.to_string(),
        });
    }
    Ok(sha)
}

/// The cache entry for a commit, `<cache>/fixups/<sha>`, downloading and
/// unpacking it if absent. `sha` must be a commit hash.
pub fn fetch(
    agent: &ureq::Agent,
    ep: &Endpoints,
    cache: &Cache,
    reg: &GithubRegistry,
    sha: &str,
    no_network: bool,
) -> Result<PathBuf, RegistryError> {
    fetch_with_limit(agent, ep, cache, reg, sha, no_network, MAX_ARCHIVE)
}

/// `fetch` with the compressed-size limit as a parameter, so a test can use
/// a small one.
fn fetch_with_limit(
    agent: &ureq::Agent,
    ep: &Endpoints,
    cache: &Cache,
    reg: &GithubRegistry,
    sha: &str,
    no_network: bool,
    max_archive: u64,
) -> Result<PathBuf, RegistryError> {
    let registry = reg.value();
    if !is_commit_hash(sha) {
        // The commit becomes a path component; never let anything else in.
        return Err(RegistryError::NotFound {
            registry,
            rev: sha.to_string(),
        });
    }
    let dir = cache.fixups_dir();
    let final_dir = dir.join(sha);
    if final_dir.is_dir() {
        return Ok(final_dir);
    }
    if no_network {
        return Err(RegistryError::NetworkDisabled {
            registry,
            sha: Some(sha.to_string()),
            cache_path: Some(final_dir),
        });
    }

    let url = format!("{}/{}/{}/tar.gz/{sha}", ep.codeload, reg.owner, reg.repo);
    let gz = match get_with_retry(agent, &url, None, max_archive) {
        Ok(gz) => gz,
        Err(HttpFailure::Transport(ureq::Error::BodyExceedsLimit(_))) => {
            return Err(RegistryError::BadArchive {
                registry,
                sha: sha.to_string(),
                problem: ArchiveProblem::TooLargeCompressed { limit: max_archive },
            });
        }
        Err(f) => return Err(http_error(&registry, sha, f)),
    };

    let cache_err = |path: &Path| {
        let path = path.to_path_buf();
        move |source| RegistryError::Cache { path, source }
    };
    std::fs::create_dir_all(&dir).map_err(cache_err(&dir))?;
    // Inside the cache, so the final rename stays on one filesystem. Dropped
    // (and removed) on every error path below.
    let tmp = tempfile::Builder::new()
        .prefix(".tmp-")
        .tempdir_in(&dir)
        .map_err(cache_err(&dir))?;
    unpack_fixups(&gz, tmp.path()).map_err(|problem| RegistryError::BadArchive {
        registry,
        sha: sha.to_string(),
        problem,
    })?;
    install(tmp, &final_dir).map_err(cache_err(&final_dir))?;
    Ok(final_dir)
}

pub fn unpack_fixups(gz: &[u8], dest: &Path) -> Result<(), ArchiveProblem> {
    unpack_with_limits(gz, dest, MAX_ENTRIES, MAX_UNPACKED)
}

fn unreadable(e: impl std::fmt::Display) -> ArchiveProblem {
    ArchiveProblem::Unreadable(e.to_string())
}

/// A reader that fails, and records that it did, once `inner` yields more
/// than `left` bytes. `Read::take` will not do: tar reads an end of input on
/// a header boundary as the end of the archive.
struct Capped<'a, R> {
    inner: R,
    left: u64,
    exceeded: &'a Cell<bool>,
}

impl<R: Read> Read for Capped<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            // An input that ends exactly at the limit is within it.
            if self.inner.read(&mut [0])? == 0 {
                return Ok(0);
            }
            self.exceeded.set(true);
            return Err(std::io::Error::other("size limit exceeded"));
        }
        let len = usize::try_from(self.left).map_or(buf.len(), |left| left.min(buf.len()));
        let n = self.inner.read(&mut buf[..len])?;
        self.left -= n as u64;
        Ok(n)
    }
}

/// Unpack the `fixups/` tree of a GitHub tarball into `dest`, which exists
/// and is empty. Entries are never handed to the `tar` crate to extract; each
/// path is checked here and each file is created with `create_new`, so
/// nothing is written through a link or outside `dest`.
fn unpack_with_limits(
    gz: &[u8],
    dest: &Path,
    max_entries: usize,
    max_unpacked: u64,
) -> Result<(), ArchiveProblem> {
    let exceeded = Cell::new(false);
    let result = unpack_entries(
        Capped {
            inner: flate2::read::GzDecoder::new(gz),
            left: max_unpacked,
            exceeded: &exceeded,
        },
        dest,
        max_entries,
    );
    // Whatever tar made of the failed read, the limit is the reason.
    if exceeded.get() {
        return Err(ArchiveProblem::TooLarge {
            limit: max_unpacked,
        });
    }
    result
}

fn unpack_entries(tar: impl Read, dest: &Path, max_entries: usize) -> Result<(), ArchiveProblem> {
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

    let mut archive = tar::Archive::new(tar);
    let mut entries_seen = 0usize;

    for entry in archive.entries().map_err(unreadable)? {
        let mut entry = entry.map_err(unreadable)?;
        let raw = entry.path_bytes().into_owned();
        let shown = String::from_utf8_lossy(&raw).into_owned();
        let unsafe_path = || ArchiveProblem::UnsafePath {
            path: shown.clone(),
        };

        // An absolute path is hostile wherever it points.
        if raw.first() == Some(&b'/') {
            return Err(unsafe_path());
        }
        let trimmed = raw.strip_suffix(b"/").unwrap_or(&raw);
        let mut parts = trimmed.split(|b| *b == b'/');
        // The top-level directory, whatever its name.
        let Some(_top) = parts.next() else { continue };
        let rest: Vec<&[u8]> = parts.collect();
        if rest.first().copied() != Some(&b"fixups"[..]) {
            // No remainder, `pax_global_header`, or outside `fixups/`.
            continue;
        }
        if rest
            .iter()
            .any(|c| c.is_empty() || *c == b"." || *c == b".." || c.contains(&0))
        {
            return Err(unsafe_path());
        }

        entries_seen += 1;
        if entries_seen > max_entries {
            return Err(ArchiveProblem::TooManyEntries { limit: max_entries });
        }

        let target = rest.iter().fold(dest.to_path_buf(), |p, c| {
            p.join(std::ffi::OsStr::from_bytes(c))
        });
        let collision = || ArchiveProblem::Collision {
            path: shown.clone(),
        };
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            // Parents may already exist from an earlier file; a file in the
            // way is not a directory and `create_dir_all` says so.
            std::fs::create_dir_all(&target).map_err(unreadable)?;
        } else if kind.is_file() {
            if rest.len() == 1 {
                // `fixups` itself must be a directory.
                return Err(ArchiveProblem::NotRegularOrDirectory { path: shown });
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(unreadable)?;
            }
            let mode = if entry.header().mode().map_err(unreadable)? & 0o111 != 0 {
                0o755
            } else {
                0o644
            };
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(&target)
                .map_err(|e| {
                    if e.kind() == std::io::ErrorKind::AlreadyExists {
                        collision()
                    } else {
                        unreadable(e)
                    }
                })?;
            std::io::copy(&mut entry, &mut file).map_err(unreadable)?;
            // The creation mode is subject to the umask.
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode))
                .map_err(unreadable)?;
        } else {
            return Err(ArchiveProblem::NotRegularOrDirectory { path: shown });
        }
    }
    Ok(())
}

/// Move the unpacked tree to its final name. If another pudu got there
/// first, its entry is the result and ours is discarded.
fn install(tmp: tempfile::TempDir, final_dir: &Path) -> std::io::Result<()> {
    let path = tmp.keep();
    // The temp directory is created 0700; the entry is shared, so make it
    // look like any other directory.
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    match std::fs::rename(&path, final_dir) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&path);
            if final_dir.is_dir() { Ok(()) } else { Err(e) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;

    use httpmock::prelude::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    enum E<'a> {
        File(&'a str, &'a str, u32),
        Dir(&'a str),
        Symlink(&'a str, &'a str),
        Hardlink(&'a str, &'a str),
        /// A path written into the header verbatim, as a regular file.
        Raw(&'a [u8], &'a str),
    }

    fn append(
        ar: &mut tar::Builder<Vec<u8>>,
        path: &[u8],
        ty: tar::EntryType,
        mode: u32,
        link: Option<&str>,
        body: &[u8],
    ) {
        let mut h = tar::Header::new_gnu();
        h.as_old_mut().name[..path.len()].copy_from_slice(path);
        h.set_entry_type(ty);
        h.set_mode(mode);
        h.set_size(body.len() as u64);
        if let Some(link) = link {
            h.set_link_name(link).unwrap();
        }
        h.set_cksum();
        ar.append(&h, body).unwrap();
    }

    fn archive(entries: &[E]) -> Vec<u8> {
        let mut ar = tar::Builder::new(Vec::new());
        // A leading global header, as GitHub writes one.
        let mut g = tar::Header::new_ustar();
        g.set_entry_type(tar::EntryType::XGlobalHeader);
        g.set_path("pax_global_header").unwrap();
        g.set_size(0);
        g.set_cksum();
        ar.append(&g, &b""[..]).unwrap();
        for e in entries {
            match e {
                E::File(p, body, mode) => append(
                    &mut ar,
                    p.as_bytes(),
                    tar::EntryType::Regular,
                    *mode,
                    None,
                    body.as_bytes(),
                ),
                E::Dir(p) => append(
                    &mut ar,
                    p.as_bytes(),
                    tar::EntryType::Directory,
                    0o755,
                    None,
                    b"",
                ),
                E::Symlink(p, t) => append(
                    &mut ar,
                    p.as_bytes(),
                    tar::EntryType::Symlink,
                    0o777,
                    Some(t),
                    b"",
                ),
                E::Hardlink(p, t) => append(
                    &mut ar,
                    p.as_bytes(),
                    tar::EntryType::Link,
                    0o644,
                    Some(t),
                    b"",
                ),
                E::Raw(p, body) => append(
                    &mut ar,
                    p,
                    tar::EntryType::Regular,
                    0o644,
                    None,
                    body.as_bytes(),
                ),
            }
        }
        let bytes = ar.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&bytes).unwrap();
        gz.finish().unwrap()
    }

    fn good() -> Vec<u8> {
        archive(&[
            E::Dir("repo-abc/"),
            E::File("repo-abc/README.md", "readme", 0o644),
            E::Dir("repo-abc/fixups/"),
            E::Dir("repo-abc/fixups/left-pad/"),
            E::File("repo-abc/fixups/left-pad/fixups.toml", "x = 1\n", 0o644),
            E::File("repo-abc/fixups/left-pad/run.sh", "#!/bin/sh\n", 0o755),
            E::File("repo-abc/other/file", "no", 0o644),
        ])
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn unpack_writes_only_fixups_and_keeps_the_exec_bit() {
        let dest = tempfile::tempdir().unwrap();
        unpack_fixups(&good(), dest.path()).unwrap();
        assert_eq!(names(dest.path()), ["fixups"]);
        let base = dest.path().join("fixups/left-pad");
        assert_eq!(
            std::fs::read_to_string(base.join("fixups.toml")).unwrap(),
            "x = 1\n"
        );
        let mode = |n: &str| {
            std::fs::metadata(base.join(n))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("run.sh"), 0o755);
        assert_eq!(mode("fixups.toml"), 0o644);
    }

    #[test]
    fn an_archive_with_no_fixups_unpacks_to_nothing() {
        let dest = tempfile::tempdir().unwrap();
        let a = archive(&[E::File("repo/README.md", "r", 0o644)]);
        unpack_fixups(&a, dest.path()).unwrap();
        assert!(names(dest.path()).is_empty());
    }

    /// Unpack into a child of a scratch dir so escapes are visible.
    fn refused(entries: &[E]) {
        let scratch = tempfile::tempdir().unwrap();
        let dest = scratch.path().join("dest");
        std::fs::create_dir(&dest).unwrap();
        let a = archive(entries);
        assert!(unpack_fixups(&a, &dest).is_err());
        assert_eq!(names(scratch.path()), ["dest"], "nothing outside dest");
    }

    #[test]
    fn a_symlink_under_fixups_is_refused() {
        refused(&[E::Symlink("repo/fixups/link", "/etc")]);
    }

    #[test]
    fn a_symlink_then_a_file_through_it_writes_nothing_outside() {
        refused(&[
            E::Symlink("repo/fixups/link", ".."),
            E::File("repo/fixups/link/evil", "x", 0o644),
        ]);
    }

    #[test]
    fn a_hardlink_under_fixups_is_refused() {
        refused(&[E::Hardlink("repo/fixups/h", "repo/README.md")]);
    }

    #[test]
    fn dot_dot_under_fixups_is_refused() {
        refused(&[E::Raw(b"repo/fixups/../x", "x")]);
        refused(&[E::Raw(b"repo/fixups/a/../../x", "x")]);
    }

    #[test]
    fn an_absolute_path_is_refused() {
        refused(&[E::Raw(b"/etc/evil", "x")]);
        refused(&[E::Raw(b"/fixups/evil", "x")]);
    }

    #[test]
    fn the_entry_limit_is_enforced() {
        let dest = tempfile::tempdir().unwrap();
        let a = archive(&[
            E::File("r/fixups/a", "1", 0o644),
            E::File("r/fixups/b", "1", 0o644),
            E::File("r/fixups/c", "1", 0o644),
        ]);
        let err = unpack_with_limits(&a, dest.path(), 2, 1 << 20).unwrap_err();
        assert!(
            matches!(err, ArchiveProblem::TooManyEntries { limit: 2 }),
            "{err}"
        );
        let dest = tempfile::tempdir().unwrap();
        assert!(unpack_with_limits(&a, dest.path(), 3, 1 << 20).is_ok());
    }

    #[test]
    fn the_unpacked_byte_limit_is_enforced() {
        let a = archive(&[E::File("r/fixups/a", "0123456789", 0o644)]);
        let mut plain = Vec::new();
        flate2::read::GzDecoder::new(&a[..])
            .read_to_end(&mut plain)
            .unwrap();
        let len = plain.len() as u64;
        let unpack = |limit| {
            let dest = tempfile::tempdir().unwrap();
            unpack_with_limits(&a, dest.path(), 10, limit)
        };
        assert!(unpack(len).is_ok());
        // Every cut before the end-of-archive blocks, header boundaries
        // included, is refused rather than read as a shorter archive.
        for limit in 0..len - 1024 {
            let err = unpack(limit).unwrap_err();
            assert!(
                matches!(err, ArchiveProblem::TooLarge { .. }),
                "{limit}: {err}"
            );
        }
    }

    #[test]
    fn bytes_outside_fixups_count_against_the_limit() {
        let dest = tempfile::tempdir().unwrap();
        let big = "x".repeat(4096);
        let a = archive(&[E::File("r/big", &big, 0o644)]);
        let err = unpack_with_limits(&a, dest.path(), 10, 1024).unwrap_err();
        assert!(
            matches!(err, ArchiveProblem::TooLarge { limit: 1024 }),
            "{err}"
        );
        assert_eq!(err.to_string(), "it unpacks to more than 1024 bytes");
    }

    #[test]
    fn an_archive_under_the_limit_with_other_files_unpacks() {
        let dest = tempfile::tempdir().unwrap();
        let a = archive(&[
            E::File("r/big", &"x".repeat(4096), 0o644),
            E::File("r/fixups/a", "1", 0o644),
        ]);
        unpack_with_limits(&a, dest.path(), 10, 16 * 1024).unwrap();
        assert_eq!(names(dest.path()), ["fixups"]);
        assert_eq!(names(&dest.path().join("fixups")), ["a"]);
    }

    #[test]
    fn garbage_is_refused() {
        let dest = tempfile::tempdir().unwrap();
        assert!(unpack_fixups(b"not a gzip", dest.path()).is_err());
    }

    fn reg() -> GithubRegistry {
        GithubRegistry {
            owner: "o".into(),
            repo: "r".into(),
        }
    }

    fn ep(server: &MockServer) -> Endpoints {
        Endpoints {
            api: server.base_url(),
            codeload: server.base_url(),
        }
    }

    #[test]
    fn the_registry_names_itself() {
        assert_eq!(reg().value(), "github.com/o/r");
        assert_eq!(reg().shown(SHA), PathBuf::from("github.com/o/r@0123456"));
    }

    #[test]
    fn endpoints_from_values() {
        let d = Endpoints::from_values(None, Some(String::new()));
        assert_eq!(d.api, "https://api.github.com");
        assert_eq!(d.codeload, "https://codeload.github.com");
        let e = Endpoints::from_values(Some("http://x:1/".into()), Some("http://y:2//".into()));
        assert_eq!(e.api, "http://x:1");
        assert_eq!(e.codeload, "http://y:2");
    }

    #[test]
    fn resolve_asks_for_the_sha_media_type_and_trims() {
        let server = MockServer::start();
        let m = server.mock(|when, then| {
            when.method(GET)
                .path("/repos/o/r/commits/main")
                .header("Accept", "application/vnd.github.sha");
            then.status(200).body(format!("{SHA}\n"));
        });
        let sha = resolve(&crate::fetch::agent(), &ep(&server), &reg(), "main", false).unwrap();
        assert_eq!(sha, SHA);
        m.assert();
    }

    #[test]
    fn resolve_rejects_a_body_that_is_not_a_hash() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/repos/o/r/commits/main");
            then.status(200).body("<html>");
        });
        let err = resolve(&crate::fetch::agent(), &ep(&server), &reg(), "main", false).unwrap_err();
        assert!(
            matches!(err, RegistryError::BadResolveBody { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn resolve_uses_a_hash_as_is_without_a_request() {
        let server = MockServer::start();
        let m = server.mock(|when, then| {
            when.any_request();
            then.status(500);
        });
        for no_network in [false, true] {
            let sha = resolve(
                &crate::fetch::agent(),
                &ep(&server),
                &reg(),
                SHA,
                no_network,
            )
            .unwrap();
            assert_eq!(sha, SHA);
        }
        m.assert_calls(0);
    }

    #[test]
    fn resolve_of_a_name_under_no_network_is_refused() {
        let server = MockServer::start();
        let err = resolve(&crate::fetch::agent(), &ep(&server), &reg(), "main", true).unwrap_err();
        assert!(
            matches!(err, RegistryError::NetworkDisabled { sha: None, .. }),
            "{err:?}"
        );
    }

    #[test]
    fn resolve_maps_404_and_403() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/repos/o/r/commits/gone");
            then.status(404);
        });
        server.mock(|when, then| {
            when.method(GET).path("/repos/o/r/commits/limited");
            then.status(403);
        });
        let a = crate::fetch::agent();
        let e = resolve(&a, &ep(&server), &reg(), "gone", false).unwrap_err();
        assert!(matches!(e, RegistryError::NotFound { .. }), "{e:?}");
        assert!(
            e.to_string()
                .contains("private repositories are not supported")
        );
        let e = resolve(&a, &ep(&server), &reg(), "limited", false).unwrap_err();
        assert!(matches!(e, RegistryError::RateLimited { .. }), "{e:?}");
    }

    #[test]
    fn resolve_maps_422_to_not_found() {
        let server = MockServer::start();
        let m = server.mock(|when, then| {
            when.method(GET).path("/repos/o/r/commits/nope");
            then.status(422);
        });
        let e = resolve(&crate::fetch::agent(), &ep(&server), &reg(), "nope", false).unwrap_err();
        assert!(matches!(e, RegistryError::NotFound { .. }), "{e:?}");
        assert!(e.to_string().contains("was not found"), "{e}");
        m.assert_calls(1);
    }

    #[test]
    fn resolve_refuses_odd_revisions_before_any_request() {
        let server = MockServer::start();
        let m = server.mock(|when, then| {
            when.any_request();
            then.status(200).body(SHA);
        });
        for rev in ["", ".", "..", "a/../b", "a//b", "/a", "a/", "a/./b"] {
            for no_network in [false, true] {
                let e = resolve(
                    &crate::fetch::agent(),
                    &ep(&server),
                    &reg(),
                    rev,
                    no_network,
                )
                .unwrap_err();
                assert!(matches!(e, RegistryError::BadRev { .. }), "{rev:?}: {e:?}");
                assert!(matches!(
                    e.exit_code(),
                    crate::error::ExitCode::InputInvalid
                ));
            }
        }
        m.assert_calls(0);
        // Ordinary names, including a slash, still go through.
        for rev in ["main", "feature/x", "v1.2.3"] {
            let server = MockServer::start();
            server.mock(|when, then| {
                when.method(GET);
                then.status(200).body(SHA);
            });
            let sha = resolve(&crate::fetch::agent(), &ep(&server), &reg(), rev, false).unwrap();
            assert_eq!(sha, SHA);
        }
    }

    #[test]
    fn an_archive_over_the_compressed_limit_is_refused_after_one_request() {
        let server = MockServer::start();
        let m = server.mock(|when, then| {
            when.method(GET).path(format!("/o/r/tar.gz/{SHA}"));
            then.status(200).body(good());
        });
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = Cache::with_root(cache_dir.path().to_path_buf());
        let err = fetch_with_limit(
            &crate::fetch::agent(),
            &ep(&server),
            &cache,
            &reg(),
            SHA,
            false,
            16,
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                RegistryError::BadArchive {
                    problem: ArchiveProblem::TooLargeCompressed { limit: 16 },
                    ..
                }
            ),
            "{err:?}"
        );
        m.assert_calls(1);
        assert!(!cache.fixups_dir().exists() || names(&cache.fixups_dir()).is_empty());
    }

    #[test]
    fn a_cache_entry_is_world_readable_not_0700() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path(format!("/o/r/tar.gz/{SHA}"));
            then.status(200).body(good());
        });
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = Cache::with_root(cache_dir.path().to_path_buf());
        let p = fetch(
            &crate::fetch::agent(),
            &ep(&server),
            &cache,
            &reg(),
            SHA,
            false,
        )
        .unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    #[test]
    fn fetch_downloads_once_then_hits_the_cache() {
        let server = MockServer::start();
        let m = server.mock(|when, then| {
            when.method(GET).path(format!("/o/r/tar.gz/{SHA}"));
            then.status(200).body(good());
        });
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = Cache::with_root(cache_dir.path().to_path_buf());
        let a = crate::fetch::agent();
        let p = fetch(&a, &ep(&server), &cache, &reg(), SHA, false).unwrap();
        assert_eq!(p, cache_dir.path().join("fixups").join(SHA));
        assert!(p.join("fixups/left-pad/fixups.toml").is_file());
        let again = fetch(&a, &ep(&server), &cache, &reg(), SHA, false).unwrap();
        assert_eq!(again, p);
        m.assert_calls(1);
        assert_eq!(names(&cache.fixups_dir()), [SHA]);
    }

    #[test]
    fn fetch_cold_under_no_network_names_the_commit_and_the_cache_path() {
        let server = MockServer::start();
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = Cache::with_root(cache_dir.path().to_path_buf());
        let err = fetch(
            &crate::fetch::agent(),
            &ep(&server),
            &cache,
            &reg(),
            SHA,
            true,
        )
        .unwrap_err();
        let text = err.to_string();
        assert!(
            matches!(err, RegistryError::NetworkDisabled { .. }),
            "{text}"
        );
        assert!(text.contains(SHA), "{text}");
        let path = cache_dir.path().join("fixups").join(SHA);
        assert!(text.contains(&path.display().to_string()), "{text}");
    }

    #[test]
    fn a_hostile_archive_leaves_nothing_in_the_cache() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path(format!("/o/r/tar.gz/{SHA}"));
            then.status(200)
                .body(archive(&[E::Symlink("repo/fixups/l", "/etc")]));
        });
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = Cache::with_root(cache_dir.path().to_path_buf());
        let err = fetch(
            &crate::fetch::agent(),
            &ep(&server),
            &cache,
            &reg(),
            SHA,
            false,
        )
        .unwrap_err();
        assert!(matches!(err, RegistryError::BadArchive { .. }), "{err:?}");
        assert!(names(&cache.fixups_dir()).is_empty());
    }

    #[test]
    fn install_uses_the_winners_entry_and_drops_its_own() {
        let root = tempfile::tempdir().unwrap();
        let final_dir = root.path().join(SHA);
        std::fs::create_dir_all(final_dir.join("fixups")).unwrap();
        std::fs::write(final_dir.join("fixups/winner"), "w").unwrap();
        let tmp = tempfile::Builder::new()
            .prefix(".tmp-")
            .tempdir_in(root.path())
            .unwrap();
        std::fs::create_dir(tmp.path().join("fixups")).unwrap();
        std::fs::write(tmp.path().join("fixups/loser"), "l").unwrap();
        install(tmp, &final_dir).unwrap();
        assert_eq!(names(root.path()), [SHA]);
        assert!(final_dir.join("fixups/winner").is_file());
        assert!(!final_dir.join("fixups/loser").exists());
    }
}
