import { call } from '../wasm/hubCore';

/**
 * The Windows uninstaller served at `/uninstall.ps1` (RT-0164): the template lives in
 * `crates/dl-hub-core/src/scripts/uninstall.rs` (RT-3590), this fills in this hub's origin.
 */
export function uninstallScript(origin: string): string {
  return call('script', 'uninstall', '__HUB__', origin);
}
