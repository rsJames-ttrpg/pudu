// ESM, because the root package.json says "type": "module". The builder
// scripts pudu writes must not be reinterpreted as ESM by that setting.
import { createRequire } from "node:module";
import { realpathSync } from "node:fs";
import { dirname } from "node:path";

const require = createRequire(import.meta.url);

// use-sync-external-store peers on react, so it has one store instance per
// react version. This importer's copy must resolve and load.
require("use-sync-external-store/shim/index.js");
console.log("peer ok");

require("pngjs");
console.log("pngjs ok");

// loose-envify is a dependency of react, not of this importer. It resolves
// from react's store directory only through pnpm's hoisted .pnpm/node_modules.
const reactDir = dirname(realpathSync(require.resolve("react/package.json")));
require.resolve("loose-envify", { paths: [reactDir] });
console.log("hoist ok");
