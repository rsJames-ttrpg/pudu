// Run by the `bundle-spawn` target. rollup and node are started by name, so
// this config loads only when node_run has put the tree's .bin and the
// toolchain's Node on PATH.
const { execFileSync } = require("child_process");
const rollup = execFileSync("rollup", ["--version"], { encoding: "utf8" }).trim();
const node = execFileSync("node", ["--version"], { encoding: "utf8" }).trim();
module.exports = {
  input: "src/index.js",
  output: { file: "out/bundle.js", format: "cjs", banner: `// spawned: ${rollup} / node ${node}` },
};
