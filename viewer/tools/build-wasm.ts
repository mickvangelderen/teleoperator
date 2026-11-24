// Vite also loads this config when invoked directly by the browser fixtures.
import { execFileSync } from "node:child_process";
import { fileURLToPath, pathToFileURL } from "node:url";

export function buildViewerWasm() {
  const script = fileURLToPath(new URL("../../bindings/build-js.mjs", import.meta.url));
  const output = fileURLToPath(new URL("../.generated/teleoperator/", import.meta.url));
  execFileSync(process.execPath, [script, "web", output], { stdio: "inherit" });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) buildViewerWasm();
