// Run by CI with `buck2 run //apps/web/packages/app:main`. Each line is a
// property that builds clean and fails only when Node runs.
const ms = require("ms");

// The prefixed tree is linked where the app resolves it.
if (ms("2 days") !== 172800000) {
  throw new Error(`ms("2 days") returned ${ms("2 days")}`);
}
console.log("ms ok");

// The launcher ran under the custom toolchain's Node, which sets this.
console.log(`node ${process.env.PUDU_FIXTURE_NODE}`);
