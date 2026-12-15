import { readFileSync } from 'node:fs';
import { defineConfig, type Plugin } from 'vitest/config';

// wrangler turns `import m from './x.wasm'` into a compiled module; do the same under node (RT-3566).
const wasmModule: Plugin = {
  name: 'wasm-module',
  enforce: 'pre',
  load(id) {
    if (!id.endsWith('.wasm')) return null;
    return `export default new WebAssembly.Module(Uint8Array.from(${JSON.stringify(Array.from(readFileSync(id)))}));`;
  },
};

export default defineConfig({ plugins: [wasmModule] });
