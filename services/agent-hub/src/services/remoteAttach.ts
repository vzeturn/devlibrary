import { z } from 'zod';
import type { AgentRow, Env } from '../env';
import { uuidv7 } from '../lib/crypto';
import { runIo } from '../wasm/hubCore';

/**
 * Remote attach (RT-0261): an admin picks an agent that is already installed and switches a
 * product's module on for it from the hub, without touching the machine. The hub
 *   1. enables `modules.<module>` in the agent's config (a new version, like `PUT …/config`),
 *   2. for a module with an enrol tool, queues one `attach` command that runs the tool on the
 *      machine (`dl-agent <tool> --data … <options>`) with the product's one-time code in the
 *      variable the tool already reads. The code rides in the command's `secret`, which no view
 *      shows and which is cleared when the agent takes the command (or when it expires),
 *   3. after the agent reports the tool succeeded, queues `restart_module` so the module starts
 *      on its new credentials.
 * Which tool, variables and options a module takes is the demo bench table (`DEMO_MODULES`),
 * the single source the install script uses too.
 */
export const ATTACH_KIND = 'attach';

/**
 * Modules that serve several clouds at once (RT-2016, docs/decisions/0012-multi-cloud-bindings.md): an attach
 * with a `binding` name enrols one more cloud next to the ones the agent already serves, instead of moving
 * the module from one cloud to another. Only `pms-site` does (SMILE PMS, Purchasing, Back Office, ...).
 */
export const BINDABLE_MODULES: readonly string[] = ['pms-site'];
const bindingName = z.string().regex(/^[a-z0-9][a-z0-9-]{0,31}$/, 'a-z, 0-9 and -, at most 32');
const opName = z.string().regex(/^[A-Za-z0-9._-]{1,64}$/);
/** The `product_links` product of a binding: the default binding keeps the module name. */
export function linkProduct(module: string, binding: string | undefined): string {
  return binding ? `${module}:${binding}` : module;
}

/** The op profiles of the agent (ADR 0013): which ops one cloud may call. Absent: every op the build runs. */
export const OP_PROFILES = ['smile-pms', 'azolo-pur', 'azolo-bo'] as const;

const value = z.string().min(1).max(4096);
const option = z.string().min(1).max(2048).regex(/^[^\r\n]+$/, 'one line');
export const remoteAttachBody = z.object({
  module: z.string().min(1).max(64),
  /** The tool's variables (e.g. `DL_AGENT_PMS_CODE`): the product's one-time code and other secrets. */
  secret: z.record(z.string(), value).default({}),
  /** The tool's plain options by flag (e.g. `--cloud-url`). */
  options: z.record(z.string(), option).default({}),
  /** Value-less flags from the module's list (e.g. `--sql-admin-saved` for pda-sync). */
  flags: z.array(z.string().min(1).max(64)).max(8).default([]),
  /** Enrol again over an existing enrolment (moves the module to this product tenant). */
  reenroll: z.boolean().default(false),
  /** One more cloud next to the others (a name of a-z, 0-9, -); absent: the module's default binding. */
  binding: bindingName.optional(),
  /** With a binding: the ops (union manifest names) this cloud may call; absent: all. */
  ops: z.array(opName).min(1).max(200).optional(),
  /** pms-site only: the cloud's op profile, passed to pms-enroll as `--profile` (RT-2055); absent: no profile, every op. */
  profile: z.enum(OP_PROFILES).optional(),
  /** The product's tenant id, recorded in `product_links` so the product finds its agent. */
  external_id: z.string().regex(/^[A-Za-z0-9._-]{1,64}$/).optional(),
  ttl_seconds: z.number().int().min(60).max(86400).default(3600),
});
export type RemoteAttachBody = z.infer<typeof remoteAttachBody>;

export const remoteDetachBody = z.object({
  module: z.string().min(1).max(64),
  binding: bindingName,
  ttl_seconds: z.number().int().min(60).max(86400).default(3600),
});
export type RemoteDetachBody = z.infer<typeof remoteDetachBody>;

export interface RemoteAttachAnswer {
  agent_id: string;
  module: string;
  /** The config version that enables the module. */
  config_version: number;
  /** The queued enrol command, null for a module with nothing to enrol. */
  command: { id: string; tool: string; expires_at: number } | null;
}

/** The rules of both calls live in the wasm core (`crates/dl-hub-core/src/host_io/svc/attach.rs`); ids are drawn here. */
export async function remoteAttach(env: Env, agentId: string, body: RemoteAttachBody, now: number): Promise<RemoteAttachAnswer> {
  return JSON.parse(await runIo(env.DB, 'remoteAttach', agentId, JSON.stringify(body), uuidv7(now * 1000), now)) as RemoteAttachAnswer;
}

export async function remoteDetach(env: Env, agentId: string, body: RemoteDetachBody, now: number): Promise<{ agent_id: string; module: string; binding: string; command: { id: string; tool: string; expires_at: number } }> {
  return JSON.parse(await runIo(env.DB, 'remoteDetach', agentId, JSON.stringify(body), uuidv7(now * 1000), now)) as never;
}

/** After the agent reports an attach command done: queue `restart_module` so the module runs on its new credentials. */
export async function afterAttach(env: Env, agent: AgentRow, commandId: string, now: number): Promise<void> {
  await runIo(env.DB, 'afterAttach', agent.id, commandId, uuidv7(now * 1000), now);
}
