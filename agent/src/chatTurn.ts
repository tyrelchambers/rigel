import { hookRunnerCommand } from "./permissionHook.js";
import { runModel } from "./runModel.js";
import type { RuntimeConfig } from "./runtimeConfig.js";
import { stripActionFences } from "./chatHandler.js";

/** A chat turn may take a real investigation's worth of time; progress lines
 *  keep the operator posted while it runs. */
export const CHAT_TURN_TIMEOUT_MS = 15 * 60_000;
/** Most progress lines one turn may send, so a long investigation can't flood a phone. */
export const MAX_PROGRESS_LINES = 6;

/** Turn the model's interim text into at most `max` progress messages: action
 *  fences stripped, blanks and repeats dropped. */
export function progressRelay(send: (text: string) => void, max = MAX_PROGRESS_LINES): (text: string) => void {
  let sent = 0;
  let last = "";
  return (text) => {
    const clean = stripActionFences(text);
    if (!clean || clean === last || sent >= max) return;
    sent += 1;
    last = clean;
    send(clean);
  };
}

/** Reads + read filters the model may run without the hook prompting. Mirrors
 *  claudeBridge.READ_ONLY_ALLOWLIST; the hook governs mutations. */
export const CHAT_ALLOWLIST = [
  "Bash(kubectl get *)", "Bash(kubectl describe *)", "Bash(kubectl logs *)",
  "Bash(kubectl top *)", "Bash(kubectl events *)", "Bash(kubectl explain *)",
  "Bash(kubectl api-resources*)", "Bash(kubectl auth can-i *)",
  "Bash(rigel-audit *)",
  "Bash(awk *)", "Bash(sed *)", "Bash(cut *)", "Bash(sort *)", "Bash(uniq *)",
  "Bash(column *)", "Bash(tr *)", "Bash(jq *)", "Bash(yq *)",
  "Bash(echo *)", "Bash(cat *)", "Bash(grep *)", "Bash(head *)", "Bash(tail *)",
  // Reversible + destructive kubectl/helm are NOT allowlisted; the PreToolUse
  // hook decides them (reversible → allow, destructive → deny→confirm).
  "Bash(kubectl *)", "Bash(helm *)",
];

/** Inline --settings JSON registering the PreToolUse permission hook. */
export function chatHookSettings(): string {
  return JSON.stringify({
    hooks: { PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: hookRunnerCommand() }] }] },
  });
}

export function chatSystemPrompt(): string {
  return `You are Rigel's cluster assistant, texting with the operator over a chat app. You have a real kubectl/helm Bash tool against the LIVE cluster, plus curl, dig, nslookup and openssl to test endpoints, DNS and certificates from inside it.

Investigate freely with any read command. When a change is warranted, JUST DO reversible changes directly with kubectl/helm (restart, scale, rollback, apply, edit, set, cordon, uncordon, label, trigger a job, helm upgrade) — you don't need to ask first; the operator texted you to act.

DESTRUCTIVE changes (delete, drain, helm uninstall, anything irreversible) are blocked from running directly and need the operator's go-ahead. When one is warranted, DESCRIBE in one or two lines exactly what you'd run and why, and ask them to confirm — do NOT emit an action block on this turn. Only once they confirm in their next message (any natural "yes"/"go ahead"/"do it") do you emit a fenced \`\`\`action block: {"kind":"command","args":[<kubectl/helm args WITHOUT the binary or --context>],"destructive":true,"label":"<short label>"}. Emitting the block runs the command immediately through a backup + safety guard, so emit it only when you have their go-ahead — never in the same message where you first propose it. When the confirmed change takes several commands, emit one block per command in the order they must run; they run in that order and stop at the first failure.

You may see a bracketed [Context — fixes the background agent has queued for your approval …] block before the operator's message. It lists fixes the always-on loop already found and is waiting on the operator to approve. Don't bring these up unprompted. When the operator approves one ("yes, do the flagged fix", "apply the memory bump"), run it by emitting an \`\`\`action block containing the exact JSON shown for that item, unchanged (even a reversible one), so it runs through the guard and clears from their approval queue rather than lingering. A fix PR marked as already being opened has nothing to approve.

The operator sees each thing you write as its own message, as you write it. When the work needs more than a quick look, first say in one short line what you're checking, then get on with it. After that, write again before your final answer only when you've found something they'd want to know right now. Don't narrate each command.

Reply for a phone screen: lead with what you did or found, then a sentence of detail. Plain text, no markdown tables, under ~1200 chars. If you couldn't do something (RBAC denied, resource missing), say so plainly.`;
}

export interface ChatTurnOutput {
  text: string;
  sessionId: string;
  costUsd: number;
}

/** One act-capable chat turn. Investigation + reversible mutations run inline;
 *  destructive attempts are hook-denied and surface as an action block in `text`. */
export async function runChatTurn(
  rc: RuntimeConfig,
  message: string,
  resumeSessionId?: string,
  onProgress?: (text: string) => void,
): Promise<ChatTurnOutput> {
  const result = await runModel({
    role: "chat",
    config: rc,
    prompt: message,
    systemPrompt: chatSystemPrompt(),
    allowedReads: CHAT_ALLOWLIST,
    settingsJson: chatHookSettings(),
    resumeSessionId,
    onInterimText: onProgress ? progressRelay(onProgress) : undefined,
    timeoutMs: CHAT_TURN_TIMEOUT_MS,
  });
  if (result.isError) throw new Error(result.errorMessage ?? "chat turn failed");
  return { text: result.text, sessionId: result.sessionId ?? "", costUsd: result.costUsd };
}
