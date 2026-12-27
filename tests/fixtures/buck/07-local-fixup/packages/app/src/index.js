// Each line is a fixup that builds clean and shows only when Node runs.
const path = require("path");
const fs = require("fs");

// overlay: gen-mapping's package.json has an `exports` map, so the marker
// the overlay added is reached by path from the resolved package.json.
const genMapping = path.dirname(require.resolve("@jridgewell/gen-mapping/package.json"));
console.log(require(path.join(genMapping, "pudu-marker.js")));

// omit_deps: gen-mapping has no sibling link to set-array, and set-array is
// reachable no other way, so it is not in the tree at all.
const pnpm = path.join(genMapping, "..", "..", "..", "..");
const present = (p) => (fs.existsSync(p) ? "present" : "absent");
console.log("set-array link:", present(path.join(genMapping, "..", "set-array")));
console.log("set-array dir:", present(path.join(pnpm, "@jridgewell+set-array@1.2.1")));

// the untouched dependencies still load
console.log("isarray ok:", require("isarray")([]));
console.log("semver ok:", require("semver").gt("7.6.3", "7.6.2"));

// replace_with: resolve-uri comes from a Buck target. trace-mapping depends
// on it, so it is a sibling of trace-mapping in the store.
const traceMapping = path.dirname(require.resolve("@jridgewell/trace-mapping/package.json", { paths: [genMapping] }));
console.log(require(require.resolve("@jridgewell/resolve-uri", { paths: [traceMapping] })).marker);

// runtime_env and extra_deps: semver's fixup sets the variable to the path of
// a file that is built and present because extra_deps names it.
console.log("probe file:", fs.readFileSync(process.env.PUDU_PROBE_FILE, "utf8").trim());
