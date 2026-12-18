import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const pkgRoot = path.resolve(__dirname, "..");
const dataDir = path.resolve(pkgRoot, "../../crates/core-ir/data");
const outFile = path.resolve(pkgRoot, "src/generatedHarnessAssets.ts");

function readCanonicalAsset(filename, { trim = false } = {}) {
  const fullPath = path.join(dataDir, filename);
  const raw = fs.readFileSync(fullPath, "utf8").replace(/\r\n/g, "\n");
  return trim ? raw.trim() : raw.trimEnd();
}

const csp = readCanonicalAsset("gfx_harness_csp.txt", { trim: true });
const resetCss = readCanonicalAsset("gfx_harness_reset.css");
const preBodyJs = readCanonicalAsset("gfx_harness_pre_body.js");
const seekRuntimeJs = readCanonicalAsset("gfx_harness_seek_runtime.js");

const generated = [
  "// AUTO-GENERATED FILE — DO NOT EDIT.",
  "// Generated from crates/core-ir/data/gfx_harness_* by scripts/generate-harness-assets.mjs.",
  "",
  `export const GFX_HARNESS_CSP = ${JSON.stringify(csp)};`,
  `export const GFX_HARNESS_RESET_CSS = ${JSON.stringify(resetCss)};`,
  `export const GFX_HARNESS_PRE_BODY_JS = ${JSON.stringify(preBodyJs)};`,
  `export const GFX_HARNESS_SEEK_RUNTIME_JS = ${JSON.stringify(seekRuntimeJs)};`,
  "",
].join("\n");

const prev = fs.existsSync(outFile) ? fs.readFileSync(outFile, "utf8") : null;
if (prev !== generated) {
  fs.writeFileSync(outFile, generated, "utf8");
}
