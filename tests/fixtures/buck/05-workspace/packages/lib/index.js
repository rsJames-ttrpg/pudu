"use strict";

// Resolved from lib's own place in the store: ws-util is reached through lib
// (a workspace package inside a workspace package), and the shim needs the
// react peer that app provides.
const util = require("ws-util");
const ms = require("ms");
const semver = require("semver");
require("use-sync-external-store/shim");

module.exports = {
  name: "lib",
  util: util.message,
  oneSecond: ms("1s"),
  semverMajor: semver.major(require("semver/package.json").version),
};
