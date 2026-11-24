// Build the distribution from the locked Rust dependency graph. This entry point
// is shared by the viewer's Vite configuration and the standalone package build.
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join, resolve } from "node:path";

const help = `Usage: node bindings/build-js.mjs [web|nodejs] [output-directory]
Build the release WebAssembly module and matching JS/TypeScript package.
The default browser package is written to bindings/js/pkg.
Requires Rust and Node.js 22.18 or newer. The build installs the WebAssembly
target using rustup and caches the matching wasm-bindgen CLI on first use.
Set WASM_BINDGEN to use an existing matching executable.
For C, run cargo build --locked --release --manifest-path bindings/Cargo.toml
and link against teleoperator_bindings using bindings/c/include/teleoperator.h.`;

const dir = import.meta.dirname;
const releaseTarget = "wasm32-unknown-unknown";

function run(tool, args) {
  execFileSync(tool, args, { stdio: "inherit" });
}

function hasVersion(tool, version) {
  return spawnSync(tool, ["--version"], { encoding: "utf8" }).stdout?.trim() === `wasm-bindgen ${version}`;
}

function generator() {
  // The generated glue and the Rust crate exchange a versioned descriptor format.
  const lock = readFileSync(join(dir, "Cargo.lock"), "utf8");
  const version = /^name = "wasm-bindgen"\r?\nversion = "([^"]+)"$/m.exec(lock)?.[1];
  if (!version) throw new Error("Missing wasm-bindgen version in bindings/Cargo.lock");
  if (process.env.WASM_BINDGEN) {
    if (!hasVersion(process.env.WASM_BINDGEN, version)) throw new Error(`WASM_BINDGEN must point to wasm-bindgen ${version}`);
    return process.env.WASM_BINDGEN;
  }
  if (hasVersion("wasm-bindgen", version)) return "wasm-bindgen";
  const cache = process.env.XDG_CACHE_HOME || process.env.LOCALAPPDATA || join(homedir(), ".cache");
  const tools = join(cache, "teleoperator", `wasm-bindgen-${version}`);
  const tool = join(tools, "bin", process.platform === "win32" ? "wasm-bindgen.exe" : "wasm-bindgen");
  if (!hasVersion(tool, version)) {
    run("cargo", ["install", "--locked", "--version", `=${version}`, "--root", tools, "wasm-bindgen-cli"]);
    if (!hasVersion(tool, version)) throw new Error(`Could not install wasm-bindgen ${version}`);
  }
  return tool;
}

function writeEntry(out, mode, role, symbols) {
  const source = "./teleoperator_bindings.js";
  const exports = mode === "web" ? ["default", "initSync", ...symbols] : symbols;
  const declaration = `export { ${exports.join(", ")} } from '${source}';\n`;
  const js = mode === "web" ? declaration : symbols.map(symbol => `exports.${symbol} = require('${source}').${symbol};\n`).join("");
  writeFileSync(join(out, role + ".js"), js);
  writeFileSync(join(out, role + ".d.ts"), declaration + `export type * from '${source}';\n`);
}

function build(mode = "web", output = join(dir, "js/pkg")) {
  if (mode !== "web" && mode !== "nodejs") throw new Error(help);
  const tool = generator();
  const lib = execFileSync("rustc", ["--print", "target-libdir", "--target", releaseTarget], { encoding: "utf8" }).trim();
  if (!existsSync(lib) || !readdirSync(lib).some(name => /^libcore-.*\.rlib$/.test(name))) {
    run("rustup", ["target", "add", releaseTarget]);
  }
  const target = resolve(process.env.CARGO_TARGET_DIR || join(dir, "target"));
  run("cargo", ["build", "--locked", "--manifest-path", join(dir, "Cargo.toml"), "--target-dir", target, "--release",
    "--no-default-features", "--features", "wasm", "--target", releaseTarget]);
  mkdirSync(output, { recursive: true });
  const staging = mkdtempSync(join(output, ".build-"));
  try {
    run(tool, ["--target", mode, "--out-dir", staging, join(target, releaseTarget, "release/teleoperator_bindings.wasm")]);
    writeEntry(staging, mode, "client", ["Client", "consumptionSchedule"]);
    writeEntry(staging, mode, "server", ["Server"]);
    const entry = path => ({ types: `${path}.d.ts`, default: `${path}.js` });
    const manifest = {
      name: "teleoperator-bindings", version: "0.1.0", type: mode === "web" ? "module" : "commonjs",
      main: "./teleoperator_bindings.js", types: "./teleoperator_bindings.d.ts",
      exports: { ".": entry("./teleoperator_bindings"), "./client": entry("./client"), "./server": entry("./server") },
    };
    writeFileSync(join(staging, "package.json"), JSON.stringify(manifest, null, 2) + "\n");
    // Publish complete files. An unchanged build leaves a running dev server alone.
    for (const file of readdirSync(staging)) {
      const from = join(staging, file), to = join(output, file);
      if (!existsSync(to) || !readFileSync(from).equals(readFileSync(to))) renameSync(from, to);
    }
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

if (process.argv[2] === "--help") console.log(help);
else build(process.argv[2], process.argv[3]);
