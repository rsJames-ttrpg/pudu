//! `extract.cjs`, the Node script `npm_package` unpacks every tarball with
//! (spec §3.3), run directly against tarballs built here.
//!
//! The archives are assembled header by header rather than through
//! `tar::Builder`: several cases below (a `..` path, a bare top-level file, a
//! FIFO, a corrupt checksum, an explicit pax `path` record) are entries the
//! builder refuses to write, and they are exactly the ones worth testing.
//!
//! Node is required. A missing `node` binary fails these tests rather than
//! skipping them: a skipped extractor test would let the one piece of pudu
//! that touches every package go untested without anyone noticing.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Output;

use pudu::buck::bzl::EXTRACT_CJS;
use tar::{EntryType, Header};

/// A tar stream under construction.
#[derive(Default)]
struct Tar(Vec<u8>);

impl Tar {
    /// Appends `h` and `data`, padding the data to a whole block.
    fn raw(&mut self, h: &Header, data: &[u8]) -> &mut Self {
        self.0.extend_from_slice(h.as_bytes());
        self.0.extend_from_slice(data);
        let pad = (512 - data.len() % 512) % 512;
        self.0.extend(std::iter::repeat_n(0, pad));
        self
    }

    /// A ustar entry whose name field is written byte for byte, so that the
    /// tar crate's own path validation (which rejects `..`) never runs.
    fn entry(&mut self, path: &str, kind: EntryType, mode: u32, data: &[u8]) -> &mut Self {
        let h = header(Header::new_ustar(), path, kind, mode, data.len() as u64);
        self.raw(&h, data)
    }

    fn file(&mut self, path: &str, mode: u32, body: &str) -> &mut Self {
        self.entry(path, EntryType::Regular, mode, body.as_bytes())
    }

    /// Two zero blocks end the archive; then gzip it.
    fn gz(&self) -> Vec<u8> {
        let mut bytes = self.0.clone();
        bytes.extend(std::iter::repeat_n(0, 1024));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&bytes).unwrap();
        gz.finish().unwrap()
    }
}

fn header(mut h: Header, path: &str, kind: EntryType, mode: u32, size: u64) -> Header {
    let name = &mut h.as_old_mut().name;
    assert!(path.len() <= name.len(), "{path} does not fit a name field");
    name[..path.len()].copy_from_slice(path.as_bytes());
    h.set_mode(mode);
    h.set_size(size);
    h.set_entry_type(kind);
    h.set_mtime(0);
    h.set_cksum();
    h
}

/// One run of the extractor: its process output and the directory it wrote.
struct Run {
    output: Output,
    out: PathBuf,
    _dir: tempfile::TempDir,
}

impl Run {
    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }

    fn assert_ok(&self) -> &Self {
        assert!(
            self.output.status.success(),
            "extract.cjs failed:\n{}",
            self.stderr()
        );
        self
    }

    fn assert_failed_naming(&self, needle: &str) {
        assert!(
            !self.output.status.success(),
            "extract.cjs should have failed; it wrote {:?}",
            listing(&self.out)
        );
        assert!(
            self.stderr().contains(needle),
            "stderr should name `{needle}`:\n{}",
            self.stderr()
        );
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.out.join(rel)).unwrap()
    }
}

/// Writes the archive, the manifest and the script to separate places, then
/// runs `node extract.cjs <manifest> <outDir>` — the script's whole CLI.
fn extract(tgz: &[u8], bins: &[&str]) -> Run {
    extract_to(tgz, bins, "")
}

/// The same, with `suffix` appended to the output directory argument, to
/// spell it `out/` or `out/.` without changing the directory it names.
fn extract_to(tgz: &[u8], bins: &[&str], suffix: &str) -> Run {
    extract_inner(tgz, bins, suffix, None)
}

/// An overlay directory made of `files` (path, body) and `links` (path,
/// target), named in the manifest the way the rule names its source.
fn extract_overlaid(
    tgz: &[u8],
    bins: &[&str],
    files: &[(&str, &str)],
    links: &[(&str, &str)],
) -> Run {
    extract_inner(tgz, bins, "", Some((files, links, false)))
}

/// Files, links, and whether the manifest spells the overlay path as a list of
/// fragments (as another buck2 may render an artifact). A file whose name ends
/// in `.exec` is made executable at its source.
type Overlay<'a> = (&'a [(&'a str, &'a str)], &'a [(&'a str, &'a str)], bool);

fn extract_inner(tgz: &[u8], bins: &[&str], suffix: &str, overlay: Option<Overlay>) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let overlay_dir = dir.path().join("overlay");
    let fragments = overlay.is_some_and(|o| o.2);
    if let Some((files, links, _)) = overlay {
        std::fs::create_dir(&overlay_dir).unwrap();
        for (rel, body) in files {
            let at = overlay_dir.join(rel);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(&at, body).unwrap();
            if rel.ends_with(".exec") {
                std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        for (rel, target) in links {
            let at = overlay_dir.join(rel);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(target, at).unwrap();
        }
    }
    let archive = dir.path().join("pkg.tgz");
    std::fs::write(&archive, tgz).unwrap();
    let manifest = dir.path().join("manifest.json");
    std::fs::write(
        &manifest,
        serde_json::json!({
            "archive": archive,
            "bins": bins,
            "overlay": overlay.map(|_| if fragments {
                let s = overlay_dir.to_string_lossy().into_owned();
                let (a, b) = s.split_at(s.len() / 2);
                serde_json::json!([a, b])
            } else {
                serde_json::json!(overlay_dir)
            }),
        })
        .to_string(),
    )
    .unwrap();
    let scripts = dir.path().join("scripts");
    std::fs::create_dir(&scripts).unwrap();
    let script = scripts.join("extract.cjs");
    std::fs::write(&script, EXTRACT_CJS).unwrap();
    let out = dir.path().join("out");

    let output = match std::process::Command::new("node")
        .arg(&script)
        .arg(&manifest)
        .arg(format!("{}{suffix}", out.display()))
        .output()
    {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => panic!(
            "`node` is not on PATH. The extractor tests need Node 22 \
             (CI installs it with actions/setup-node); they fail rather \
             than skip so that an untested extractor cannot pass CI."
        ),
        Err(e) => panic!("cannot run node: {e}"),
    };
    Run {
        output,
        out,
        _dir: dir,
    }
}

/// Every path under `root`, relative and `/`-separated, with its mode bits.
/// Directories carry a trailing `/`.
fn listing(root: &Path) -> BTreeMap<String, u32> {
    fn walk(root: &Path, dir: &Path, acc: &mut BTreeMap<String, u32>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let mode = meta.permissions().mode() & 0o7777;
            if meta.is_dir() {
                acc.insert(format!("{rel}/"), mode);
                walk(root, &path, acc);
            } else {
                acc.insert(rel, mode);
            }
        }
    }
    let mut acc = BTreeMap::new();
    walk(root, root, &mut acc);
    acc
}

#[test]
fn the_first_component_is_dropped_whatever_it_is_called() {
    // `@types/node` unpacks to `node v22.20/`: a space, and not `package`.
    let run = extract(
        &Tar::default()
            .file("node v22.20/package.json", 0o644, "{}")
            .file("node v22.20/ts5.6/index.d.ts", 0o644, "x")
            .gz(),
        &[],
    );
    run.assert_ok();
    assert_eq!(
        listing(&run.out).keys().collect::<Vec<_>>(),
        ["package.json", "ts5.6/", "ts5.6/index.d.ts"]
    );
}

#[test]
fn a_directory_recorded_without_the_execute_bit_is_still_traversable() {
    let run = extract(
        &Tar::default()
            .entry("package/d/", EntryType::Directory, 0o666, b"")
            .file("package/d/f.js", 0o644, "inside")
            .gz(),
        &[],
    );
    run.assert_ok();
    assert_eq!(run.read("d/f.js"), "inside");
    assert_eq!(listing(&run.out)["d/"], 0o755);
}

#[test]
fn modes_are_normalised() {
    let run = extract(
        &Tar::default()
            .file("package/private.js", 0o600, "")
            .file("package/owner-exec.sh", 0o744, "")
            .file("package/bin/cli.js", 0o644, "")
            .gz(),
        &["bin/cli.js"],
    );
    run.assert_ok();
    let modes = listing(&run.out);
    assert_eq!(modes["private.js"], 0o644);
    assert_eq!(modes["owner-exec.sh"], 0o755);
    assert_eq!(modes["bin/cli.js"], 0o755, "a declared bin is executable");
    assert_eq!(modes["bin/"], 0o755);
}

#[test]
fn symlink_and_hardlink_entries_are_skipped() {
    let mut tar = Tar::default();
    tar.file("package/real.js", 0o644, "real");
    let mut sym = Header::new_ustar();
    sym.set_link_name("real.js").unwrap();
    tar.raw(
        &header(sym, "package/sym.js", EntryType::Symlink, 0o777, 0),
        b"",
    );
    let mut hard = Header::new_ustar();
    hard.set_link_name("package/real.js").unwrap();
    tar.raw(
        &header(hard, "package/hard.js", EntryType::Link, 0o644, 0),
        b"",
    );

    let run = extract(&tar.gz(), &[]);
    run.assert_ok();
    assert_eq!(
        listing(&run.out).keys().collect::<Vec<_>>(),
        ["real.js"],
        "neither link may reach the output"
    );
}

#[test]
fn a_path_escaping_the_package_is_an_error() {
    extract(
        &Tar::default()
            .file("package/ok.js", 0o644, "")
            .file("package/../evil", 0o644, "pwned")
            .gz(),
        &[],
    )
    .assert_failed_naming("evil");
}

#[test]
fn an_entry_with_no_directory_component_is_an_error() {
    // Dropping the first component of `stray.txt` leaves nothing. Silently
    // skipping it would lose a file the package shipped.
    extract(
        &Tar::default()
            .file("package/ok.js", 0o644, "")
            .file("stray.txt", 0o644, "")
            .gz(),
        &[],
    )
    .assert_failed_naming("stray.txt");
}

#[test]
fn an_unknown_entry_type_is_an_error() {
    let run = extract(
        &Tar::default()
            .entry("package/pipe", EntryType::Fifo, 0o644, b"")
            .gz(),
        &[],
    );
    run.assert_failed_naming("FIFO");
    run.assert_failed_naming("package/pipe");
}

#[test]
fn a_gnu_long_name_and_a_pax_path_are_honoured() {
    let deep = "d".repeat(120);
    let gnu_path = format!("package/{deep}/gnu.js");
    let pax_path = format!("package/{deep}/pax.js");
    assert!(gnu_path.len() > 100 && pax_path.len() > 100);

    let mut tar = Tar::default();

    // GNU: a `././@LongLink` entry of type `L` carries the name of the
    // entry that follows; that entry's own name field is truncated.
    let long = format!("{gnu_path}\0");
    tar.raw(
        &header(
            Header::new_gnu(),
            "././@LongLink",
            EntryType::GNULongName,
            0o644,
            long.len() as u64,
        ),
        long.as_bytes(),
    );
    tar.raw(
        &header(
            Header::new_gnu(),
            &gnu_path[..100],
            EntryType::Regular,
            0o644,
            3,
        ),
        b"gnu",
    );

    // pax: an `x` entry of `<len> path=<value>\n` records, where `<len>`
    // counts the whole record including its own digits.
    let body = format!(" path={pax_path}\n");
    let mut len = body.len();
    while (len.to_string().len() + body.len()) != len {
        len = len.to_string().len() + body.len();
    }
    let record = format!("{len}{body}");
    tar.raw(
        &header(
            Header::new_ustar(),
            "PaxHeader/pax.js",
            EntryType::XHeader,
            0o644,
            record.len() as u64,
        ),
        record.as_bytes(),
    );
    tar.file("package/truncated-pax-name.js", 0o644, "pax");

    let run = extract(&tar.gz(), &[]);
    run.assert_ok();
    assert_eq!(run.read(&format!("{deep}/gnu.js")), "gnu");
    assert_eq!(run.read(&format!("{deep}/pax.js")), "pax");
    assert!(
        !run.out.join("truncated-pax-name.js").exists(),
        "the pax path must replace the header's own name"
    );
}

#[test]
fn a_later_entry_supersedes_an_earlier_one_with_the_same_path() {
    let run = extract(
        &Tar::default()
            .file("package/index.js", 0o644, "first, and longer")
            .file("package/index.js", 0o755, "second")
            .gz(),
        &[],
    );
    run.assert_ok();
    assert_eq!(run.read("index.js"), "second");
    assert_eq!(listing(&run.out)["index.js"], 0o755);
}

#[test]
fn a_corrupt_header_checksum_is_an_error() {
    let mut tar = Tar::default();
    tar.file("package/index.js", 0o644, "x");
    // Byte 0 is the first character of the name; changing it after the
    // checksum was computed leaves the stored checksum wrong.
    tar.0[0] = b'Q';
    extract(&tar.gz(), &[]).assert_failed_naming("checksum");
}

/// A pax record, `<len> <key>=<value>\n`, where `<len>` counts the whole
/// record including its own digits.
fn pax_record(key: &str, value: &str) -> String {
    let body = format!(" {key}={value}\n");
    let mut len = body.len();
    while (len.to_string().len() + body.len()) != len {
        len = len.to_string().len() + body.len();
    }
    format!("{len}{body}")
}

#[test]
fn an_output_directory_spelled_with_a_trailing_slash_still_extracts() {
    let run = extract_to(
        &Tar::default().file("package/lib/index.js", 0o644, "x").gz(),
        &[],
        "/",
    );
    run.assert_ok();
    assert_eq!(run.read("lib/index.js"), "x");
}

#[test]
fn a_pax_size_is_not_applied_to_a_following_long_name_header() {
    let deep = "d".repeat(120);
    let path = format!("package/{deep}/f.js");
    let pax = pax_record("size", "3");
    let long = format!("{path}\0");

    let mut tar = Tar::default();
    tar.raw(
        &header(
            Header::new_ustar(),
            "PaxHeader/f.js",
            EntryType::XHeader,
            0o644,
            pax.len() as u64,
        ),
        pax.as_bytes(),
    );
    tar.raw(
        &header(
            Header::new_gnu(),
            "././@LongLink",
            EntryType::GNULongName,
            0o644,
            long.len() as u64,
        ),
        long.as_bytes(),
    );
    tar.raw(
        &header(
            Header::new_gnu(),
            &path[..100],
            EntryType::Regular,
            0o644,
            3,
        ),
        b"abc",
    );

    let run = extract(&tar.gz(), &[]);
    run.assert_ok();
    assert_eq!(run.read(&format!("{deep}/f.js")), "abc");
}

#[test]
fn an_old_style_directory_entry_is_not_written_as_a_file() {
    // Before typeflag `5` existed, a directory was a regular entry whose
    // name ended in `/`.
    let run = extract(
        &Tar::default()
            .entry("package/lib/", EntryType::Regular, 0o755, b"")
            .file("package/lib/x.js", 0o644, "x")
            .gz(),
        &[],
    );
    run.assert_ok();
    assert!(run.out.join("lib").is_dir(), "lib must be a directory");
    assert_eq!(run.read("lib/x.js"), "x");
}

#[test]
fn a_trailing_slash_entry_with_a_body_is_an_error() {
    // A directory has no data. A regular entry named like one but carrying a
    // body is malformed, not a directory to skip.
    let run = extract(
        &Tar::default()
            .entry("package/lib/", EntryType::Regular, 0o644, b"payload")
            .gz(),
        &[],
    );
    run.assert_failed_naming("package/lib/");
}

#[test]
fn a_ustar_prefix_is_joined_to_the_name() {
    let mut h = Header::new_ustar();
    h.as_ustar_mut().unwrap().prefix[.."package/deep".len()].copy_from_slice(b"package/deep");
    let h = header(h, "file.js", EntryType::Regular, 0o644, 2);
    let mut tar = Tar::default();
    tar.raw(&h, b"ok");

    let run = extract(&tar.gz(), &[]);
    run.assert_ok();
    assert_eq!(run.read("deep/file.js"), "ok");
}

fn plain_package() -> Vec<u8> {
    Tar::default()
        .file("package/package.json", 0o644, "{}")
        .file("package/index.js", 0o644, "packaged")
        .gz()
}

#[test]
fn an_overlay_file_replaces_the_packaged_one() {
    let run = extract_overlaid(&plain_package(), &[], &[("index.js", "overlaid")], &[]);
    run.assert_ok();
    assert_eq!(run.read("index.js"), "overlaid");
    assert_eq!(run.read("package.json"), "{}");
}

#[test]
fn an_overlay_adds_a_new_file_in_a_new_directory() {
    let run = extract_overlaid(&plain_package(), &[], &[("lib/deep/new.js", "fresh")], &[]);
    run.assert_ok();
    assert_eq!(run.read("lib/deep/new.js"), "fresh");
    let l = listing(&run.out);
    assert_eq!(l["lib/"], 0o755);
    assert_eq!(l["lib/deep/"], 0o755);
    assert_eq!(l["lib/deep/new.js"], 0o644);
}

#[test]
fn an_overlaid_bin_is_executable() {
    let run = extract_overlaid(
        &plain_package(),
        &["cli.js"],
        &[("cli.js", "#!/usr/bin/env node")],
        &[],
    );
    run.assert_ok();
    assert_eq!(listing(&run.out)["cli.js"], 0o755);
}

#[test]
fn a_symlink_in_the_overlay_is_refused() {
    let run = extract_overlaid(
        &plain_package(),
        &[],
        &[("a.js", "x")],
        &[("evil.js", "/etc/passwd")],
    );
    run.assert_failed_naming("evil.js");
}

#[test]
fn an_overlay_path_given_as_fragments_is_joined() {
    let run = extract_inner(
        &plain_package(),
        &[],
        "",
        Some((&[("index.js", "overlaid")], &[], true)),
    );
    run.assert_ok();
    assert_eq!(run.read("index.js"), "overlaid");
}

#[test]
fn a_symlinked_directory_in_the_overlay_is_refused_by_name() {
    let run = extract_overlaid(&plain_package(), &[], &[], &[("linked", "/")]);
    run.assert_failed_naming("linked");
}

#[test]
fn an_overlay_files_source_mode_is_not_read() {
    let run = extract_overlaid(
        &plain_package(),
        &[],
        &[("tool.exec", "x"), ("plain.js", "y")],
        &[],
    );
    run.assert_ok();
    let l = listing(&run.out);
    assert_eq!(l["tool.exec"], 0o644);
    assert_eq!(l["plain.js"], 0o644);
}

#[test]
fn an_overlay_file_where_the_package_has_a_directory_is_refused_before_writing() {
    let tgz = Tar::default()
        .file("package/lib/x.js", 0o644, "packaged")
        .file("package/other.js", 0o644, "o")
        .gz();
    let run = extract_overlaid(&tgz, &[], &[("lib", "file")], &[]);
    run.assert_failed_naming("\"lib\"");
    assert!(run.stderr().contains("disagree"), "{}", run.stderr());
    assert!(run.stderr().contains("overlay/lib") && run.stderr().contains("lib/x.js"));
    assert!(!run.out.join("other.js").exists(), "nothing is written");
}

#[test]
fn an_overlay_directory_where_the_package_has_a_file_is_refused_before_writing() {
    let tgz = Tar::default()
        .file("package/lib", 0o600, "packaged")
        .file("package/other.js", 0o644, "o")
        .gz();
    let run = extract_overlaid(&tgz, &[], &[("lib/x.js", "x")], &[]);
    run.assert_failed_naming("\"lib\"");
    assert!(run.stderr().contains("disagree"), "{}", run.stderr());
    assert!(
        run.stderr().contains("overlay/lib/x.js"),
        "{}",
        run.stderr()
    );
    assert!(
        !run.out.join("lib").exists(),
        "nothing is written, so no chmod either"
    );
}
