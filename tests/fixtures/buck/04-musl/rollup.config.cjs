// Run by the `bundle-spawn` target. rollup and node are started by name, so
// rollup is found only because node_run puts the tree's .bin on PATH; node is
// started by name as well.
const { execFileSync } = require("child_process");
const rollup = execFileSync("rollup", ["--version"], { encoding: "utf8" }).trim();
const node = execFileSync("node", ["--version"], { encoding: "utf8" }).trim();
module.exports = {
  input: "src/index.js",
  output: { file: "out/bundle.js", format: "cjs", banner: `// spawned: ${rollup} / node ${node}` },
};
