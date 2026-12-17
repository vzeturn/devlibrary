import { z } from 'zod';
import { call } from '../wasm/hubCore';

/**
 * Demo bench (RT-0261): `install.ps1 -Demo` installs dl-agent on canary for a demo tenant, then
 * enrols every product module with that product's own demo tenant and runs the self test.
 *
 * The hub mints only the dl-agent enrolment code. Every module code comes from another cloud
 * (E-Invoice, SMILE PMS, Check-In, Membership, Hotel Link, SRBackup, PDA), so the operator
 * supplies it on the machine through the variables below (env, or `-DemoEnv @{…}`); the script
 * hands it to the module's enrol tool through the variable the tool already reads, never argv,
 * and removes it afterwards. This table is the single source: the hub answers it from
 * `POST /admin/demo-bench` and renders it into `install.ps1` (`demoModulesPs`).
 */

/** A secret the operator supplies (`from`), handed to the tool as the variable it reads (`to`). */
export interface DemoSecret {
  from: string;
  to: string;
  required: boolean;
  what: string;
}

/** A plain option (URL, id) the operator supplies (`from`), passed as `flag <value>`. */
export interface DemoOption {
  from: string;
  flag: string;
  required: boolean;
  what: string;
}

/** A flag without a value the tool takes (remote attach `flags`). */
export interface DemoFlag {
  flag: string;
  what: string;
}

export interface DemoModule {
  /** The module name in the agent config (`modules.<module>.enabled`). */
  module: string;
  product: string;
  /** The dl-agent enrol sub-command; null for a module with nothing to enrol. */
  setup: string | null;
  secrets: DemoSecret[];
  options: DemoOption[];
  /** Value-less flags remote attach may pass (`--force`, `--sql-admin-saved`). */
  flags: DemoFlag[];
  /** The flag that enrols again over an existing enrolment (another tenant), null when none. */
  reenroll: string | null;
  /**
   * Remote attach only: the module's config keys naming the files or directories the module reads its
   * enrolment from, each with the tool flag that makes the tool write there (else it writes to its own
   * default). Empty for a module that enrols into the agent data dir.
   */
  dirs: DemoDir[];
  note: string;
}

export interface DemoDir {
  key: string;
  flag: string;
}

/** In the order the script enrols them (`speaker` needs `pda-sync` first); the table is `demo_modules.json` in dl-hub-core (RT-3590), the single source. */
export const DEMO_MODULES: readonly DemoModule[] = JSON.parse(call('demo', 'modules')) as DemoModule[];

export const DEMO_MODULE_NAMES = DEMO_MODULES.map((m) => m.module);

/** Every operator variable, secret or not (the script clears them all when it ends). */
export function demoVariables(mods: readonly DemoModule[] = DEMO_MODULES): string[] {
  return lines(call('demo', 'vars', ...mods.map((m) => m.module)));
}

const SECRET_VARS = new Set(DEMO_MODULES.flatMap((m) => m.secrets.map((x) => x.from)));
const OPTION_VARS = new Set(DEMO_MODULES.flatMap((m) => m.options.map((x) => x.from)));
const ID = /^[A-Za-z0-9._-]{1,64}$/;
/** Plain option values the hub may prefill: an https origin for `*_URL`, an id otherwise. */
const optionValue = z.string().max(500).regex(/^(https:\/\/[A-Za-z0-9.-]+(:\d{1,5})?(\/[A-Za-z0-9._~\/-]*)?|[A-Za-z0-9._@\\-]{1,128})$/, 'an https URL or an id');

const id = z.string().regex(ID, 'letters, digits, . _ - only');

export const demoBenchBody = z
  .object({
    tenant_id: id,
    site_id: id,
    /** Default: every module. */
    modules: z
      .array(z.enum(DEMO_MODULE_NAMES as [string, ...string[]]))
      .min(1)
      .max(DEMO_MODULES.length)
      .optional(),
    expires_hours: z.number().int().min(1).max(72).default(24),
    /**
     * Non-secret option values to prefill in the answer's `operator_env` (URLs, hotel id …).
     * A secret variable here is refused: module codes never pass through the hub.
     */
    settings: z.record(z.string(), optionValue).default({}),
  })
  .superRefine((b, ctx) => {
    for (const name of Object.keys(b.settings)) {
      if (SECRET_VARS.has(name)) {
        ctx.addIssue({ code: 'custom', path: ['settings', name], message: 'a secret: set it on the machine, never through the hub' });
      } else if (!OPTION_VARS.has(name)) {
        ctx.addIssue({ code: 'custom', path: ['settings', name], message: 'not a demo option variable' });
      } else if (name.endsWith('_URL') && !b.settings[name]?.startsWith('https://')) {
        ctx.addIssue({ code: 'custom', path: ['settings', name], message: 'an https URL' });
      }
    }
    if (b.modules && new Set(b.modules).size !== b.modules.length) {
      ctx.addIssue({ code: 'custom', path: ['modules'], message: 'listed twice' });
    }
  });
export type DemoBenchBody = z.infer<typeof demoBenchBody>;

/** The selected modules in catalogue order. */
export function selectDemoModules(names: readonly string[] | undefined): DemoModule[] {
  const keep = new Set(lines(call('demo', 'select', names ? '1' : '0', ...(names ?? []))));
  return DEMO_MODULES.filter((m) => keep.has(m.module));
}

/** A PowerShell single-quoted literal (typographic quotes count as quotes in PowerShell). */
export function psLiteral(v: string): string {
  return call('demo', 'pslit', v);
}

/** The `$DemoTable` block of `install.ps1`: one hashtable per module (catalogue modules), PowerShell 2.0 syntax. */
export function demoModulesPs(mods: readonly DemoModule[] = DEMO_MODULES): string {
  return call('demo', 'ps', ...mods.map((m) => m.module));
}

function lines(text: string): string[] {
  return text === '' ? [] : text.split('\n');
}
