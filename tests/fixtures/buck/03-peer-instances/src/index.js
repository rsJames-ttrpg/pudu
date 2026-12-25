// ESM, because the root package.json says "type": "module". The builder
// scripts pudu writes must not be reinterpreted as ESM by that setting.
import { createRequire } from "node:module";
import { realpathSync } from "node:fs";
import { dirname } from "node:path";

const require = createRequire(import.meta.url);

// use-sync-external-store peers on react, so it has one store instance per
// react version. The root importer's instance must be the one built against
// react 18, not packages/b's react 17.
const storeDir = dirname(
  realpathSync(require.resolve("use-sync-external-store/package.json")),
);
const peerReact = require(
  require.resolve("react/package.json", { paths: [storeDir] }),
);
if (!peerReact.version.startsWith("18.")) {
  throw new Error(`peer instance resolved react ${peerReact.version}, want 18.x`);
}
require("use-sync-external-store/shim/index.js");
console.log("peer ok");

require("pngjs");
console.log("pngjs ok");

// js-tokens is a dependency of loose-envify only, not of react and not of
// this importer. From react's store directory it is found solely through
// pnpm's hoisted .pnpm/node_modules/js-tokens, so this fails if hoisting is
// off or broken.
const reactDir = dirname(realpathSync(require.resolve("react/package.json")));
const tokens = realpathSync(
  require.resolve("js-tokens", { paths: [reactDir] }),
);
if (!tokens.includes("/.pnpm/js-tokens@")) {
  throw new Error(`js-tokens resolved outside the store: ${tokens}`);
}
console.log("hoist ok");
