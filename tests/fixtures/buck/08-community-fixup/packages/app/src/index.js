// Each line is a fixup that builds clean and shows only when Node runs.
const path = require("path");
const fs = require("fs");
const present = (p) => (fs.existsSync(p) ? "present" : "absent");
const dirOf = (name, from) =>
  path.dirname(require.resolve(`${name}/package.json`, from ? { paths: [from] } : undefined));

// A community fixup alone: isarray's overlay file.
const isarray = dirOf("isarray");
console.log(require(path.join(isarray, "pudu-community.js")));

// Both layers: the community overlay and omit_deps still apply under a local
// bin map, so the marker loads and set-array is in no tree.
const genMapping = dirOf("@jridgewell/gen-mapping");
console.log(require(path.join(genMapping, "pudu-marker.js")));
console.log("set-array link:", present(path.join(genMapping, "..", "set-array")));

// replace_community: semver has none of the community overlay.
const semver = dirOf("semver");
console.log("semver community overlay:", present(path.join(semver, "pudu-community.js")));

// the untouched code still loads
console.log("isarray ok:", require("isarray")([]));
console.log("semver ok:", require("semver").gt("7.6.3", "7.6.2"));
