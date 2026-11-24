// Browser builds fetch Vite's emitted WASM asset. Node fixtures load the same
// module from disk. ES module evaluation initializes it once before any caller.
import initialize from "../.generated/teleoperator/teleoperator_bindings.js";

const binary = new URL("../.generated/teleoperator/teleoperator_bindings_bg.wasm", import.meta.url);
const source = binary.protocol === "file:" && typeof process !== "undefined"
  ? new Uint8Array(process.getBuiltinModule("node:fs").readFileSync(binary))
  : binary;
await initialize({ module_or_path: source });

export * from "../.generated/teleoperator/teleoperator_bindings.js";
