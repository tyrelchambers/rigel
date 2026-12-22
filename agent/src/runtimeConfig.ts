import { kubectl } from "./kubectl.js";
import type { Config } from "./config.js";
import { parseAlertRules, type AlertRule } from "./alerts.js";
import type { ModelSelection, ProviderId } from "./providers/types.js";
import { parseDigests, type DigestSubscription } from "@rigel/k8s/src/digest.js";
import { parseNotifyAllowlist, type ChannelId } from "@rigel/k8s/src/channels.js";
import { parseApprovedFixes, type ApprovedFix } from "@rigel/k8s/src/actionLevels.js";

/** The surface autofix (agent-opened fix PRs + the log-error scan that feeds it)
 *  is allowed to touch: specific `namespace/deployment` projects. Empty = nothing
 *  opted in. Scope is per-project ONLY — a namespace holds deployments mapping to
 *  many different repos, so opting in a whole namespace is never one-to-one. */
export interface AutofixScope {
  projects: string[];
}

/** Autofix control surface: the master opt-in plus the scope it applies to. Read
 *  from the assistant-config ConfigMap; the WRITE side (UI/control plane) lands in
 *  a later task. Defaults safely to disabled + empty scope. */
export interface AutofixConfig {
  enabled: boolean;
  scope: AutofixScope;
  /** Rolling-24h cap on agent-opened fix PRs (the daily budget). Default 5;
   *  fail-safe to the default on a missing/garbage value. 0 disables fix PRs. */
  maxPerDay: number;
}

/** Default rolling-24h cap on agent-opened fix PRs. */
export const DEFAULT_AUTOFIX_MAX_PER_DAY = 5;

const PROVIDERS = new Set<ProviderId>(["claude", "codex", "gemini", "opencode"]);

/**
 * Live, human/Rigel-editable control surface, read from the `assistant-config`
 * ConfigMap every poll. Separate from the deploy-time env config. Lets the
 * operator flip the kill-switch, silence noisy incidents, pick the model,
 * and point at a notification webhook — all without redeploying.
 */

export interface RuntimeConfig {
  enabled: boolean;
  silenced: Set<string>;
  webhookUrl?: string;
  discordWebhookUrl?: string;
  slackWebhookUrl?: string;
  /** Self-hosted signal-cli-rest-api: base URL, linked sender number, recipients. */
  signalApiUrl?: string;
  signalNumber?: string;
  signalRecipients: string[];
  matrix: MatrixRuntime;
  alertRules: AlertRule[];
  /** The one model that does everything. */
  model: ModelSelection;
  /** The second model installs used to have; used only when `model` has no credential. */
  legacyModel: ModelSelection;
  autofix: AutofixConfig;
  digests: DigestSubscription[];
  digestRunNow?: DigestRunNow;
  /** Operator approvals of queued fix PRs from the desktop; each is acted on once
   *  (by token) when it still matches a queued item. */
  approvedFixes: ApprovedFix[];
  /** Broadcast allowlist for alert/remediation notifications (`notifyChannels`).
   *  null = the key is absent (legacy install) → broadcast to everything
   *  configured. Does NOT apply to digests, which target one chosen channel. */
  notifyAllowlist: ChannelId[] | null;
  /** Server-stamped "check your entitlement now" marker (ISO). Changes on the
   *  free→Pro edge so the agent force-runs its entitlement check next tick,
   *  bypassing the 12h throttle. Undefined until the first bump. */
  entitlementRefreshAt?: string;
}

/** Parse the autofix opt-in (`autofixEnabled`, default false) + scope
 *  (`autofixScope`, a JSON `{ projects }`, default empty) from the
 *  assistant-config data map. Tolerant of absence/junk — fails safe to disabled. */
export function parseAutofixConfig(data: Record<string, string>): AutofixConfig {
  return {
    enabled: data["autofixEnabled"] === "true",
    scope: parseAutofixScope(data["autofixScope"]),
    maxPerDay: parseAutofixMaxPerDay(data["autofixMaxPerDay"]),
  };
}

/** Parse the rolling-24h fix-PR cap (`autofixMaxPerDay`). Default 5; a
 *  non-finite/negative/garbage value fails safe to the default. Floored to a whole
 *  number; 0 is honored (no fix PRs). */
export function parseAutofixMaxPerDay(raw: string | undefined): number {
  const v = (raw ?? "").trim();
  if (!v) return DEFAULT_AUTOFIX_MAX_PER_DAY;
  const n = Number(v);
  return Number.isFinite(n) && n >= 0 ? Math.floor(n) : DEFAULT_AUTOFIX_MAX_PER_DAY;
}

/** Decode the `autofixScope` JSON blob into a normalized `{ projects }`. A legacy
 *  stored `namespaces` key (from the pre-per-project scope) is tolerated but
 *  ignored, never used. Non-string / non-array members are dropped; malformed
 *  JSON → empty scope. */
export function parseAutofixScope(raw: string | undefined): AutofixScope {
  if (!raw || !raw.trim()) return { projects: [] };
  let obj: unknown;
  try {
    obj = JSON.parse(raw);
  } catch {
    return { projects: [] };
  }
  const o = obj as { projects?: unknown };
  const strings = (v: unknown): string[] =>
    Array.isArray(v)
      ? v.filter((x): x is string => typeof x === "string" && x.trim() !== "").map((s) => s.trim())
      : [];
  return { projects: strings(o?.projects) };
}

/** Parse the `alertRules` JSON blob out of the assistant-config data map. */
export function parseAlertRulesFromConfig(data: Record<string, string>): AlertRule[] {
  return parseAlertRules(data["alertRules"]);
}

/** Parse a {provider, model, effort} from the config data: provider→claude and
 *  model→the deploy-time default when absent. The key prefixes date from when
 *  there were two models; `supervisor` is the one in use. */
export function parseModelSelection(
  data: Record<string, string>,
  prefix: "worker" | "supervisor",
  fallbackModel: string,
): ModelSelection {
  const rawProvider = (data[`${prefix}Provider`] ?? "").trim();
  const provider = PROVIDERS.has(rawProvider as ProviderId) ? (rawProvider as ProviderId) : "claude";
  const rawModel = (data[`${prefix}Model`] ?? "").trim();
  const model = rawModel || fallbackModel;
  const rawEffort = (data[`${prefix}Effort`] ?? "").trim();
  return { provider, model, effort: rawEffort || undefined };
}

/** The Matrix channel config: connection + bot identity from the ConfigMap, plus
 *  the access token injected from a Secret as the MATRIX_ACCESS_TOKEN env var. */
export interface MatrixRuntime {
  homeserverUrl?: string;
  userId?: string;
  accessToken?: string;
  roomId?: string;
  allowedSenders: string[];
}

/** Parse the Matrix block: connection/identity/room/allowlist from the config
 *  data, the access token from `env.MATRIX_ACCESS_TOKEN` (it never lives in the
 *  ConfigMap). Pure. */
export function parseMatrixConfig(
  data: Record<string, string>,
  env: NodeJS.ProcessEnv = process.env,
): MatrixRuntime {
  const trimOrUndef = (v?: string) => (v && v.trim() ? v.trim() : undefined);
  const token = env.MATRIX_ACCESS_TOKEN;
  return {
    homeserverUrl: (env.MATRIX_HOMESERVER_URL && env.MATRIX_HOMESERVER_URL.trim()) ? env.MATRIX_HOMESERVER_URL.trim() : trimOrUndef(data["matrixHomeserverUrl"]),
    userId: trimOrUndef(data["matrixUserId"]),
    accessToken: token && token.trim() ? token.trim() : undefined,
    roomId: trimOrUndef(data["matrixRoomId"]),
    allowedSenders: (data["matrixAllowedSenders"] ?? "")
      .split(/[\n,]/)
      .map((s) => s.trim())
      .filter(Boolean),
  };
}

/** Parse "HH:MM" (24h) into minutes-of-day. Null on malformed input. */
export function parseHHMM(raw: string): number | null {
  const m = /^(\d{1,2}):(\d{2})$/.exec(raw.trim());
  if (!m) return null;
  const h = Number(m[1]), mi = Number(m[2]);
  if (h > 23 || mi > 59) return null;
  return h * 60 + mi;
}

export function parseDigestsFromConfig(data: Record<string, string>): DigestSubscription[] {
  return parseDigests(data["digests"]);
}

export interface DigestRunNow {
  id: string;
  mode: "send" | "preview";
  token: string;
  at?: number; // epoch ms when the server wrote the trigger; absent = legacy/stale
}

/** Parse the server-written `digestRunNow` trigger. Undefined on absence/junk. */
export function parseDigestRunNow(data: Record<string, string>): DigestRunNow | undefined {
  const raw = data["digestRunNow"];
  if (!raw) return undefined;
  try {
    const o = JSON.parse(raw) as Partial<DigestRunNow>;
    if (typeof o.id === "string" && typeof o.token === "string" && (o.mode === "send" || o.mode === "preview")) {
      const at = typeof o.at === "number" && Number.isFinite(o.at) ? o.at : undefined;
      return { id: o.id, mode: o.mode, token: o.token, at };
    }
  } catch {
    // fallthrough
  }
  return undefined;
}

function disabledDefaults(cfg: Config): RuntimeConfig {
  return {
    enabled: false, silenced: new Set(),
    signalRecipients: [], matrix: parseMatrixConfig({}, {} as NodeJS.ProcessEnv), alertRules: [],
    model: parseModelSelection({}, "supervisor", cfg.supervisorModel),
    legacyModel: parseModelSelection({}, "worker", cfg.workerModel),
    autofix: parseAutofixConfig({}),
    digests: [],
    approvedFixes: [],
    notifyAllowlist: null,
  };
}

/** Read the live control surface. Fail-closed (disabled) if the ConfigMap is
 * missing/unreadable — same as the kill-switch default. */
export async function readRuntimeConfig(cfg: Config): Promise<RuntimeConfig> {
  const res = await kubectl(["get", "configmap", cfg.configConfigMap, "-n", cfg.stateNamespace, "-o", "json"]);
  if (res.code !== 0) return disabledDefaults(cfg);
  let data: Record<string, string> = {};
  try {
    data = (JSON.parse(res.stdout) as { data?: Record<string, string> }).data ?? {};
  } catch {
    return disabledDefaults(cfg);
  }
  const silenced = new Set(
    (data.silenced ?? "")
      .split(/[\n,]/)
      .map((s) => s.trim())
      .filter(Boolean),
  );
  const signalRecipients = (data.signalRecipients ?? "")
    .split(/[\n,]/)
    .map((s) => s.trim())
    .filter(Boolean);
  return {
    enabled: data.enabled !== "false",
    silenced,
    webhookUrl: data.webhookUrl && data.webhookUrl.trim() ? data.webhookUrl.trim() : undefined,
    discordWebhookUrl: data.discordWebhookUrl && data.discordWebhookUrl.trim() ? data.discordWebhookUrl.trim() : undefined,
    slackWebhookUrl: data.slackWebhookUrl && data.slackWebhookUrl.trim() ? data.slackWebhookUrl.trim() : undefined,
    signalApiUrl: data.signalApiUrl && data.signalApiUrl.trim() ? data.signalApiUrl.trim() : undefined,
    signalNumber: data.signalNumber && data.signalNumber.trim() ? data.signalNumber.trim() : undefined,
    signalRecipients,
    matrix: parseMatrixConfig(data, process.env),
    alertRules: parseAlertRulesFromConfig(data),
    model: parseModelSelection(data, "supervisor", cfg.supervisorModel),
    legacyModel: parseModelSelection(data, "worker", cfg.workerModel),
    autofix: parseAutofixConfig(data),
    digests: parseDigestsFromConfig(data),
    digestRunNow: parseDigestRunNow(data),
    approvedFixes: parseApprovedFixes(data.approvedFixes),
    notifyAllowlist: parseNotifyAllowlist(data),
    entitlementRefreshAt: data.entitlementRefreshAt && data.entitlementRefreshAt.trim() ? data.entitlementRefreshAt.trim() : undefined,
  };
}
