const fs = require("fs");
const path = require("path");

const [, , manifestPath, outDir] = process.argv;
const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));

// A tree with no copies and no links (an importer with no production
// dependencies) has no entry to create the directory as a parent, and Buck
// fails an action whose declared output is missing.
fs.mkdirSync(outDir, { recursive: true });

// Hardlink rather than copy: this is pnpm's own strategy, and it makes a
// tree cost O(entries) instead of O(bytes). The inode is shared with
// buck2's extraction output, so nothing may ever write into the tree.
// linkSync fails across a filesystem boundary; copying is the fallback.
function place(from, to) {
  const st = fs.lstatSync(from);
  if (st.isDirectory()) {
    fs.mkdirSync(to, { recursive: true });
    for (const entry of fs.readdirSync(from)) {
      place(path.join(from, entry), path.join(to, entry));
    }
  } else if (st.isSymbolicLink()) {
    place(fs.realpathSync(from), to);
  } else {
    try {
      fs.linkSync(from, to);
    } catch (e) {
      fs.copyFileSync(from, to);
    }
  }
}

for (const [dest, src] of Object.entries(manifest.copies)) {
  const d = path.join(outDir, dest);
  fs.mkdirSync(path.dirname(d), { recursive: true });
  place(Array.isArray(src) ? src.join("") : src, d);
}

for (const [dest, target] of Object.entries(manifest.links)) {
  const d = path.join(outDir, dest);
  fs.mkdirSync(path.dirname(d), { recursive: true });
  // A package may ship a file where a link goes, in its own
  // `node_modules/.bin`; the link replaces it, as in pnpm. Removing the name
  // here leaves the inode it shares with the extraction output untouched. Only
  // a regular file gives way: two links at one path are an error (EEXIST).
  if (fs.lstatSync(d, { throwIfNoEntry: false })?.isFile()) fs.unlinkSync(d);
  fs.symlinkSync(Array.isArray(target) ? target.join("") : target, d);
}
