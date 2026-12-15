// RT-3590: byte-for-byte pins of the install blocks ported to Rust, generated from the pre-port TS (origin/main).
import { describe, expect, it } from 'vitest';
import golden from './fixtures/install-blocks-golden.json';
import { legacyInstallScript } from '../src/install/legacyScript';
import { prereqBlock } from '../src/install/prereq';
import { ROOT_CERTS, rootCertsBlock } from '../src/install/rootCerts';
import { installScript } from '../src/install/script';

describe('install blocks match the pre-port TS output', () => {
  it('prereq and root-cert blocks', () => {
    expect(prereqBlock()).toBe(golden.prereq);
    expect(rootCertsBlock()).toBe(golden.root);
    expect(rootCertsBlock([{ ...ROOT_CERTS[0]!, name: 'Zed' }])).toBe(golden.root_custom);
    expect(rootCertsBlock([])).toBe(golden.root_empty);
  });
  it('install script, with hubs and with a custom arrival body', () => {
    expect(installScript('https://hub.test')).toBe(golden.install);
    expect(installScript('https://hub.test', ['https://a.test', 'https://b.test'])).toBe(golden.install_hubs);
    expect(installScript('https://hub.test', [], 'function Get-ArrivalLegacySql { return "x" }')).toBe(golden.install_arrival);
  });
  it('legacy script', () => {
    expect(legacyInstallScript('https://hub.test', ['https://a.test'], 'ARR')).toBe(golden.legacy);
  });
});
