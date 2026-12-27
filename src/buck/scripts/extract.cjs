// Unpacks one npm tarball into a directory that is the package root.
//
//   node extract.cjs <manifest.json> <outDir>
//   manifest: {"archive": <path to .tgz>, "bins": [<path within package>, ...],
//              "overlay": <directory, or null>}
//
// An overlay is a directory mirroring the package root. After the archive is
// read, each of its files is written over the package at the same relative
// path, so it replaces a packaged file or adds one. It holds regular files and
// directories only; a symlink in it is an error. Modes are normalised the same
// for every file, but an overlay's source mode is not read: it comes from a
// checkout, not from the package, so an overlay file is 0644, or 0755 when it
// is a declared bin.
//
// Modelled on pnpm's own tar reader (store/cafs/src/parseTarball.ts): no tar
// library, no system tar. Regular files only; the first path component is
// dropped whatever it is called (`package`, `estree`, `node v22.20`); modes
// are normalised, never trusted. Pudu spec S5.5, section 3.3.
//
// Node built-ins only, and no package-supplied text on any command line.

"use strict";

const fs = require("fs");
const path = require("path");
const zlib = require("zlib");

const BLOCK = 512;
const NEWLINE = 10;

class ExtractError extends Error {}

function fail(msg) {
  throw new ExtractError(msg);
}

// A NUL-terminated header field, as text.
function text(block, offset, length) {
  const field = block.subarray(offset, offset + length);
  const end = field.indexOf(0);
  return field.subarray(0, end === -1 ? length : end).toString("utf8");
}

// A numeric header field: octal digits, or base-256 when the high bit of the
// first byte is set (GNU's encoding for values that do not fit in octal).
function number(block, offset, length, what) {
  const field = block.subarray(offset, offset + length);
  if (field[0] & 0x80) {
    let n = field[0] & 0x7f;
    for (let i = 1; i < length; i++) n = n * 256 + field[i];
    return n;
  }
  const digits = text(block, offset, length).trim();
  if (digits === "") return 0;
  if (!/^[0-7]+$/.test(digits)) fail(`header ${what} field is not octal: "${digits}"`);
  return parseInt(digits, 8);
}

// POSIX: the sum of the header's bytes with the checksum field read as
// spaces. Historic tars summed signed bytes; either sum is accepted.
function checksumMatches(block) {
  const stored = number(block, 148, 8, "checksum");
  let unsigned = 0;
  let signed = 0;
  for (let i = 0; i < BLOCK; i++) {
    const b = i >= 148 && i < 156 ? 0x20 : block[i];
    unsigned += b;
    signed += b > 127 ? b - 256 : b;
  }
  return stored === unsigned || stored === signed;
}

// pax extended header records: "<len> <key>=<value>" and a newline; <len> counts
// the whole record. Only `path` and `size` matter here.
function paxRecords(data) {
  const out = {};
  let at = 0;
  while (at < data.length) {
    const space = data.indexOf(0x20, at);
    if (space === -1) break;
    const len = parseInt(data.subarray(at, space).toString("utf8"), 10);
    if (!(len > 0) || at + len > data.length) fail("malformed pax extended header");
    const record = data.subarray(space + 1, at + len);
    const body = record[record.length - 1] === NEWLINE ? record.subarray(0, -1) : record;
    const eq = body.indexOf(0x3d);
    if (eq !== -1) out[body.subarray(0, eq).toString("utf8")] = body.subarray(eq + 1).toString("utf8");
    at += len;
  }
  return out;
}

// The path within the package: the first component dropped, then checked.
// Empty and `.` components are dropped too, so `package/./a` is `a`.
function within(entryPath) {
  const slash = entryPath.indexOf("/");
  if (slash === -1) fail(`entry "${entryPath}" has no directory component to drop`);
  const rest = entryPath.slice(slash + 1);
  if (rest.startsWith("/") || path.isAbsolute(rest)) {
    fail(`entry "${entryPath}" is an absolute path once its first component is dropped`);
  }
  const parts = rest.split("/").filter((p) => p !== "" && p !== ".");
  if (parts.includes("..")) fail(`entry "${entryPath}" escapes the package with ".."`);
  if (parts.length === 0) fail(`entry "${entryPath}" names no file within the package`);
  return parts.join("/");
}

// Every regular file under `dir`, added to `files` by path within the package.
// Nothing is followed: a symlink, or anything else that is not a file or a
// directory, is refused by name.
function readOverlay(dir, files, bins) {
  const walk = (at, rel) => {
    for (const name of fs.readdirSync(at).sort()) {
      const full = path.join(at, name);
      const within = rel === "" ? name : `${rel}/${name}`;
      const meta = fs.lstatSync(full);
      if (meta.isSymbolicLink()) fail(`overlay entry "${within}" is a symlink`);
      if (meta.isDirectory()) walk(full, within);
      else if (meta.isFile()) {
        files.set(within, {
          data: fs.readFileSync(full),
          executable: bins.has(within),
          entryPath: `overlay/${within}`,
          overlay: true,
        });
      } else fail(`overlay entry "${within}" is not a regular file or directory`);
    }
  };
  walk(dir, "");
}

// A path cannot be a file and a directory. Checked before anything is written,
// so a conflict between the overlay and the package fails with both paths named
// and leaves the output untouched.
function checkShapes(files) {
  for (const [rel, file] of files) {
    const parts = rel.split("/");
    for (let i = 1; i < parts.length; i++) {
      const parent = parts.slice(0, i).join("/");
      const other = files.get(parent);
      if (other === undefined) continue;
      if (file.overlay || other.overlay) {
        fail(
          `the overlay and the package disagree on whether "${parent}" is a file or a directory ` +
            `(${other.entryPath} is a file, ${file.entryPath} needs it to be a directory)`,
        );
      }
      fail(`"${other.entryPath}" is a file, but "${file.entryPath}" needs "${parent}" to be a directory`);
    }
  }
}

function normalisedBin(bin) {
  return bin.split("/").filter((p) => p !== "" && p !== ".").join("/");
}

const TYPE_NAMES = {
  "3": "character device",
  "4": "block device",
  "6": "FIFO",
  S: "GNU sparse file",
  V: "GNU volume header",
  M: "GNU multi-volume continuation",
};

function main() {
  const [, , manifestPath, outDir] = process.argv;
  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  const archive = Array.isArray(manifest.archive) ? manifest.archive.join("") : manifest.archive;
  const overlay = Array.isArray(manifest.overlay) ? manifest.overlay.join("") : manifest.overlay;
  const bins = new Set((manifest.bins || []).map(normalisedBin));

  let tar;
  try {
    tar = zlib.gunzipSync(fs.readFileSync(archive));
  } catch (e) {
    fail(`${archive}: cannot gunzip: ${e.message}`);
  }

  // Files by path within the package. A later entry with the same path
  // supersedes an earlier one, as it would on disk with any tar.
  const files = new Map();
  let pax = {};
  let longName = null;
  let at = 0;

  while (at + BLOCK <= tar.length) {
    const block = tar.subarray(at, at + BLOCK);
    if (block.every((b) => b === 0)) break; // end of archive
    if (!checksumMatches(block)) {
      fail(`${archive}: tar header at offset ${at} ("${text(block, 0, 100)}") fails its checksum`);
    }

    const type = String.fromCharCode(block[156] || 0x30);
    // A pax `size` belongs to the next real entry, not to the metadata
    // headers (`x`, `g`, `L`, `K`) that may sit between it and that entry.
    const metadata = type === "x" || type === "g" || type === "L" || type === "K";
    const size =
      !metadata && pax.size !== undefined ? Number(pax.size) : number(block, 124, 12, "size");
    if (!Number.isSafeInteger(size) || size < 0) fail(`${archive}: bad size at offset ${at}`);
    const dataStart = at + BLOCK;
    const dataEnd = dataStart + size;
    if (dataEnd > tar.length) fail(`${archive}: truncated entry at offset ${at}`);
    const data = tar.subarray(dataStart, dataEnd);
    at = dataStart + Math.ceil(size / BLOCK) * BLOCK;

    // Metadata entries describe the entry after them.
    if (type === "x") {
      pax = paxRecords(data);
      continue;
    }
    if (type === "g") continue; // global pax header: nothing pudu honours
    if (type === "L") {
      longName = text(data, 0, data.length);
      continue;
    }
    if (type === "K") continue; // GNU long link name: links are skipped

    // ustar's `prefix` field; GNU's magic marks that space as other data.
    const ustar = block.subarray(257, 262).toString("latin1") === "ustar" && block[262] === 0;
    const prefix = ustar ? text(block, 345, 155) : "";
    const header = prefix ? `${prefix}/${text(block, 0, 100)}` : text(block, 0, 100);
    const entryPath = pax.path !== undefined ? pax.path : longName !== null ? longName : header;
    pax = {};
    longName = null;

    if ((type === "0" || type === "7") && entryPath.endsWith("/")) {
      // A directory written before typeflag `5` existed: a regular entry
      // whose name ends in `/`. Directories are made for the files in them.
      // One with a body is not a directory, so it is malformed.
      if (size > 0) fail(`${archive}: entry "${entryPath}" is named like a directory but has a body`);
    } else if (type === "0" || type === "7") {
      const rel = within(entryPath);
      const mode = number(block, 100, 8, "mode");
      files.set(rel, { data, executable: (mode & 0o111) !== 0 || bins.has(rel), entryPath });
    } else if (type === "5" || type === "1" || type === "2") {
      // Directories exist because files are written into them, so a
      // recorded directory mode never reaches disk. Links are dropped, as
      // npm does.
    } else {
      const name = TYPE_NAMES[type] || "unknown";
      fail(`${archive}: entry "${entryPath}" has unsupported type ${name} ("${type}")`);
    }
  }

  if (overlay) readOverlay(overlay, files, bins);
  checkShapes(files);

  // Resolved once, so that `out/` and `out` are the same directory and the
  // walk up from a file's directory ends at it (or at the filesystem root).
  const root = path.resolve(outDir);
  const made = new Set();
  function directory(dir) {
    if (made.has(dir)) return;
    if (dir !== root && path.dirname(dir) !== dir) directory(path.dirname(dir));
    try {
      fs.mkdirSync(dir);
    } catch (e) {
      if (e.code !== "EEXIST") throw e;
    }
    fs.chmodSync(dir, 0o755);
    made.add(dir);
  }

  directory(root);
  for (const [rel, file] of files) {
    const dest = path.join(root, rel);
    const mode = file.executable ? 0o755 : 0o644;
    try {
      directory(path.dirname(dest));
      fs.writeFileSync(dest, file.data, { mode });
      fs.chmodSync(dest, mode);
    } catch (e) {
      fail(`${archive}: cannot write entry "${file.entryPath}": ${e.message}`);
    }
  }
}

try {
  main();
} catch (e) {
  if (!(e instanceof ExtractError)) throw e;
  process.stderr.write(`extract.cjs: ${e.message}` + String.fromCharCode(NEWLINE));
  process.exit(1);
}
