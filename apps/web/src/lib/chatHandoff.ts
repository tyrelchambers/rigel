/**
 * Global chat handoff — lets any panel inject a prompt into the always-mounted
 * ChatPane without prop-drilling. A handoff starts a fresh conversation and
 * reveals the pane (via the App-registered reveal hook) before sending, unless
 * the caller passes `newThread: false` to continue the current one.
 */
export interface ChatHandoffOpts {
  /**
   * Start a brand-new chat thread (prior conversation stays saved) + reveal the
   * pane. Defaults to true: an "Ask Rigel" about a resource is a new question,
   * and piling it onto an unrelated thread mixes contexts. Pass false only for
   * input that belongs to the current conversation (e.g. answering its question).
   */
  newThread?: boolean;
  /**
   * With `newThread: false`: keep the visible transcript, but send this turn on a
   * fresh agent session (no resume). For prompts that start their own line of
   * inquiry from inside the pane, like the suggestion chips, so earlier context
   * can't steer the answer while the history stays on screen.
   */
  freshSession?: boolean;
  /**
   * Friendly text to show in the user's chat bubble INSTEAD of the raw `prompt`.
   * The `prompt` is still what's sent to the model — use this when the prompt is
   * a machine directive (e.g. a `/skill-name` slash command) that reads poorly as
   * a message. Falls back to `prompt` when omitted.
   */
  displayText?: string;
}

let handler: ((prompt: string, opts?: ChatHandoffOpts) => void) | null = null;
let reveal: (() => void) | null = null;

export function registerChatHandoff(fn: (prompt: string, opts?: ChatHandoffOpts) => void): void {
  handler = fn;
}

/** App registers this so a new-thread handoff can un-hide a collapsed chat pane. */
export function registerChatReveal(fn: () => void): void {
  reveal = fn;
}

export function handoffToChat(prompt: string, opts?: ChatHandoffOpts): void {
  const resolved: ChatHandoffOpts = { ...opts, newThread: opts?.newThread ?? true };
  if (resolved.newThread) reveal?.();
  handler?.(prompt, resolved);
}
