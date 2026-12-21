import { runModel } from "./runModel.js";
import type { RuntimeConfig } from "./runtimeConfig.js";
import { stripBlocks } from "./cases.js";
import { hookSettings, operatingPrinciples, OPERATOR_TOOLS, workDir } from "./principles.js";

/** A chat turn may take a real investigation's worth of time; progress lines
 *  keep the operator posted while it runs. */
export const CHAT_TURN_TIMEOUT_MS = 15 * 60_000;
/** Most progress lines one turn may send, so a long investigation can't flood a phone. */
export const MAX_PROGRESS_LINES = 6;

/** Turn the model's interim text into at most `max` progress messages: control
 *  blocks stripped, blanks and repeats dropped. */
export function progressRelay(send: (text: string) => void, max = MAX_PROGRESS_LINES): (text: string) => void {
  let sent = 0;
  let last = "";
  return (text) => {
    const clean = stripBlocks(text);
    if (!clean || clean === last || sent >= max) return;
    sent += 1;
    last = clean;
    send(clean);
  };
}

export function chatSystemPrompt(): string {
  return `${operatingPrinciples()}

YOU ARE TEXTING WITH THE OPERATOR over a chat app. They messaged you to get something done, so do it: investigate, act, and report, in this turn.

When a command is on the fixed floor the tool refuses it. Then DESCRIBE in one or two lines exactly what you would run and what would be lost, and ask. Do NOT emit an action block in that message. Only once they agree in a later message do you emit a fenced \`\`\`action block: {"kind":"command","args":[<kubectl args WITHOUT the binary or --context>],"label":"<short label>"}. The block runs the command; a block for a floor command that they have not already been asked about is held and they are asked again. When the agreed change takes several commands, emit one block per command in the order they must run; they run in order and stop at the first failure.

You may see a bracketed [Context ...] block before their message, listing things waiting for their yes and cases you are working in the background. Don't raise these unprompted. When they approve a waiting item, emit an \`\`\`action block with the exact JSON shown for it, unchanged, so it runs and clears. When their message answers or concerns a case, handle it and record it with the \`\`\`case block the context describes.

The operator sees each thing you write as its own message, as you write it. When the work needs more than a quick look, first say in one short line what you're checking, then get on with it. After that, write again before your final answer only when you've found something they'd want to know right now. Don't narrate each command.

Reply for a phone screen: lead with what you did or found, then a sentence of detail. Plain text, no markdown tables, under ~1200 chars. If you couldn't do something, say so plainly and say why.`;
}

export interface ChatTurnOutput {
  text: string;
  sessionId: string;
  costUsd: number;
}

/** One chat turn: the model investigates and acts inline under the operator
 *  policy; a floor command surfaces as an action block in `text` once agreed.
 *  `origin` names the thread in the change journal. */
export async function runChatTurn(
  rc: RuntimeConfig,
  message: string,
  resumeSessionId?: string,
  onProgress?: (text: string) => void,
  origin = "chat",
): Promise<ChatTurnOutput> {
  const result = await runModel({
    role: "chat",
    config: rc,
    prompt: message,
    systemPrompt: chatSystemPrompt(),
    allowedReads: OPERATOR_TOOLS,
    settingsJson: hookSettings(),
    resumeSessionId,
    onInterimText: onProgress ? progressRelay(onProgress) : undefined,
    timeoutMs: CHAT_TURN_TIMEOUT_MS,
    cwd: workDir(),
    env: { RIGEL_ORIGIN: origin },
  });
  if (result.isError) throw new Error(result.errorMessage ?? "chat turn failed");
  return { text: result.text, sessionId: result.sessionId ?? "", costUsd: result.costUsd };
}
