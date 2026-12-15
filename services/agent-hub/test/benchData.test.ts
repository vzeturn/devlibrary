import { expect, it } from 'vitest';
import cases from './golden/benchCases.json';
import golden from './golden/benchData.json';
import { benchData } from '../src/install/benchScript';

// RT-3590: golden captured from the TypeScript builder this replaced (origin/main 3a173150), not from Rust.
it('the bench data block is byte-identical to the TypeScript original', () => {
  expect(cases.map((c) => benchData(c as never))).toEqual(golden);
});
