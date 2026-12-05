// Builds the release packages (deb and rpm for Linux, or the Android APK) with the paths of
// the build machine replaced by neutral names, so the binaries carry no trace of it.
// Run it with `npm run release:linux` or `npm run release:android`.
// `tauri dev` and debug builds are not affected: this script is the only place that sets
// the path remapping.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

function tryRealpath(realpath, p) {
  try {
    return realpath(p);
  } catch {
    return undefined;
  }
}

function isInside(child, parent) {
  return child === parent || child.startsWith(parent + path.sep);
}

export function remapPairs({ repo, cargoHome, rustupHome, targetDir, realpath }) {
  const roots = [
    [repo, "/personal-app"],
    [cargoHome, "/cargo"],
    [rustupHome, "/rustup"],
  ];
  if (targetDir !== undefined) {
    const repoForms = [repo, tryRealpath(realpath, repo)].filter((p) => p !== undefined);
    const targetForms = [targetDir, tryRealpath(realpath, targetDir)].filter((p) => p !== undefined);
    const insideRepo = targetForms.some((t) => repoForms.some((r) => isInside(t, r)));
    if (!insideRepo) roots.push([targetDir, "/target"]);
  }

  const pairs = [];
  const seen = new Set();
  const add = (from, to) => {
    if (from.includes("=")) {
      throw new Error(`Path contains "=", which rustc cannot remap: ${from}`);
    }
    if (seen.has(from)) return;
    seen.add(from);
    pairs.push([from, to]);
  };
  for (const [from, to] of roots) {
    add(from, to);
    const real = tryRealpath(realpath, from);
    if (real !== undefined && real !== from) add(real, to);
  }

  // rustc applies the last mapping that matches (rustc book, "remap-source-paths"), so the
  // most specific prefix goes last: shortest origin first. The sort is stable.
  return pairs.sort((a, b) => a[0].length - b[0].length);
}

// An entry `target.<cfg>` adds to the `target.<triple>` entry that the Tauri CLI sets for
// Android (its `-Clink-arg` flags), while `RUSTFLAGS` would replace all of them. JSON
// strings are valid basic strings in TOML.
export function rustflagsConfig(pairs) {
  const flags = pairs.map(([from, to]) => `--remap-path-prefix=${from}=${to}`);
  return `target.'cfg(any(target_os = "linux", target_os = "android"))'.rustflags=${JSON.stringify(flags)}`;
}

export function buildArgs(platform, config) {
  if (platform === "linux") {
    return ["build", "--bundles", "deb,rpm", "--", "--locked", "--config", config];
  }
  if (platform === "android") {
    return ["android", "build", "--apk", "--", "--locked", "--config", config];
  }
  throw new Error("Usage: node scripts/release-build.mjs linux|android");
}

export function checkEnv(env) {
  for (const name of ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"]) {
    if (env[name] !== undefined) {
      throw new Error(
        `${name} is set: it would replace the path remapping (and the Android linker flags of the Tauri CLI). Unset it and run again.`,
      );
    }
  }
}

// The real build folder, as Cargo sees it: CARGO_TARGET_DIR, CARGO_BUILD_TARGET_DIR and
// `build.target-dir` of any configuration all end up in `target_directory`.
export function resolveTargetDir(run, manifestPath) {
  const result = run("cargo", ["metadata", "--format-version", "1", "--no-deps", "--manifest-path", manifestPath]);
  const fail = (why) => new Error(`cargo metadata failed: cannot find the build folder to remap (${why})`);
  if (result.error) throw fail(result.error.message);
  if (result.status !== 0) throw fail(`exit status ${result.status}`);
  let dir;
  try {
    dir = JSON.parse(result.stdout).target_directory;
  } catch {
    throw fail("output is not JSON");
  }
  if (typeof dir !== "string") throw fail("no target_directory");
  return path.resolve(dir);
}

export function main(argv = process.argv, env = process.env) {
  let repo;
  let args;
  let pairs;
  try {
    const platform = argv[2];
    checkEnv(env);
    repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
    const cargoHome = env.CARGO_HOME ? path.resolve(env.CARGO_HOME) : path.join(os.homedir(), ".cargo");
    const rustupHome = env.RUSTUP_HOME ? path.resolve(env.RUSTUP_HOME) : path.join(os.homedir(), ".rustup");
    const run = (command, commandArgs) => spawnSync(command, commandArgs, { encoding: "utf8" });
    const targetDir = resolveTargetDir(run, path.join(repo, "src-tauri", "Cargo.toml"));
    pairs = remapPairs({ repo, cargoHome, rustupHome, targetDir, realpath: fs.realpathSync });
    args = buildArgs(platform, rustflagsConfig(pairs));
  } catch (error) {
    console.error(error.message);
    process.exit(1);
  }

  console.log("Path prefixes remapped in this release build:");
  for (const [from, to] of pairs) console.log(`  ${from} -> ${to}`);

  const result = spawnSync(path.join(repo, "node_modules", ".bin", "tauri"), args, {
    cwd: repo,
    stdio: "inherit",
  });
  if (result.error && result.error.code === "ENOENT") {
    console.error("Tauri CLI not found: run npm ci first.");
    process.exit(1);
  }
  if (result.error) {
    console.error(`Tauri CLI could not start: ${result.error.message}`);
    process.exit(1);
  }
  process.exit(result.status ?? 1);
}

if (process.argv[1] && fs.realpathSync(process.argv[1]) === fs.realpathSync(fileURLToPath(import.meta.url))) {
  main();
}
