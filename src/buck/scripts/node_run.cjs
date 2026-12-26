const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const [, , manifestPath, outPath] = process.argv;
const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
const str = (v) => (Array.isArray(v) ? v.join("") : v);

class StepError extends Error {}

// `out` is a path inside the working directory. Anything else (empty, `.`,
// absolute, or with a `..` segment) would copy the whole working directory or
// something outside it, so it is refused before anything is created or run.
const out = manifest.out;
if (
  typeof out !== "string" ||
  out === "" ||
  path.isAbsolute(out) ||
  path.normalize(out) === "." ||
  out.split(/[\\/]/).includes("..")
) {
  console.error(
    `node_run: \`out\` must be a relative path inside the working directory ` +
      `(not \`.\`, and no \`..\` segment), got \`${out}\``,
  );
  process.exit(1);
}

// Every step starts with the name of a bin. A step that does not (empty, or
// an empty name) is refused before anything is created or run, as `out` is.
manifest.steps.forEach((step, i) => {
  if (!Array.isArray(step) || typeof step[0] !== "string" || step[0] === "") {
    console.error(
      `node_run: step ${i + 1} is ${JSON.stringify(step)}; a step's first element ` +
        `must be the name of a bin in node_modules/.bin`,
    );
    process.exit(1);
  }
});

// The working directory is scratch, never the tree and never an output, and
// is removed afterwards, so the action declares exactly one output. Under
// Buck's `BUCK_SCRATCH_PATH` it has a fixed name, so a tool that embeds its
// working directory in its output produces the same bytes on every rebuild;
// Buck gives each action its own scratch path, so nothing else uses the name.
// Under `scratch` (or the temp directory) it is a fresh unique directory.
const scratchRoot = manifest.scratch
  ? str(manifest.scratch)
  : process.env.BUCK_SCRATCH_PATH || os.tmpdir();
fs.mkdirSync(scratchRoot, { recursive: true });
let work;
if (!manifest.scratch && process.env.BUCK_SCRATCH_PATH) {
  work = path.join(path.resolve(scratchRoot), "work");
  fs.rmSync(work, { recursive: true, force: true });
  fs.mkdirSync(work);
} else {
  work = fs.mkdtempSync(path.join(path.resolve(scratchRoot), "node_run-"));
}

// `node_modules` is a real directory of links, one per top-level entry of the
// tree; a scope directory gets one level more, and `.bin` and `.pnpm` are
// linked whole. Node realpaths through every link into the genuine store, so
// resolution is unchanged; but a tool that writes `node_modules/.cache` now
// writes into scratch, and the tree, whose files share inodes with every
// package extraction, stays untouched.
function linkTree(tree, into) {
  fs.mkdirSync(into);
  for (const name of fs.readdirSync(tree)) {
    const from = path.join(tree, name);
    const st = fs.lstatSync(from);
    if (name.startsWith("@") && st.isDirectory()) {
      fs.mkdirSync(path.join(into, name));
      for (const pkg of fs.readdirSync(from)) {
        fs.symlinkSync(path.join(from, pkg), path.join(into, name, pkg));
      }
    } else {
      fs.symlinkSync(from, path.join(into, name));
    }
  }
}

// Each step names a bin in `.bin`. It is run by this same Node on the bin's
// real target script, with no shell: the arguments reach the tool exactly
// as written in the BUCK file. A bin that is not a Node script is out of
// scope.
function runStep(step, index, nodeModules, env) {
  const [bin, ...args] = step;
  const shown = step.join(" ");
  const link = path.join(nodeModules, ".bin", bin);
  let script;
  try {
    script = fs.realpathSync(link);
  } catch (e) {
    throw new StepError(
      `node_run: step ${index + 1} (${shown}): no bin \`${bin}\` in node_modules/.bin ` +
        `(looked for ${link}). The first element of a step names a bin of a ` +
        `package in the tree.`,
    );
  }
  const r = spawnSync(process.execPath, [script, ...args], {
    cwd: work,
    env,
    stdio: "inherit",
  });
  if (r.error) {
    throw new StepError(`node_run: step ${index + 1} (${shown}) could not start: ${r.error.message}`);
  }
  if (r.status !== 0) {
    const how = r.signal ? `was killed by ${r.signal}` : `exited with status ${r.status}`;
    throw new StepError(`node_run: step ${index + 1} (${shown}) ${how}`);
  }
}

try {
  for (const [rel, src] of Object.entries(manifest.srcs)) {
    const d = path.join(work, rel);
    fs.mkdirSync(path.dirname(d), { recursive: true });
    // A source may be a directory: another target's output (a codegen step,
    // another `node_run`). Dereferenced, as `out` is below.
    fs.cpSync(str(src), d, { recursive: true, dereference: true });
  }
  const nodeModules = path.join(work, "node_modules");
  linkTree(path.resolve(str(manifest.node_modules)), nodeModules);

  const env = { ...process.env, ...manifest.env };
  manifest.steps.forEach((step, i) => runStep(step, i, nodeModules, env));

  const produced = path.join(work, out);
  if (!fs.existsSync(produced)) {
    throw new StepError(
      `node_run: the steps finished but did not produce \`out\` = ${manifest.out} ` +
        `(looked for ${produced})`,
    );
  }
  // Dereferenced: a link in the result could point into scratch, which is
  // about to be removed.
  fs.cpSync(produced, outPath, { recursive: true, dereference: true });
} catch (e) {
  if (!(e instanceof StepError)) throw e;
  console.error(e.message);
  process.exitCode = 1;
} finally {
  fs.rmSync(work, { recursive: true, force: true });
}
