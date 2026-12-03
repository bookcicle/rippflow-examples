import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import { componentize } from '@bytecodealliance/componentize-js';

const rulesTs = await readFile('./src/rules.ts', 'utf8');
const handlerTs = await readFile('./src/handler.ts', 'utf8');

// Strip TypeScript type annotations natively using Node 24's built-in type stripper
// and inline the pure deterministic policy rules module alongside the guest entrypoint.
const rulesJs = stripTypeScriptTypes(rulesTs, { mode: 'strip' })
  .replace(/^\s*export\s+(?=(function|const|let|var|class)\b)/gm, '');

const handlerJs = stripTypeScriptTypes(handlerTs, { mode: 'strip' })
  .replace(/import\s*\{[^}]*\}\s*from\s*['"]\.\/rules\.ts['"];?/m, '');

if (!handlerJs.includes("from 'rippflow:handler/host@1.0.0'")) {
  throw new Error("build.mjs lost required host import 'rippflow:handler/host@1.0.0'");
}

const combinedJs = `${handlerJs}\n${rulesJs}\n`;
const witWorld = await readFile('./wit/rippflow-handler-1.0.0.wit', 'utf8');

const { component } = await componentize(combinedJs, {
  witWorld,
  worldName: 'rippflow-handler',
  // MANDATORY: disable WASI HTTP / fetch-event so the compiled component strictly satisfies
  // Rippflow's fail-closed WASI 0.2 import allowlist (all HTTP goes via host::http-invoke).
  disableFeatures: ['http', 'fetch-event'],
});

await mkdir('../dist', { recursive: true });
await writeFile('../dist/policy_ts.wasm', component);
console.error(`Built ../dist/policy_ts.wasm (${component.length} bytes)`);
