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
// resolution is unchanged. A write that creates a top-level entry, such as
// `node_modules/.cache`, lands in scratch. Any other write goes through a link
// into the tree itself, whose files share inodes with every package
// extraction; `snapshot` and `compare` below detect it and fail the action.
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

// What the tree holds, by path relative to its root, never following a link:
// a directory, a symlink with its target, or a file with its size and mtime.
// An entry that vanishes during the walk is skipped: another action sharing
// the tree may be removing the entries it created, between our readdir and
// our lstat.
function snapshot(root) {
  const seen = new Map();
  const vanished = (e) => e.code === "ENOENT" || e.code === "ENOTDIR";
  (function walk(dir, rel) {
    let names;
    try {
      names = fs.readdirSync(dir);
    } catch (e) {
      if (vanished(e)) return;
      throw e;
    }
    for (const name of names) {
      const p = path.join(dir, name);
      const r = rel === "" ? name : `${rel}/${name}`;
      try {
        const st = fs.lstatSync(p, { bigint: true });
        if (st.isSymbolicLink()) {
          seen.set(r, `l ${fs.readlinkSync(p)}`);
        } else if (st.isDirectory()) {
          seen.set(r, "d");
          walk(p, r);
        } else {
          seen.set(r, `f ${st.size} ${st.mtimeNs}`);
        }
      } catch (e) {
        if (!vanished(e)) throw e;
      }
    }
  })(root, "");
  return seen;
}

// Compares the tree with an earlier snapshot, removes what the steps created,
// and returns the failure message, or null when the tree is as it was.
function compare(root, before) {
  const after = snapshot(root);
  const created = new Set([...after.keys()].filter((r) => !before.has(r)));
  const changes = [...created]
    // A created directory is reported once, not once per entry inside it.
    .filter((r) => !created.has(r.slice(0, Math.max(0, r.lastIndexOf("/")))))
    .map((r) => [r, "created  "]);
  for (const [r, v] of before) {
    if (!after.has(r)) changes.push([r, "removed  "]);
    else if (after.get(r) !== v) changes.push([r, "modified "]);
  }
  if (changes.length === 0) return null;
  // A removal that fails (a read-only directory, say) is reported, not thrown.
  const stuck = new Set();
  for (const [r, kind] of changes) {
    if (kind !== "created  ") continue;
    try {
      fs.rmSync(path.join(root, r), { recursive: true, force: true });
    } catch (e) {
      stuck.add(r);
    }
  }
  changes.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
  const lines = [
    "node_run: the steps wrote into the node_modules tree, which every target using it shares:",
    ...changes
      .slice(0, 10)
      .map(([r, kind]) => `  ${kind} ${r}${stuck.has(r) ? " (could not be removed)" : ""}`),
  ];
  if (changes.length > 10) lines.push(`  … and ${changes.length - 10} more`);
  if (stuck.size === 0 && changes.some(([, kind]) => kind === "created  ")) {
    lines.push("The created entries have been removed.");
  }
  if (stuck.size > 0 || changes.some(([, kind]) => kind !== "created  ")) {
    lines.push("The tree is damaged: run `buck2 clean` to rebuild it.");
  }
  lines.push(
    "A tool's output belongs outside node_modules, in the directory `out` names. " +
      `See "Code generators" in pudu's README.`,
  );
  return lines.join("\n");
}

// Each step names a bin in `.bin`. It is started on the bin's real target
// with no shell: the arguments reach the tool exactly as written in the BUCK
// file. A Node script is run by this same Node (so it needs no execute bit
// and no `node` on PATH); a native executable or a script for another
// interpreter is run directly, which needs its execute bit.
const NATIVE_MAGIC = ["7f454c46", "feedface", "feedfacf", "cefaedfe", "cffaedfe", "cafebabe", "cafebabf"];

// How a target is started, from its first bytes: "node" or "direct".
function startKind(script) {
  const head = Buffer.alloc(256);
  const fd = fs.openSync(script, "r");
  let n;
  try {
    n = fs.readSync(fd, head, 0, head.length, 0);
  } finally {
    fs.closeSync(fd);
  }
  if (n >= 2 && head[0] === 0x23 && head[1] === 0x21) {
    const line = head.toString("latin1", 2, n).split(/\r?\n/)[0];
    const words = line.trim().split(/\s+/);
    const base = (w) => path.basename(w || "");
    if (base(words[0]) === "node") return "node";
    if (base(words[0]) === "env") {
      const next = words.slice(1).find((w) => !w.startsWith("-") && !/^[A-Za-z_][A-Za-z0-9_]*=/.test(w));
      if (base(next) === "node") return "node";
    }
    return "direct";
  }
  if (n >= 4 && NATIVE_MAGIC.includes(head.toString("hex", 0, 4))) return "direct";
  return "node";
}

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
  const opts = { cwd: work, env, stdio: "inherit" };
  let r;
  let kind;
  try {
    kind = startKind(script);
  } catch (e) {
    throw new StepError(
      `node_run: step ${index + 1} (${shown}) could not start: cannot read bin ${bin} ` +
        `(${script}): ${e.message}`,
    );
  }
  if (kind === "node") {
    r = spawnSync(process.execPath, [script, ...args], opts);
  } else {
    try {
      fs.accessSync(script, fs.constants.X_OK);
    } catch (e) {
      throw new StepError(
        `node_run: step ${index + 1} (${shown}): bin \`${bin}\` is not a Node script ` +
          `and its target ${script} is not executable`,
      );
    }
    r = spawnSync(script, args, opts);
  }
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
  const realTree = path.resolve(str(manifest.node_modules));
  linkTree(realTree, nodeModules);
  const before = snapshot(realTree);

  // `.bin` first and this Node's directory next, so a step's tools can run
  // each other and `node` by name; the inherited PATH follows, and an `env`
  // entry wins over all of it.
  // An empty inherited PATH is left out: an empty segment means the working
  // directory.
  const inherited =
    typeof process.env.PATH === "string" && process.env.PATH !== "" ? [process.env.PATH] : [];
  const PATH = [path.join(nodeModules, ".bin"), path.dirname(process.execPath), ...inherited].join(
    path.delimiter,
  );
  // The tree's `runtime_env` comes first, so the target's own `env` wins over
  // it by name. A located path in it is written after `%PUDU_ROOT%/`, for the
  // directory this process was started in (the project root): the steps run
  // in scratch, where a root-relative path would not resolve.
  const root = process.cwd() + path.sep;
  const treeEnv = {};
  for (const [name, value] of Object.entries(manifest.tree_env || {})) {
    treeEnv[name] = str(value).split("%PUDU_ROOT%/").join(root);
  }
  const env = { ...process.env, PATH, ...treeEnv, ...manifest.env };
  // Whatever the steps throw, the tree is compared afterwards; a step's own
  // failure is printed first, and an unexpected error is rethrown after.
  let failure = null;
  let unexpected = null;
  try {
    manifest.steps.forEach((step, i) => runStep(step, i, nodeModules, env));
  } catch (e) {
    if (e instanceof StepError) failure = e;
    else unexpected = e;
  }
  if (failure) console.error(failure.message);
  const damage = compare(realTree, before);
  if (damage) console.error(damage);
  if (unexpected) throw unexpected;
  if (failure || damage) {
    process.exitCode = 1;
  } else {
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
  }
} catch (e) {
  if (!(e instanceof StepError)) throw e;
  console.error(e.message);
  process.exitCode = 1;
} finally {
  fs.rmSync(work, { recursive: true, force: true });
}
