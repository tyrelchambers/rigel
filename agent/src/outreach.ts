/**
 * What the assistant says on its own, and when. Every message the operator did
 * not ask for goes through here, so this is the one place that decides whether
 * something interrupts them now, waits for the daily brief, or goes unsaid.
 * Pure except for `composeBrief`, which asks the model for the wording.
 */
import { formatInTimeZone } from "date-fns-tz";
import { CASE_SETTLE_MS, type CaseRecord } from "./cases.js";
import { mostRecentSlot } from "./digest.js";
import { runModel } from "./runModel.js";
import { parseHHMM, type OperatorHours, type RuntimeConfig } from "./runtimeConfig.js";
import type { AssistantState } from "./state.js";
import { OPERATOR_VOICE } from "./voice.js";

export type TellLevel =
  /** Something people use is down, or data is at risk: any hour. */
  | "urgent"
  /** A decision that can't wait for the brief: outside quiet hours. */
  | "question"
  /** Worth knowing, not worth an interruption. */
  | "brief"
  /** Kept in the app only. */
  | "none";

export interface Update {
  level: TellLevel;
  text: string;
  caseId?: string;
}

export interface OutboxItem {
  at: string;
  text: string;
  caseId?: string;
  /** How it ended, when it ended before the brief went out. */
  outcome?: "fixed" | "dropped";
}

/** The same case interrupts again only this long after it last did, unless it
 *  got worse, now needs an answer, or the operator replied in between. */
export const REPEAT_MS = 6 * 3_600_000;
/** An unanswered question comes back in the brief this often. */
export const REMIND_MS = 3 * 24 * 3_600_000;
const MAX_OUTBOX = 30;

const RANK: Record<TellLevel, number> = { none: 0, brief: 1, question: 2, urgent: 3 };

/** The operator's wall clock, as a line for a prompt. */
export function clockLine(hours: OperatorHours, now: number): string {
  return `[It is ${formatInTimeZone(now, hours.timezone, "EEEE, MMMM d, h:mm a")} where the operator is (${hours.timezone}). Give times on their clock.]`;
}

export function inQuietHours(hours: OperatorHours, now: number): boolean {
  const start = parseHHMM(hours.start) ?? 0;
  const end = parseHHMM(hours.end) ?? 0;
  const at = parseHHMM(formatInTimeZone(now, hours.timezone, "HH:mm")) ?? 0;
  return start <= end ? at >= start && at < end : at >= start || at < end;
}

const needsOperator = (c: CaseRecord): boolean => c.status === "waiting" || c.status === "stuck";

function mayInterrupt(c: CaseRecord, level: TellLevel, now: number): boolean {
  const told = c.told;
  return !told || RANK[level] > RANK[told.level] || (needsOperator(c) && !told.asked) || now - told.at >= REPEAT_MS;
}

function hold(state: AssistantState, item: OutboxItem): AssistantState {
  const others = (state.outbox ?? []).filter((o) => !item.caseId || o.caseId !== item.caseId);
  return { ...state, outbox: [item, ...others].slice(0, MAX_OUTBOX) };
}

const withCase = (state: AssistantState, id: string, patch: Partial<CaseRecord>): AssistantState => ({
  ...state,
  cases: (state.cases ?? []).map((c) => (c.id === id ? { ...c, ...patch } : c)),
});

/** Send an update now (`send`), or keep it for the brief. */
export function route(state: AssistantState, u: Update, hours: OperatorHours, now: number): { state: AssistantState; send: string | null } {
  if (u.level === "none" || !u.text) return { state, send: null };
  const c = u.caseId ? state.cases?.find((x) => x.id === u.caseId) : undefined;
  const now_ = u.level === "urgent" || (u.level === "question" && !inQuietHours(hours, now));
  if (!now_ || (c && !mayInterrupt(c, u.level, now))) {
    return { state: hold(state, { at: new Date(now).toISOString(), text: u.text, caseId: c?.id }), send: null };
  }
  if (!c) return { state, send: u.text };
  const told: CaseRecord["told"] = { at: now, level: u.level, asked: needsOperator(c) };
  const next = withCase(state, c.id, { told });
  return { state: { ...next, outbox: (next.outbox ?? []).filter((o) => o.caseId !== c.id) }, send: u.text };
}

/** An outage the operator was woken for has passed while its question is still
 *  open. They hear that once; the question stands. */
export function recoveries(state: AssistantState, now: number): { state: AssistantState; send: string[] } {
  const over = (state.cases ?? []).filter((c) =>
    c.status === "waiting" && c.told?.level === "urgent" && !c.told.recovered && c.clearSince !== undefined && now - c.clearSince >= CASE_SETTLE_MS);
  return {
    state: over.reduce((s, c) => withCase(s, c.id, { told: { ...c.told!, recovered: true } }), state),
    send: over.map((c) => `It is working again, but the cause is still there, so my question stands. The trouble was: ${c.summary ?? c.title} My question: ${c.ask ?? ""}`.trim()),
  };
}

/**
 * A case closed because its trouble stayed gone. The operator hears about it
 * only when they were told of the trouble, and "fixed" is only ever said of
 * something the assistant changed.
 */
export function closeOut(state: AssistantState, c: CaseRecord, now: number): { state: AssistantState; send: string | null } {
  const since = Date.parse(c.reopenedAt ?? c.openedAt);
  const about = c.summary ?? c.title;
  const at = new Date(now).toISOString();
  if (c.told?.level === "urgent" && c.told.at >= since && !c.told.recovered) {
    const how = c.changes > 0 ? "It is fixed and has stayed up." : "It is working again, but nothing was changed, so it could happen again.";
    return { state, send: `${how} This is the trouble you were told about earlier: ${about}` };
  }
  const without: AssistantState = { ...state, outbox: (state.outbox ?? []).filter((o) => o.caseId !== c.id) };
  // They were asked for something, so they need to know it is no longer wanted.
  if (c.closedFrom === "waiting" || (c.told?.asked && c.told.at >= since)) {
    return { state: hold(without, { at, caseId: c.id, outcome: "dropped", text: about }), send: null };
  }
  const known = without.outbox!.length !== (state.outbox ?? []).length || (c.briefedAt ?? 0) >= since;
  return { state: c.changes > 0 && known ? hold(without, { at, caseId: c.id, outcome: "fixed", text: about }) : without, send: null };
}

// ---- the daily brief ----

export interface Brief {
  /** Needs an answer, in the order they are numbered. */
  asks: { caseId: string; about: string; ask: string }[];
  news: { about: string; status: "fixed" | "not fixed yet" | "went quiet on its own, question withdrawn" | "note" }[];
}

export function isBriefDue(state: AssistantState, hours: OperatorHours, now: number): boolean {
  const slot = mostRecentSlot({ time: hours.end, days: [0, 1, 2, 3, 4, 5, 6], timezone: hours.timezone }, now);
  return slot !== null && !!state.brief && Date.parse(state.brief.at) < slot;
}

export function assembleBrief(state: AssistantState, now: number): Brief {
  const asking = (state.cases ?? []).filter((c) => needsOperator(c) && (!c.briefedAt || now - c.briefedAt >= REMIND_MS));
  const asked = new Set(asking.map((c) => c.id));
  const open = new Set((state.cases ?? []).filter((c) => c.status !== "resolved").map((c) => c.id));
  return {
    asks: asking.map((c) => ({
      caseId: c.id, about: c.summary ?? c.report ?? c.title,
      ask: [c.ask ?? "I'm out of ideas on this one and need your help.", c.prUrl].filter(Boolean).join(" "),
    })),
    news: (state.outbox ?? []).filter((o) => !o.caseId || !asked.has(o.caseId)).map((o) => ({
      about: o.text,
      status: o.outcome === "fixed" ? "fixed" : o.outcome === "dropped" ? "went quiet on its own, question withdrawn" : o.caseId && open.has(o.caseId) ? "not fixed yet" : "note",
    })),
  };
}

/** The state once a brief has gone out, or was due with nothing to say. */
export function briefed(state: AssistantState, brief: Brief, now: number): AssistantState {
  const mentioned = new Set([...brief.asks.map((a) => a.caseId), ...(state.outbox ?? []).map((o) => o.caseId)]);
  return {
    ...state,
    outbox: [],
    brief: { at: new Date(now).toISOString(), asks: brief.asks.map((a) => a.caseId) },
    cases: state.cases?.map((c) => (mentioned.has(c.id) ? { ...c, briefedAt: now } : c)),
  };
}

const BRIEF_PROMPT = `You are Rigel, the operator's assistant for their Kubernetes cluster, sending the one message a day that catches them up.

${OPERATOR_VOICE}

Lay the brief out like this, leaving out any part that has nothing in it:
- One opening line that says whether anything needs them.
- Then each thing in "asks", numbered in the order given with the problem in bold, in two or three short sentences: what is wrong and whether it matters, what you want to do, and the question. Finish with one line saying how to answer, such as: Reply "yes", or "yes to 1".
- Then "news" in a sentence or two altogether. Merge related items and leave out anything trivial.
Call something fixed only when its status is "fixed".`;

function plainBrief(b: Brief): string {
  const asks = b.asks.map((a, i) => `${i + 1}. ${a.about}\n${a.ask}`);
  const news = b.news.map((n) => (n.status === "note" ? n.about : `${n.about} (${n.status})`));
  return [b.asks.length > 0 ? "I need your answer on this:" : "Nothing needs you today.", ...asks, ...news].join("\n\n");
}

export async function composeBrief(rc: RuntimeConfig, brief: Brief, now: number): Promise<string> {
  const data = { asks: brief.asks.map((a, i) => ({ number: i + 1, about: a.about, ask: a.ask })), news: brief.news };
  try {
    const result = await runModel({
      config: rc, systemPrompt: BRIEF_PROMPT, timeoutMs: 90_000,
      prompt: `${clockLine(rc.hours, now)}\n${JSON.stringify(data)}\n\nWrite the brief.`,
    });
    return (!result.isError && result.text.trim()) || plainBrief(brief);
  } catch {
    return plainBrief(brief);
  }
}
