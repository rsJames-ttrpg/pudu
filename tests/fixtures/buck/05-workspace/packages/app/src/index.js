"use strict";

// Each line is a property of the workspace layout that builds clean and
// fails only when Node runs.
const fs = require("fs");
const path = require("path");

function check(ok, what) {
  if (!ok) throw new Error(what);
}

// The real directory a package resolves to, from `from` (a directory) or
// from this file.
function realDir(pkg, from) {
  const opts = from ? { paths: [from] } : undefined;
  return path.dirname(fs.realpathSync(require.resolve(`${pkg}/package.json`, opts)));
}

function versionOf(pkg, from) {
  return JSON.parse(fs.readFileSync(path.join(realDir(pkg, from), "package.json"), "utf8"))
    .version;
}

// app loads lib, a workspace package placed in app's tree.
const lib = require("lib");
check(lib.name === "lib", `lib exported ${JSON.stringify(lib)}`);
console.log("lib ok");

// lib loads ws-util, a workspace package reached only through lib.
check(lib.util === "util", `ws-util through lib gave ${lib.util}`);
console.log("util ok");

// ms is a dependency of both at the same version: one copy in the store.
const libDir = realDir("lib");
check(
  realDir("ms") === realDir("ms", libDir),
  `ms resolves to ${realDir("ms")} from app but ${realDir("ms", libDir)} from lib`,
);
check(lib.oneSecond === 1000, `lib's ms gave ${lib.oneSecond}`);
console.log("shared one copy");

// semver differs: each sees its own version.
check(versionOf("semver") === "7.6.3", `app sees semver ${versionOf("semver")}`);
check(
  versionOf("semver", libDir) === "6.3.1" && lib.semverMajor === 6,
  `lib sees semver ${versionOf("semver", libDir)}`,
);
console.log("versions ok");

// react is lib's peer: from inside lib it is app's copy.
check(
  realDir("react", libDir) === realDir("react"),
  `react resolves to ${realDir("react", libDir)} from lib but ${realDir("react")} from app`,
);
console.log("peer ok");

// lib's bin is linked into app's node_modules/.bin.
const bin = path.join(__dirname, "..", "node_modules", ".bin", "lib-hello");
check(fs.existsSync(bin), `${bin} does not exist`);
console.log("bin ok");
