//! The network layer: the only module in S3 that opens a socket.
//!
//! Each worker runs the whole per-package pipeline — fetch, cache, verify,
//! inspect — and drops the bytes before taking the next package, so peak
//! memory is bounded by `--jobs` rather than by the dependency graph.
//!
//! Results land in a `BTreeMap`, so output order is a property of the keys
//! rather than of which thread finished first. Determinism under parallelism
//! is by construction here, not by luck.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::cache::Cache;
use crate::error::{VendorError, VendorWarning};
use crate::tarball::{Verified, verify_and_inspect};

/// A hostile or misconfigured registry must not be able to exhaust memory.
/// The largest package on the public registry is far below this.
const MAX_TARBALL: u64 = 256 * 1024 * 1024;

const BACKOFF_MS: [u64; 3] = [250, 500, 1000];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub key: String,
    /// The package name alone. The string-`bin` rule names the command after
    /// the package, and `key` carries a version too.
    pub name: String,
    pub url: String,
    pub integrity: String,
}

pub type Outcome = Result<(Verified, Vec<VendorWarning>), VendorError>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub downloaded: usize,
    pub cached: usize,
}

/// Whether a status is worth retrying. A 4xx is the registry's final answer
/// and is never retried; 408 and 429 are the two that are not.
fn retryable(status: u16) -> bool {
    status == 408 || status == 429 || (500..600).contains(&status)
}

pub struct Fetcher {
    agent: ureq::Agent,
    jobs: usize,
    no_network: bool,
    verbose: bool,
    cache: Cache,
}

impl Fetcher {
    pub fn new(jobs: usize, no_network: bool, verbose: bool, cache: Cache) -> Self {
        let agent = agent();
        Self {
            agent,
            jobs: jobs.clamp(1, 64),
            no_network,
            verbose,
            cache,
        }
    }

    /// Run every request across `self.jobs` worker threads and collect the
    /// results.
    ///
    /// The per-package pipeline (`one`) is expected to be panic-free: it is
    /// ordinary I/O and hashing, with every fallible step returning a
    /// `Result` rather than panicking. On that assumption, a panic inside a
    /// worker is a bug, not a per-package failure — so it is deliberately
    /// *not* caught and converted into an `Err` for the offending package.
    /// `std::thread::scope` re-raises a worker panic after joining, which
    /// aborts this whole call: every `Outcome` for packages that were still
    /// in flight or unclaimed is lost, not just the one that panicked.
    /// Catching the panic and downgrading it to a single `Err` was
    /// considered and rejected — there is no way to provoke a real panic
    /// from this pipeline to exercise that recovery path, and untested
    /// error handling is its own hazard. The blast radius is bounded
    /// regardless: verified bytes are written to the content-addressed
    /// cache before `one` can return, so a rerun after an abort re-downloads
    /// nothing for packages that had already succeeded — only the aborted
    /// batch's bookkeeping is lost, not the work.
    pub fn run(&self, requests: Vec<Request>) -> (BTreeMap<String, Outcome>, Stats) {
        let queue = Mutex::new(requests);
        let out: Mutex<BTreeMap<String, Outcome>> = Mutex::new(BTreeMap::new());
        let downloaded = AtomicUsize::new(0);
        let cached = AtomicUsize::new(0);

        std::thread::scope(|scope| {
            for _ in 0..self.jobs {
                scope.spawn(|| {
                    loop {
                        let Some(req) = queue.lock().unwrap().pop() else {
                            break;
                        };
                        let result = self.one(&req, &downloaded, &cached);
                        out.lock().unwrap().insert(req.key.clone(), result);
                    }
                });
            }
        });

        (
            out.into_inner().unwrap(),
            Stats {
                downloaded: downloaded.load(Ordering::Relaxed),
                cached: cached.load(Ordering::Relaxed),
            },
        )
    }

    fn one(&self, req: &Request, downloaded: &AtomicUsize, cached: &AtomicUsize) -> Outcome {
        let bytes = match self.cache.get(&req.key, &req.integrity) {
            Some(bytes) => {
                cached.fetch_add(1, Ordering::Relaxed);
                bytes
            }
            None => {
                if self.no_network {
                    return Err(VendorError::NetworkDisabled {
                        key: req.key.clone(),
                        url: req.url.clone(),
                    });
                }
                if self.verbose {
                    eprintln!("  downloading {}", req.key);
                }
                let bytes = self.download(req)?;
                downloaded.fetch_add(1, Ordering::Relaxed);
                // Cached before verification would mean a poisoned entry a
                // later run reads back; `Cache::get` re-hashes, so a bad
                // entry would read as a miss anyway, but not writing it at
                // all is clearer and cheaper.
                let verified =
                    verify_and_inspect(&req.key, &req.name, &req.url, &bytes, &req.integrity)?;
                self.cache.put(&req.key, &req.integrity, &bytes)?;
                return Ok(verified);
            }
        };

        verify_and_inspect(&req.key, &req.name, &req.url, &bytes, &req.integrity)
    }

    fn download(&self, req: &Request) -> Result<Vec<u8>, VendorError> {
        get_with_retry(&self.agent, &req.url, None, MAX_TARBALL).map_err(|failure| match failure {
            HttpFailure::Status(status) => VendorError::HttpStatus {
                key: req.key.clone(),
                url: req.url.clone(),
                status,
            },
            HttpFailure::Transport(source) => VendorError::Transport {
                key: req.key.clone(),
                url: req.url.clone(),
                source,
            },
        })
    }
}

/// How a request that was not worth another attempt, or ran out of them, ended.
#[derive(Debug)]
pub enum HttpFailure {
    Status(u16),
    Transport(ureq::Error),
}

/// The agent every pudu request uses: connect and global timeouts and the
/// `pudu/<version>` user agent.
pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(120)))
        .user_agent(concat!("pudu/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// GET `url`, reading at most `limit` bytes of body, retrying transient
/// statuses and transport failures on the backoff schedule.
pub fn get_with_retry(
    agent: &ureq::Agent,
    url: &str,
    accept: Option<&str>,
    limit: u64,
) -> Result<Vec<u8>, HttpFailure> {
    let mut attempt = 0usize;
    loop {
        let mut request = agent.get(url);
        if let Some(accept) = accept {
            request = request.header("Accept", accept);
        }
        let err = match request.call() {
            Ok(mut resp) => match resp.body_mut().with_config().limit(limit).read_to_vec() {
                Ok(bytes) => return Ok(bytes),
                // The same body would exceed the limit again.
                Err(source @ ureq::Error::BodyExceedsLimit(_)) => {
                    return Err(HttpFailure::Transport(source));
                }
                Err(source) => HttpFailure::Transport(source),
            },
            Err(ureq::Error::StatusCode(status)) => {
                if !retryable(status) {
                    return Err(HttpFailure::Status(status));
                }
                HttpFailure::Status(status)
            }
            Err(source) => HttpFailure::Transport(source),
        };

        if attempt >= BACKOFF_MS.len() {
            return Err(err);
        }
        std::thread::sleep(Duration::from_millis(BACKOFF_MS[attempt]));
        attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    use httpmock::prelude::*;

    fn tarball(files: &[(&str, &str)]) -> Vec<u8> {
        let mut ar = tar::Builder::new(Vec::new());
        for (path, body) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            ar.append_data(&mut h, format!("package/{path}"), body.as_bytes())
                .unwrap();
        }
        let bytes = ar.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&bytes).unwrap();
        gz.finish().unwrap()
    }

    fn integrity_of(bytes: &[u8]) -> String {
        use base64::Engine as _;
        format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode(crate::tarball::sha512_digest(bytes))
        )
    }

    fn request(url: String, integrity: String) -> Request {
        Request {
            key: "p@1.0.0".to_string(),
            name: "p".to_string(),
            url,
            integrity,
        }
    }

    fn body() -> Vec<u8> {
        tarball(&[("package.json", r#"{"name":"p","bin":"cli.js"}"#)])
    }

    #[test]
    fn retryable_covers_transient_statuses_only() {
        for s in [408, 429, 500, 502, 503, 504] {
            assert!(retryable(s), "{s} should be retried");
        }
        for s in [400, 401, 403, 404, 200, 301] {
            assert!(!retryable(s), "{s} must not be retried");
        }
    }

    #[test]
    fn a_successful_fetch_verifies_inspects_and_caches() {
        let server = MockServer::start();
        let bytes = body();
        let m = server.mock(|when, then| {
            when.method(GET).path("/p.tgz");
            then.status(200).body(bytes.clone());
        });

        let dir = tempfile::tempdir().unwrap();
        let f = Fetcher::new(2, false, false, Cache::with_root(dir.path().to_path_buf()));
        let i = integrity_of(&bytes);
        let (out, stats) = f.run(vec![request(server.url("/p.tgz"), i.clone())]);

        let (verified, _) = out["p@1.0.0"].as_ref().unwrap();
        assert_eq!(verified.size, bytes.len() as u64);
        assert_eq!(verified.inspection.bin["p"], "cli.js");
        assert_eq!(stats.downloaded, 1);
        assert_eq!(stats.cached, 0);
        m.assert();

        let warm = Cache::with_root(dir.path().to_path_buf());
        assert_eq!(warm.get("p@1.0.0", &i), Some(bytes));
    }

    #[test]
    fn a_warm_cache_is_used_without_a_request() {
        let bytes = body();
        let i = integrity_of(&bytes);
        let dir = tempfile::tempdir().unwrap();
        Cache::with_root(dir.path().to_path_buf())
            .put("p@1.0.0", &i, &bytes)
            .unwrap();

        let server = MockServer::start();
        let m = server.mock(|when, then| {
            when.method(GET).path("/p.tgz");
            then.status(500);
        });

        let f = Fetcher::new(2, false, false, Cache::with_root(dir.path().to_path_buf()));
        let (out, stats) = f.run(vec![request(server.url("/p.tgz"), i)]);

        assert!(out["p@1.0.0"].is_ok(), "{:?}", out["p@1.0.0"]);
        assert_eq!(stats.cached, 1);
        assert_eq!(stats.downloaded, 0);
        m.assert_calls(0);
    }

    #[test]
    fn no_network_with_a_cold_cache_names_the_package_and_url() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fetcher::new(1, true, false, Cache::with_root(dir.path().to_path_buf()));
        let bytes = body();
        let (out, _) = f.run(vec![request(
            "https://registry.example/p.tgz".to_string(),
            integrity_of(&bytes),
        )]);

        let err = out["p@1.0.0"].as_ref().unwrap_err();
        let VendorError::NetworkDisabled { key, url } = err else {
            panic!("wrong variant: {err:?}");
        };
        assert_eq!(key, "p@1.0.0");
        assert_eq!(url, "https://registry.example/p.tgz");
    }

    #[test]
    fn no_network_with_a_warm_cache_succeeds() {
        let bytes = body();
        let i = integrity_of(&bytes);
        let dir = tempfile::tempdir().unwrap();
        Cache::with_root(dir.path().to_path_buf())
            .put("p@1.0.0", &i, &bytes)
            .unwrap();

        let f = Fetcher::new(1, true, false, Cache::with_root(dir.path().to_path_buf()));
        let (out, _) = f.run(vec![request(
            "https://registry.example/p.tgz".to_string(),
            i,
        )]);
        assert!(out["p@1.0.0"].is_ok());
    }

    #[test]
    fn a_503_is_retried_three_times_before_giving_up() {
        let server = MockServer::start();
        let bytes = body();
        let fail = server.mock(|when, then| {
            when.method(GET).path("/p.tgz");
            then.status(503);
        });
        let dir = tempfile::tempdir().unwrap();
        let f = Fetcher::new(1, false, false, Cache::with_root(dir.path().to_path_buf()));
        let (out, _) = f.run(vec![request(server.url("/p.tgz"), integrity_of(&bytes))]);

        assert!(out["p@1.0.0"].is_err());
        assert_eq!(
            fail.calls(),
            4,
            "one attempt plus three retries, so a flaky registry is survivable"
        );
    }

    #[test]
    fn a_body_over_the_limit_is_not_retried() {
        let server = MockServer::start();
        let m = server.mock(|when, then| {
            when.method(GET).path("/big");
            then.status(200).body("0123456789");
        });
        let err = get_with_retry(&agent(), &server.url("/big"), None, 5).unwrap_err();
        assert!(
            matches!(
                err,
                HttpFailure::Transport(ureq::Error::BodyExceedsLimit(_))
            ),
            "{err:?}"
        );
        assert_eq!(m.calls(), 1, "the same body would be too large again");
    }

    #[test]
    fn a_404_is_not_retried() {
        let server = MockServer::start();
        let m = server.mock(|when, then| {
            when.method(GET).path("/gone.tgz");
            then.status(404);
        });
        let dir = tempfile::tempdir().unwrap();
        let f = Fetcher::new(1, false, false, Cache::with_root(dir.path().to_path_buf()));
        let (out, _) = f.run(vec![request(
            server.url("/gone.tgz"),
            integrity_of(&body()),
        )]);

        let err = out["p@1.0.0"].as_ref().unwrap_err();
        assert!(
            matches!(err, VendorError::HttpStatus { status: 404, .. }),
            "{err:?}"
        );
        assert_eq!(m.calls(), 1, "a 4xx is the registry's final answer");
    }

    #[test]
    fn served_bytes_that_fail_the_integrity_are_rejected_and_not_cached() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/p.tgz");
            then.status(200).body(body());
        });

        let dir = tempfile::tempdir().unwrap();
        let wrong = integrity_of(b"entirely different bytes");
        let f = Fetcher::new(1, false, false, Cache::with_root(dir.path().to_path_buf()));
        let (out, _) = f.run(vec![request(server.url("/p.tgz"), wrong.clone())]);

        let err = out["p@1.0.0"].as_ref().unwrap_err();
        assert!(
            matches!(err, VendorError::IntegrityMismatch { .. }),
            "{err:?}"
        );
        assert_eq!(
            Cache::with_root(dir.path().to_path_buf()).get("p@1.0.0", &wrong),
            None,
            "bytes that failed verification must not be readable as a cache hit"
        );

        // `Cache::get` re-hashes on every read, so the assertion above holds
        // even if verification is skipped entirely — it is not, by itself,
        // proof that `one()` verifies before caching. The invariant that
        // actually matters is that nothing was ever written to disk for
        // this download. `one()` calls `self.cache.put(&req.key,
        // &req.integrity, &bytes)`, and `req.integrity` here is `wrong` (the
        // caller's claimed integrity, not the hash of the bytes actually
        // served), so `wrong` is the integrity `put` would have addressed
        // its write by. Assert directly against the path `Cache::path_for`
        // derives from `wrong`.
        let path = Cache::with_root(dir.path().to_path_buf())
            .path_for("p@1.0.0", &wrong)
            .unwrap();
        assert!(
            !path.exists(),
            "bytes that failed verification must never be written to the cache at all"
        );
    }

    #[test]
    fn results_are_keyed_and_ordered_independently_of_completion() {
        let server = MockServer::start();
        let bytes = body();
        // No path matcher: every GET this test makes should be served the
        // same body, and the assertion is about result ordering, not routing.
        server.mock(|when, then| {
            when.method(GET);
            then.status(200).body(bytes.clone());
        });

        let i = integrity_of(&bytes);
        let requests: Vec<Request> = ["c@1", "a@1", "b@1"]
            .iter()
            .map(|k| Request {
                key: k.to_string(),
                name: "p".to_string(),
                url: server.url(format!("/{k}.tgz")),
                integrity: i.clone(),
            })
            .collect();

        let dir = tempfile::tempdir().unwrap();
        let f = Fetcher::new(3, false, false, Cache::with_root(dir.path().to_path_buf()));
        let (out, _) = f.run(requests);
        assert_eq!(
            out.keys().collect::<Vec<_>>(),
            vec!["a@1", "b@1", "c@1"],
            "a BTreeMap is what makes determinism hold under parallelism"
        );
    }
}
