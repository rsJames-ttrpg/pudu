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

// `node_modules` is a real directory of relative links, one per top-level
// entry of the tree (and one per package inside a real `@scope` directory),
// not a single link to the tree. A tool that creates a new top-level entry,
// such as `node_modules/.cache`, then writes into this app's own output and
// not the tree shared by every target; a write inside a package directory
// still reaches the tree. The targets are relative, so the app and the tree
// move together. The manifest's path to the tree is relative to `outDir`.
const rawTree = manifest.node_modules;
const rel = Array.isArray(rawTree) ? rawTree.join("") : rawTree;
const tree = path.resolve(outDir, rel);
const nodeModules = path.join(outDir, "node_modules");
fs.mkdirSync(nodeModules, { recursive: true });
for (const name of fs.readdirSync(tree)) {
  const from = path.join(tree, name);
  if (name.startsWith("@") && fs.lstatSync(from).isDirectory()) {
    fs.mkdirSync(path.join(nodeModules, name));
    for (const pkg of fs.readdirSync(from)) {
      fs.symlinkSync(path.join("..", "..", rel, name, pkg), path.join(nodeModules, name, pkg));
    }
  } else {
    fs.symlinkSync(path.join("..", rel, name), path.join(nodeModules, name));
  }
}
