import { call } from '../wasm/hubCore';

/**
 * The `-Demo` part of `install.ps1` (RT-0261), spliced in before `Install-Agent` runs. After the
 * canary install it enrols each module with its product's demo tenant, restarts the service, runs
 * `dl-agent selftest` and prints one row per module: enrol result and worst self-test status.
 *
 * Module codes come from env `DL_AGENT_DEMO_*` or `-DemoEnv`; each reaches its enrol tool only as
 * the variable that tool reads (set for that process, removed in `finally`), never on argv, never
 * on disk. Every agent output line is masked with them. `Clear-DemoEnv` removes all of them from
 * the session when the script ends, whatever happened. PowerShell 2.0 syntax; no backtick or
 * dollar-brace (raw template literal); `__DEMO_MODULES__` becomes the `$DemoTable` block
 * (`demoModulesPs` in `../domain/demo`).
 */
export const DEMO_BLOCK = call('script', 'demo');