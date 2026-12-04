import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import { componentize } from '@bytecodealliance/componentize-js';

const scoringTs = await readFile('./scoring.ts', 'utf8');
const handlerTs = await readFile('./handler.ts', 'utf8');

const scoringJs = stripTypeScriptTypes(scoringTs, { mode: 'strip' }).replace(
  /^export\s+(?=function|const|let|var)/gm,
  '',
);

const handlerJs = stripTypeScriptTypes(handlerTs, { mode: 'strip' }).replace(
  /import\s*\{[^}]*\}\s*from\s*['"]\.\/scoring\.ts['"];\s*/m,
  '',
);

const firstNewline = handlerJs.indexOf('\n') + 1;
const combinedJs = `${handlerJs.slice(0, firstNewline)}\n${scoringJs}\n${handlerJs.slice(firstNewline)}`;

if (!combinedJs.includes("from 'rippflow:handler/host@1.0.0'")) {
  throw new Error('BUG: host import was stripped from combinedJs');
}

const witWorld = await readFile('./wit/rippflow-handler-1.0.0.wit', 'utf8');
const { component } = await componentize(combinedJs, {
  witWorld,
  worldName: 'rippflow-handler',
  // CRITICAL: disable WASI HTTP / fetch-event so the component strictly complies with
  // Rippflow's fail-closed WASI import allowlist (all external HTTP goes via host::http-invoke).
  disableFeatures: ['http', 'fetch-event'],
});

await mkdir('../dist', { recursive: true });
await writeFile('../dist/scorer_ts.wasm', component);
console.error(`Built ../dist/scorer_ts.wasm (${component.length} bytes)`);
