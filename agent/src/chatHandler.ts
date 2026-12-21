import { parseActions, type SuggestedAction } from "./action.js";

/** Strip closed ```action fences from a reply so the operator sees prose only. */
export function stripActionFences(text: string): string {
  return text.replace(/```action[\s\S]*?```/g, "").replace(/\n{3,}/g, "\n\n").trim();
}

/** Did a guarded run fail or get held? Those outcomes start with a cross or "Can't". */
function failed(outcome: string): boolean {
  const o = outcome.trimStart();
  return o.startsWith("✗") || o.startsWith("Can't");
}

/** Route an act-capable chat reply. The agent emits ```action blocks only once
 *  the operator has confirmed a destructive change (reversible ones it just runs
 *  inline), so a block here means "run it now": each one runs through the guard
 *  in the order written and its outcome is appended. The first failure stops the
 *  rest, since later steps usually depend on earlier ones. A reply with no block
 *  is prose the operator sees as-is. */
export async function routeChatReply(
  text: string,
  execute: (action: SuggestedAction) => Promise<string>,
): Promise<string> {
  const actions = parseActions(text);
  const prose = stripActionFences(text);
  if (actions.length === 0) return prose || "Done.";
  const outcomes: string[] = [];
  for (let i = 0; i < actions.length; i++) {
    const outcome = await execute(actions[i]!);
    outcomes.push(outcome);
    if (failed(outcome) && i < actions.length - 1) {
      const left = actions.length - 1 - i;
      outcomes.push(`Stopped there; ${left} later step${left === 1 ? "" : "s"} not run.`);
      break;
    }
  }
  const report = outcomes.join("\n");
  return prose ? `${prose}\n\n${report}` : report;
}
