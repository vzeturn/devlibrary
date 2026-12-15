import { hubCore } from '../wasm/hubCore';

/** Compares dotted numeric versions ("1.4.0", "1.10.2"); a pre-release suffix sorts before its release (Rust, RT-3566). */
export function compareVersions(a: string, b: string): number {
  return hubCore.compareVersions(a, b);
}
