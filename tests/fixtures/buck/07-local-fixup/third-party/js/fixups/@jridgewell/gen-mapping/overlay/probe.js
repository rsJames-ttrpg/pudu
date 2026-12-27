// gen-mapping's overlay bin, run by node_run in packages/app: writes the
// variable semver's fixup set, and the content of the file it names, to out/.
const fs = require("fs");
fs.mkdirSync("out", { recursive: true });
const file = process.env.PUDU_PROBE_FILE;
fs.writeFileSync("out/env.txt", `PUDU_PROBE_FILE is ${file ? "set" : "unset"}\n${fs.readFileSync(file, "utf8")}`);
