const fs = require("fs");
const path = require("path");

const [, , manifestPath, outDir] = process.argv;
const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));

// First-party sources are copied, never hardlinked. A hardlink would share
// an inode with a file in the user's working tree, so an in-place write
// would mutate a build output directly. The store's inodes are different in
// kind: they belong to immutable buck-out extractions.
for (const [dest, src] of Object.entries(manifest.copies)) {
  const d = path.join(outDir, dest);
  fs.mkdirSync(path.dirname(d), { recursive: true });
  fs.copyFileSync(Array.isArray(src) ? src.join("") : src, d);
}

for (const [dest, target] of Object.entries(manifest.links)) {
  const d = path.join(outDir, dest);
  fs.mkdirSync(path.dirname(d), { recursive: true });
  fs.symlinkSync(Array.isArray(target) ? target.join("") : target, d);
}
