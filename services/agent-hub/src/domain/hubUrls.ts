import { call } from '../wasm/hubCore';

/**
 * Hub hosts the agents may call, primary first (PROTOCOL §2.1). The hub hands the list out in
 * the enrol and heartbeat answers so every agent learns the fallback host without a reinstall.
 * Parsing, the cap and the fallback-host gate live in Rust (crates/dl-hub-core edge.rs, RT-3590).
 */

/** `HUB_URLS` ("https://a,https://b"): valid, deduplicated, primary first, at most 5. */
export function hubUrls(value: string | undefined): string[] {
  const out = call('hubUrls', value ?? '');
  return out ? out.split('\n') : [];
}
