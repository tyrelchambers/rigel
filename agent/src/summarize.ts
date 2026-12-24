import { runModel } from "./runModel.js";
import { greeting } from "./notifyVoice.js";
import type { RuntimeConfig } from "./runtimeConfig.js";
import { OPERATOR_VOICE } from "./voice.js";

const SYSTEM_PROMPT = `You are Rigel, the operator's assistant for their Kubernetes cluster. Rewrite the updates you are given as one short text message to them, grouping related ones.

${OPERATOR_VOICE}

Never claim something is fixed unless an update says so.`;

export function plainUpdate(lines: string[]): string {
  return `${greeting(lines)}\n${lines.join("\n")}`;
}

export async function composeUpdate(rc: RuntimeConfig, lines: string[]): Promise<string> {
  try {
    const result = await runModel({
      config: rc, systemPrompt: SYSTEM_PROMPT, timeoutMs: 45_000,
      prompt: `Updates:\n${lines.join("\n")}\n\nWrite the message.`,
    });
    const text = result.isError ? "" : result.text.trim();
    return text.length > 0 ? text : plainUpdate(lines);
  } catch {
    return plainUpdate(lines);
  }
}
