import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import { componentize } from '@bytecodealliance/componentize-js';

const tsSource = await readFile('./handler.ts', 'utf8');
const jsSource = stripTypeScriptTypes(tsSource, { mode: 'strip' });
const witWorld = await readFile('./wit/rippflow-handler-1.0.0.wit', 'utf8');
const { component } = await componentize(jsSource, {
witWorld,
worldName: 'rippflow-handler',
// CRITICAL: disable WASI HTTP / fetch-event so the component strictly complies with
// Rippflow's fail-closed WASI import allowlist (external HTTP must go through host::http-invoke).
disableFeatures: ['http', 'fetch-event'],
});
await mkdir('./dist', { recursive: true });
await writeFile('./dist/handler.wasm', component);
console.error(`Built dist/handler.wasm (${component.length} bytes)`);
