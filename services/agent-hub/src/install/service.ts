import { call } from '../wasm/hubCore';

/**
 * RT-3073: the service repair, remediation table and direct run of `/install.ps1`, spliced in
 * at `__SERVICE_BLOCK__` before `Install-Agent` runs. The owner's rule: the same one-line command
 * just works, with no manual recovery command. PowerShell 2.0 syntax, ASCII, no backticks and no
 * dollar-brace (raw template literal).
 */
export const SERVICE_BLOCK = call('script', 'service');
