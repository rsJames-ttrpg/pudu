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
