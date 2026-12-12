/**
 * ChatPane — the always-visible right-panel chat. Mounted at the app-shell
 * level alongside the routed content column; never a route.
 *
 * Chrome mirrors ChatView.swift:
 *   - Header: "✦ Rigel" left; copy / new-chat / history buttons right.
 *   - Transcript (scrollable, pinned-bottom autoscroll).
 *   - ThinkingPane while streaming.
 *   - PaneComposer with placeholder "Ask Rigel…  (/ for commands, @ to mention a resource)".
 *   - Composer footer: model label ("Opus 4.8 · High") + "</> commands" + send button.
 *
 * Width: resizable via drag on the left edge (280–520px), persisted to
 * localStorage under key "rigel.chatPane.width".
 *
 * The chat engine (state, WS, event loop) is reused wholesale from
 * ChatPanel.tsx — only the outer shell chrome and layout differ.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { FontAwesomeIcon } from "@fortawesome/react-fontawesome";
import {
  faCheck,
  faCopy,
  faPenToSquare,
  faClock,
  faArrowDown,
  faGear,
} from "@awesome.me/kit-6050953220/icons/classic/solid";
import { ConfirmSheet } from "@/components/ConfirmSheet";
import {
  BatchConfirmSheet,
  type BatchConfirmItem,
} from "@/components/BatchConfirmSheet";
import { PurgeSheet } from "@/panels/purge/PurgeSheet";
import type { ActionBlock, ActionResult } from "@/lib/api";
import {
  useAgents,
  useAgentModels,
  useSuggestions,
  executeAction,
  useContexts,
} from "@/lib/api";
import {
  chatFeedback,
  visibleSummary,
  batchFeedback,
  type BatchRun,
} from "@/panels/chat/workloadResultReport";
import { SuggestedPromptsRow } from "@/panels/chat/SuggestedPromptsRow";
import { stripActionBlocks, type SuggestedAction } from "@/lib/actionBlocks";
import {
  onChatEvent,
  sendChat,
  interruptChat,
  subscribe,
  unsubscribe,
} from "@/lib/ws";
import {
  registerChatHandoff,
  handoffToChat,
  type ChatHandoffOpts,
} from "@/lib/chatHandoff";
import { useCommand } from "@/lib/shortcuts/useCommand";
import { useCopyToClipboard } from "@/lib/useCopyToClipboard";
import { useCluster } from "@/store/cluster";
import { MessageBubble } from "@/panels/chat/MessageBubble";
import { ThinkingPane } from "@/panels/chat/ThinkingPane";
import {
  loadModelConfigs,
  saveModelConfig,
  resolveModelConfig,
  type ModelConfig,
  type ModelConfigMap,
} from "@/panels/chat/composerModel";
import {
  loadScope,
  saveScope,
  scopeToWire,
  type ScopeSelection,
} from "@/panels/chat/composerScope";
import { CHAT_COMMANDS, commandDisplay } from "@/panels/chat/chatCommands";
import { buildMentions } from "@/panels/chat/mentions";
import { PaneComposer } from "./PaneComposer";
import { ChatPaneEmptyState } from "./ChatPaneEmptyState";
import {
  loadPaneWidth,
  savePaneWidth,
  MIN_WIDTH,
  MAX_WIDTH,
} from "./chatPaneWidth";
import {
  loadMostRecent,
  loadSessions,
  upsertSession,
  deleteSession,
  deriveTitle,
  type ChatHistoryEntry,
} from "@/panels/chat/chatHistory";
import { ChatHistorySheet } from "@/panels/chat/ChatHistorySheet";
import {
  appendTextDelta,
  appendToolActivity,
  applyToolResult,
  stampThinking,
  makeMessage,
  newId,
  elapsedSeconds,
  transcript,
  shortSessionId,
  toActionBlock,
  isBatchable,
} from "@/panels/chat/chatLogic";
import type { ChatEvent, ChatMessage } from "@/panels/chat/types";
import { RigelMark } from "@/components/RigelMark";
import { MessageScroller } from "@shadcn/react/message-scroller";

// ── ChatPane ──────────────────────────────────────────────────────────────────

/** Shown when a turn ends with nothing after the user's message. */
export const EMPTY_TURN_NOTICE =
  "⚠︎ The assistant finished without replying. Try again, or start a new chat if it keeps happening.";

/**
 * A turn that ends (`done`) with no reply, tool call or note after the user's
 * message used to leave the pane looking like it ignored the send. Say so.
 */
function withEmptyTurnNotice(messages: ChatMessage[]): ChatMessage[] {
  const last = messages[messages.length - 1];
  if (!last || last.role !== "user") return messages;
  return [...messages, makeMessage("system", EMPTY_TURN_NOTICE)];
}

/**
 * Optional external send handle — Overview "Investigate cluster" and similar
 * call this to inject a message into the pane.
 */
export interface ChatPaneHandle {
  send: (prompt: string, opts?: ChatHandoffOpts) => void;
}

interface ChatPaneProps {
  /** Ref exposed so other panels can inject messages. */
  handleRef?: React.MutableRefObject<ChatPaneHandle | null>;
}

export default function ChatPane({ handleRef }: ChatPaneProps) {
  const navigate = useNavigate();

  // ── Width / resize state ──────────────────────────────────────────────────
  const [paneWidth, setPaneWidth] = useState<number>(() => loadPaneWidth());
  const resizingRef = useRef(false);
  const startXRef = useRef(0);
  const startWidthRef = useRef(0);

  function handleResizeMouseDown(e: React.MouseEvent) {
    resizingRef.current = true;
    startXRef.current = e.clientX;
    startWidthRef.current = paneWidth;
    e.preventDefault();
  }

  useEffect(() => {
    function onMouseMove(e: MouseEvent) {
      if (!resizingRef.current) return;
      // Dragging left edge: moving LEFT increases width, moving RIGHT decreases.
      const delta = startXRef.current - e.clientX;
      const next = Math.min(
        MAX_WIDTH,
        Math.max(MIN_WIDTH, startWidthRef.current + delta),
      );
      setPaneWidth(next);
    }
    function onMouseUp() {
      if (resizingRef.current) {
        resizingRef.current = false;
        setPaneWidth((w) => {
          savePaneWidth(w);
          return w;
        });
      }
    }
    window.addEventListener("mousemove", onMouseMove);
    window.addEventListener("mouseup", onMouseUp);
    return () => {
      window.removeEventListener("mousemove", onMouseMove);
      window.removeEventListener("mouseup", onMouseUp);
    };
  }, []);

  // ── Chat state (mirrors ChatPanel.tsx) ────────────────────────────────────
  // Restore the most recent conversation from localStorage on first render so a
  // page refresh keeps the transcript. Read once into a ref to keep the lazy
  // initializers consistent.
  const bootRef = useRef<ChatHistoryEntry | null | undefined>(undefined);
  if (bootRef.current === undefined) bootRef.current = loadMostRecent();
  const boot = bootRef.current;

  const [messages, setMessages] = useState<ChatMessage[]>(boot?.messages ?? []);
  const [inputText, setInputText] = useState("");
  const [isStreaming, setIsStreaming] = useState(false);
  // Session ids are PER AGENT within a thread: every backend (claude/codex/gemini/
  // opencode) issues session ids from its OWN store, so switching agent mid-thread
  // must NOT hand the new agent the previous agent's id — that's the "Session not
  // found" error. Keyed by agentId (same per-agent pattern as modelConfigs); the
  // active agent's id is derived into `sessionId` once activeAgentId is known below.
  const [sessionByAgent, setSessionByAgent] = useState<Record<string, string>>(
    boot?.sessionByAgent ?? {},
  );
  // Stable id for the active conversation (used as the history-entry key).
  const [conversationId, setConversationId] = useState<string>(
    boot?.id ?? newId(),
  );
  const createdAtRef = useRef<number>(boot?.createdAt ?? Date.now());

  // Chat history modal.
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyEntries, setHistoryEntries] = useState<ChatHistoryEntry[]>([]);
  const [liveThinking, setLiveThinking] = useState("");
  const [turnStartedAt, setTurnStartedAt] = useState<Date | null>(null);
  const [usageLimit, setUsageLimit] = useState<string | null>(null);
  const [autoFocusComposer, setAutoFocusComposer] = useState(false);

  const connected = useCluster((s) => s.connected);
  const resources = useCluster((s) => s.resources);
  const namespaceFilter = useCluster((s) => s.namespaceFilter);

  // Subscribe to deployments (all namespaces) so we can read the agent's
  // install namespace without pulling in the full useAssistant hook.
  useEffect(() => {
    subscribe("deployments", "*");
    return () => unsubscribe("deployments", "*");
  }, []);
  const agentNamespace = useCluster((s) => {
    const deps = (s.resources["deployments"] ?? {}) as Record<
      string,
      { metadata?: { name?: string; namespace?: string } }
    >;
    const agent = Object.values(deps).find(
      (d) => d.metadata?.name === "rigel-assistant",
    );
    return agent?.metadata?.namespace ?? "default";
  });

  // Model/effort selection is PER AGENT (persisted): a map keyed by agentId. The
  // composer reflects the ACTIVE agent's selection, resolved against that agent's
  // currently-advertised models/efforts (useAgentModels below). @-mention
  // candidates come from the store.
  const [modelConfigs, setModelConfigs] = useState<ModelConfigMap>(() =>
    loadModelConfigs(),
  );

  // Cluster-scope selection (persisted) — which contexts the agent may read from.
  const [scopeConfig, setScopeConfig] = useState<ScopeSelection>(() =>
    loadScope(),
  );
  const scopeConfigRef = useRef(scopeConfig);
  useEffect(() => {
    scopeConfigRef.current = scopeConfig;
    saveScope(scopeConfig);
  }, [scopeConfig]);
  const { data: contexts } = useContexts();
  const contextNames = useMemo(
    () => (contexts ?? []).map((c) => c.name),
    [contexts],
  );
  const mentionCandidates = useMemo(
    () => buildMentions(resources),
    [resources],
  );

  const composerRef = useRef<HTMLTextAreaElement>(null);

  // Chat enablement follows the ACTIVE agent's connection (not a Claude-only
  // token check): the composer is enabled iff the active agent is connected.
  // This drives the "not configured" empty-state below and disables the composer
  // otherwise. While the agents query is still loading (data undefined) treat as
  // not-configured (disabled) — brief and safe, and avoids enabling a composer
  // for an agent that may turn out to be disconnected.
  const agents = useAgents();
  const activeAgentId = agents.data?.activeAgentId;
  const activeAgent = agents.data?.agents.find((a) => a.id === activeAgentId);
  const notConfigured = activeAgent?.connection !== "connected";

  // The ACTIVE agent's session id (from the per-agent map). Every send site reads
  // this, so switching agent automatically sends that agent's id — or none if it
  // has no session yet (a fresh session on the new backend), never a foreign one.
  const sessionId = activeAgentId
    ? (sessionByAgent[activeAgentId] ?? null)
    : null;
  // Mirror sessionId + the active agent id into refs so the once-registered chat
  // event handler and the handoff/action closures read the CURRENT values.
  const sessionIdRef = useRef<string | null>(sessionId);
  sessionIdRef.current = sessionId;
  const activeAgentIdRef = useRef<string | undefined>(activeAgentId);
  activeAgentIdRef.current = activeAgentId;

  // Snapshot of everything a save needs, refreshed every render so the
  // once-registered flush listener below reads current values (no stale closure).
  const saveSnapshotRef = useRef({ messages, conversationId, sessionId, sessionByAgent });
  saveSnapshotRef.current = { messages, conversationId, sessionId, sessionByAgent };

  const persistSession = useCallback(() => {
    const s = saveSnapshotRef.current;
    if (s.messages.length === 0) return;
    upsertSession({
      id: s.conversationId,
      title: deriveTitle(s.messages),
      createdAt: createdAtRef.current,
      updatedAt: Date.now(),
      sessionId: s.sessionId,
      sessionByAgent: s.sessionByAgent,
      messages: s.messages,
    });
  }, []);

  // Persist the active conversation. On a settled turn (or mount) write
  // immediately; mid-stream, debounce to ~1s so a close/crash loses at most a
  // second of streamed text rather than the whole in-flight turn.
  useEffect(() => {
    if (messages.length === 0) return;
    if (!isStreaming) {
      persistSession();
      return;
    }
    const t = setTimeout(persistSession, 1000);
    return () => clearTimeout(t);
  }, [messages, isStreaming, sessionId, sessionByAgent, conversationId, persistSession]);

  // Flush synchronously when the window is hidden or torn down (app close,
  // reload), so the current turn survives even mid-stream. localStorage writes
  // are synchronous, so this completes before the renderer goes away.
  useEffect(() => {
    const onHide = () => {
      if (document.visibilityState === "hidden") persistSession();
    };
    window.addEventListener("pagehide", persistSession);
    document.addEventListener("visibilitychange", onHide);
    return () => {
      window.removeEventListener("pagehide", persistSession);
      document.removeEventListener("visibilitychange", onHide);
    };
  }, [persistSession]);

  // The active agent's selectable models/efforts (drives the agent-aware picker).
  const { data: agentModels } = useAgentModels(activeAgentId);
  const models = useMemo(() => agentModels?.models ?? [], [agentModels]);
  const efforts = useMemo(() => agentModels?.efforts ?? [], [agentModels]);

  // The active agent's resolved selection: stored choice when still valid, else a
  // sensible default from the agent's list. Null while models are still unknown.
  const modelConfig = useMemo(
    () =>
      resolveModelConfig(
        activeAgentId,
        activeAgentId ? modelConfigs[activeAgentId] : undefined,
        models,
        efforts,
      ),
    [activeAgentId, modelConfigs, models, efforts],
  );
  // Persist + apply a new selection for the ACTIVE agent.
  const setModelConfig = useCallback(
    (c: ModelConfig) => {
      if (!activeAgentId) return;
      saveModelConfig(activeAgentId, c);
      setModelConfigs((prev) => ({ ...prev, [activeAgentId]: c }));
    },
    [activeAgentId],
  );
  // Mirror the resolved active config into a ref so the once-registered handoff
  // closure + action/batch callbacks send the CURRENT agent's selection.
  const modelConfigRef = useRef<ModelConfig | null>(modelConfig);
  modelConfigRef.current = modelConfig;

  // Cluster-aware suggestion chips above the composer.
  const { data: suggestions } = useSuggestions();
  const liveThinkingRef = useRef("");
  const turnStartedAtRef = useRef<Date | null>(null);

  // Begin a fresh conversation. The previous one stays saved (autosave keyed by
  // conversationId). Shared by the New-chat button and the new-thread handoff.
  const resetConversation = useCallback(() => {
    setConversationId(newId());
    createdAtRef.current = Date.now();
    setMessages([]);
    setSessionByAgent({});
    setUsageLimit(null);
    setInputText("");
    setIsStreaming(false);
    setLiveThinking("");
    liveThinkingRef.current = "";
  }, []);

  // ── Expose send handle + global handoff ───────────────────────────────────
  // The handle (for App-level callers) and the global registry (for any panel)
  // share one submit: it appends the user message to the transcript and streams
  // the reply in this always-visible pane — so handoffs never navigate.
  useEffect(() => {
    const submit = (prompt: string, opts?: ChatHandoffOpts) => {
      if (!prompt.trim()) return;
      // The bubble shows the friendly displayText when given; the model still
      // receives the raw prompt (e.g. a /skill-name directive) via sendChat below.
      const shown = opts?.displayText ?? prompt;
      if (opts?.newThread) {
        resetConversation();
        setMessages([makeMessage("user", shown)]);
      } else {
        setMessages((prev) => [...prev, makeMessage("user", shown)]);
      }
      setIsStreaming(true);
      setLiveThinking("");
      liveThinkingRef.current = "";
      const start = new Date();
      setTurnStartedAt(start);
      turnStartedAtRef.current = start;
      sendChat(prompt, {
        ...modelConfigRef.current,
        sessionId: opts?.newThread || opts?.freshSession
          ? undefined
          : (sessionIdRef.current ?? undefined),
        scope: scopeToWire(scopeConfigRef.current),
      });
    };
    if (handleRef) handleRef.current = { send: submit };
    registerChatHandoff(submit);
  }, [handleRef, resetConversation]);

  // ── WebSocket chat event handling ─────────────────────────────────────────
  useEffect(() => {
    const handle = (event: ChatEvent) => {
      switch (event.type) {
        case "thinking":
          liveThinkingRef.current += event.text ?? "";
          setLiveThinking(liveThinkingRef.current);
          break;
        case "text":
          setMessages((prev) => appendTextDelta(prev, event.text ?? ""));
          break;
        case "done": {
          const start = turnStartedAtRef.current;
          const secs = start ? elapsedSeconds(start) : 0;
          const thinking = liveThinkingRef.current;
          setMessages((prev) => withEmptyTurnNotice(stampThinking(prev, thinking, secs)));
          setIsStreaming(false);
          setLiveThinking("");
          liveThinkingRef.current = "";
          setUsageLimit(null);
          break;
        }
        case "error":
          setMessages((prev) => [
            ...prev,
            makeMessage(
              "system",
              `⚠︎ ${event.text ?? "The session ended unexpectedly."}`,
            ),
          ]);
          setIsStreaming(false);
          setLiveThinking("");
          liveThinkingRef.current = "";
          setAutoFocusComposer(true);
          break;
        case "session": {
          // Store under the agent that produced this turn (per-agent session map),
          // so a later switch back to it resumes here and a switch away won't reuse it.
          const aid = activeAgentIdRef.current;
          if (aid)
            setSessionByAgent((prev) => ({ ...prev, [aid]: event.sessionId }));
          break;
        }
        case "usageLimit":
          setUsageLimit(event.text ?? "Claude usage limit reached.");
          setMessages((prev) => [
            ...prev,
            makeMessage(
              "system",
              `⚠︎ ${event.text ?? "Claude usage limit reached."}`,
            ),
          ]);
          setIsStreaming(false);
          break;
        case "sessionEnded":
          setMessages((prev) => [
            ...prev,
            makeMessage(
              "system",
              event.text ??
                "⚠︎ Claude subprocess is no longer running. Message not sent.",
            ),
          ]);
          setIsStreaming(false);
          {
            const aid = activeAgentIdRef.current;
            if (aid)
              setSessionByAgent((prev) => {
                const next = { ...prev };
                delete next[aid];
                return next;
              });
          }
          setAutoFocusComposer(true);
          break;
        case "tool":
          setMessages((prev) => appendToolActivity(prev, event));
          break;
        case "toolResult":
          setMessages((prev) =>
            applyToolResult(prev, event.toolId, event.isError, event.output),
          );
          break;
      }
    };
    return onChatEvent(handle);
  }, []);

  // Scroll is handled by the MessageScroller below: `autoScroll` follows the
  // live edge while streaming, and each user turn is a `scrollAnchor` so a new
  // question scrolls to the top with its reply growing beneath it.

  useCommand("chat.focusComposer", () => composerRef.current?.focus());

  // ── Auto-focus ────────────────────────────────────────────────────────────
  useEffect(() => {
    if (autoFocusComposer) {
      composerRef.current?.focus();
      setAutoFocusComposer(false);
    }
  }, [autoFocusComposer]);

  // ── Send / interrupt ──────────────────────────────────────────────────────
  function handleSend() {
    const text = inputText.trim();
    // Drop the send entirely when there's no AI token/API key: appending the
    // user bubble would leave a message that never gets a reply.
    if (!text || usageLimit || notConfigured) return;

    // Client-handled slash commands (mirror SlashCommand): these never reach the
    // model. Unknown / arg-bearing commands fall through to Claude as a prompt.
    if (text === "/clear") {
      startNewChat();
      return;
    }
    if (text === "/help" || text === "/?") {
      setInputText("");
      const help =
        "Available commands:\n" +
        CHAT_COMMANDS.map(
          (c) => `- \`${commandDisplay(c)}\` — ${c.description}`,
        ).join("\n");
      setMessages((prev) => [...prev, makeMessage("system", help)]);
      return;
    }

    setMessages((prev) => [...prev, makeMessage("user", text)]);
    setInputText("");
    setIsStreaming(true);
    setLiveThinking("");
    liveThinkingRef.current = "";
    const start = new Date();
    setTurnStartedAt(start);
    turnStartedAtRef.current = start;
    sendChat(text, {
      ...modelConfig,
      sessionId: sessionId ?? undefined,
      scope: scopeToWire(scopeConfig),
    });
  }

  function handleStop() {
    interruptChat();
    setIsStreaming(false);
    setLiveThinking("");
    liveThinkingRef.current = "";
    setMessages((prev) => [
      ...prev,
      makeMessage("system", "⏹ Stopped by user."),
    ]);
  }

  function startNewChat() {
    // The previous conversation stays saved; this just begins a fresh one.
    resetConversation();
    setAutoFocusComposer(true);
  }

  // ── Chat history modal ─────────────────────────────────────────────────────
  function openHistory() {
    setHistoryEntries(loadSessions());
    setHistoryOpen(true);
  }
  function resumeSession(e: ChatHistoryEntry) {
    interruptChat();
    setConversationId(e.id);
    createdAtRef.current = e.createdAt;
    setMessages(e.messages);
    setSessionByAgent(e.sessionByAgent ?? {});
    setUsageLimit(null);
    setInputText("");
    setIsStreaming(false);
    setLiveThinking("");
    liveThinkingRef.current = "";
    setHistoryOpen(false);
  }
  function deleteHistoryEntry(e: ChatHistoryEntry) {
    deleteSession(e.id);
    setHistoryEntries(loadSessions());
    if (e.id === conversationId) startNewChat();
  }

  const { copied: conversationCopied, copy: copyText } = useCopyToClipboard();

  // ── Action blocks → ConfirmSheet / PurgeSheet ─────────────────────────────
  const [pendingAction, setPendingAction] = useState<ActionBlock | null>(null);
  const [purgeTarget, setPurgeTarget] = useState<{
    name: string;
    namespace: string;
  } | null>(null);

  function handleSuggestedAction(action: SuggestedAction) {
    const block = toActionBlock(action);
    if (block.kind === "purge") {
      setPurgeTarget({
        name: block.name ?? block.deployment ?? "",
        namespace: block.namespace ?? "default",
      });
      return;
    }
    setPendingAction(block);
  }

  // Close the loop after a chat-proposed action runs: show a visible ✓/✗ summary
  // AND feed the full result back into the SAME session (no user bubble) so the
  // model knows it ran and can verify/continue. Parity with Swift executeWorkload.
  function handleActionResult(info: {
    action: ActionBlock;
    result: ActionResult;
    commandString: string;
  }) {
    const title = info.action.label ?? "Action";
    setMessages((prev) => [
      ...prev,
      makeMessage("system", visibleSummary(title, info.result)),
    ]);
    setIsStreaming(true);
    setLiveThinking("");
    liveThinkingRef.current = "";
    const start = new Date();
    setTurnStartedAt(start);
    turnStartedAtRef.current = start;
    sendChat(chatFeedback(info.commandString, info.result), {
      ...modelConfigRef.current,
      sessionId: sessionIdRef.current ?? undefined,
      scope: scopeToWire(scopeConfigRef.current),
    });
  }

  // ── Batch actions → BatchConfirmSheet → sequential execute ────────────────
  const [pendingBatch, setPendingBatch] = useState<ActionBlock[] | null>(null);

  function handleRunBatch(suggestions: SuggestedAction[]) {
    // Non-batchable actions (purge, applyManifest, proposeRepoFix, a sudo
    // sshCommand) are already excluded in the list UI; filter defensively.
    const blocks = suggestions.filter(isBatchable).map(toActionBlock);
    if (blocks.length === 0) return;
    setPendingBatch(blocks);
  }

  // Run the confirmed batch sequentially, stopping at the first failure. Each
  // action shows a ▶︎ preview then a ✓/✗ summary; one combined result is fed
  // back into the session (parity with Swift executeBatch / batchFeedback).
  async function executeBatch(items: BatchConfirmItem[]) {
    setPendingBatch(null);
    setIsStreaming(true);
    setLiveThinking("");
    liveThinkingRef.current = "";
    const start = new Date();
    setTurnStartedAt(start);
    turnStartedAtRef.current = start;

    const ran: BatchRun[] = [];
    let failedAt = -1;
    for (let i = 0; i < items.length; i++) {
      const { action, commandString } = items[i]!;
      setMessages((prev) => [
        ...prev,
        makeMessage("system", `▶︎ ${commandString}`),
      ]);
      let result: ActionResult;
      try {
        const resp = await executeAction(action);
        result =
          "code" in resp
            ? resp
            : { code: 1, stdout: "", stderr: "unexpected response" };
      } catch (e) {
        result = {
          code: 1,
          stdout: "",
          stderr: e instanceof Error ? e.message : String(e),
        };
      }
      setMessages((prev) => [
        ...prev,
        makeMessage("system", visibleSummary(action.label ?? "Action", result)),
      ]);
      ran.push({ commandString, result });
      if (result.code !== 0) {
        failedAt = i;
        break;
      }
    }
    const skipped =
      failedAt >= 0
        ? items.slice(failedAt + 1).map((it) => it.commandString)
        : [];
    sendChat(batchFeedback(ran, skipped), {
      ...modelConfigRef.current,
      sessionId: sessionIdRef.current ?? undefined,
      scope: scopeToWire(scopeConfigRef.current),
    });
  }

  const shortId = shortSessionId(sessionId);
  // Show the working indicator whenever a turn is in flight — for EVERY agent, and
  // from the moment we send (before any thinking/text arrives), so there's always a
  // visible "the AI is working" signal. The reasoning body inside only expands once
  // thinking text has actually arrived (Claude/Codex/OpenCode reasoning events).
  const showThinkingPane = isStreaming;

  return (
    <>
      {/* Drag handle — 6px zone on the left edge of the pane */}
      <div
        onMouseDown={handleResizeMouseDown}
        style={{
          position: "absolute",
          left: 0,
          top: 0,
          bottom: 0,
          width: 6,
          cursor: "col-resize",
          zIndex: 10,
          background: "transparent",
        }}
        title="Drag to resize chat pane"
        aria-hidden
      />

      <div
        style={{
          width: paneWidth,
          minWidth: paneWidth,
          maxWidth: paneWidth,
          height: "100%",
          display: "flex",
          flexDirection: "column",
          background: "var(--surface-elevated)",
          borderLeft: "1px solid #26272B",
          flexShrink: 0,
          position: "relative",
          overflow: "hidden",
        }}
      >
        {/* ── Header ──────────────────────────────────────────────────────── */}
        <header
          style={{
            display: "flex",
            alignItems: "center",
            gap: 6,
            padding: "10px 14px",
            borderBottom: "1px solid #26272B",
            flexShrink: 0,
          }}
        >
          <span
            style={{
              color: "var(--accent-primary)",
              display: "flex",
              flexShrink: 0,
            }}
          >
            <RigelMark size={18} />
          </span>
          <span
            className="text-xs"
            style={{
              fontWeight: 600,
              color: "var(--fg-primary)",
              whiteSpace: "nowrap",
            }}
          >
            Rigel assistant
          </span>

          <div style={{ flex: 1 }} />

          {/* Copy conversation */}
          <button
            onClick={() => copyText(transcript(messages, stripActionBlocks))}
            disabled={messages.length === 0}
            title={conversationCopied ? "Copied" : "Copy conversation"}
            style={headerBtnStyle}
            aria-label={conversationCopied ? "Copied" : "Copy conversation"}
          >
            <FontAwesomeIcon icon={conversationCopied ? faCheck : faCopy} className="size-[11px]" />
          </button>

          {/* New chat */}
          <button
            onClick={startNewChat}
            title="New chat"
            style={headerBtnStyle}
            aria-label="New chat"
          >
            <FontAwesomeIcon
              icon={faPenToSquare}
              className="size-[11px]"
              style={{ color: "var(--accent-primary)" }}
            />
          </button>

          {/* Chat history */}
          <button
            onClick={openHistory}
            title="Chat history"
            style={headerBtnStyle}
            aria-label="Chat history"
          >
            <FontAwesomeIcon icon={faClock} className="size-[11px]" />
          </button>

          {/* Assistant settings */}
          <button
            onClick={() => navigate("/settings?tab=agents")}
            title="Assistant settings"
            style={headerBtnStyle}
            aria-label="Assistant settings"
          >
            <FontAwesomeIcon icon={faGear} className="size-[11px]" />
          </button>

          {shortId && (
            <span
              className="text-3xs"
              style={{
                marginLeft: 4,
                fontFamily: "ui-monospace, monospace",
                color: "var(--fg-tertiary)",
                background: "var(--surface-sunken)",
                padding: "2px 6px",
                borderRadius: 4,
              }}
            >
              {shortId}
            </span>
          )}
        </header>

        {/* ── Message list (MessageScroller: sticks to bottom while streaming) ── */}
        <MessageScroller.Provider autoScroll defaultScrollPosition="end">
          <MessageScroller.Root className="relative min-h-0 flex-1 overflow-hidden">
            <MessageScroller.Viewport className="h-full overflow-x-hidden overflow-y-auto px-3.5 pt-3.5">
              <MessageScroller.Content className="flex flex-col gap-2.5 pb-3.5">
                <ChatPaneEmptyState
                  show={notConfigured && messages.length === 0}
                />
                {messages.map((m) => (
                  <MessageScroller.Item
                    key={m.id}
                    messageId={m.id}
                    scrollAnchor={m.role === "user"}
                  >
                    <MessageBubble
                      message={m}
                      onAction={handleSuggestedAction}
                      onRunBatch={handleRunBatch}
                      onAnswer={(value) => handoffToChat(value, { newThread: false })}
                      agentNamespace={agentNamespace}
                    />
                  </MessageScroller.Item>
                ))}
              </MessageScroller.Content>
            </MessageScroller.Viewport>

            <MessageScroller.Button
              aria-label="Jump to newest"
              className="absolute bottom-3 left-1/2 flex size-7 -translate-x-1/2 items-center justify-center rounded-full border border-border bg-popover text-popover-foreground shadow-md transition-opacity hover:bg-accent data-[active=false]:pointer-events-none data-[active=false]:opacity-0 data-[active=true]:opacity-100"
            >
              <FontAwesomeIcon icon={faArrowDown} className="size-4" />
            </MessageScroller.Button>
          </MessageScroller.Root>
        </MessageScroller.Provider>

        {/* ── Thinking pane ────────────────────────────────────────────────── */}
        {showThinkingPane && (
          <ThinkingPane
            liveThinking={liveThinking}
            turnStartedAt={turnStartedAt}
          />
        )}

        {/* ── Suggestion chips (cluster-aware) ─────────────────────────────── */}
        {!isStreaming && (
          <SuggestedPromptsRow
            prompts={suggestions ?? []}
            onTap={(p) => handoffToChat(p.prompt, { newThread: false, freshSession: true })}
          />
        )}

        <PaneComposer
          ref={composerRef}
          value={inputText}
          onChange={setInputText}
          onSend={handleSend}
          onStop={handleStop}
          isStreaming={isStreaming}
          disabled={!connected || !!usageLimit || notConfigured}
          notConfigured={notConfigured}
          agentId={activeAgentId}
          models={models}
          efforts={efforts}
          modelConfig={modelConfig}
          onModelConfig={setModelConfig}
          mentionCandidates={mentionCandidates}
          scopeConfig={scopeConfig}
          onScopeConfig={setScopeConfig}
          contextNames={contextNames}
          resources={resources}
          namespaceFilter={namespaceFilter}
        />

        <ConfirmSheet
          action={pendingAction}
          open={!!pendingAction}
          onClose={() => setPendingAction(null)}
          onPurge={(name, namespace) =>
            setPurgeTarget({ name: name ?? "", namespace })
          }
          fromChat
          onResult={handleActionResult}
        />

        <BatchConfirmSheet
          actions={pendingBatch ?? []}
          open={!!pendingBatch}
          onClose={() => setPendingBatch(null)}
          onConfirm={executeBatch}
        />

        <PurgeSheet
          target={purgeTarget}
          open={purgeTarget !== null}
          onClose={() => setPurgeTarget(null)}
        />

        <ChatHistorySheet
          open={historyOpen}
          entries={historyEntries}
          onResume={resumeSession}
          onDelete={deleteHistoryEntry}
          onClose={() => setHistoryOpen(false)}
        />
      </div>
    </>
  );
}

// ── Header button style ───────────────────────────────────────────────────────

const headerBtnStyle: React.CSSProperties = {
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
  width: 22,
  height: 22,
  borderRadius: 4,
  background: "var(--surface-sunken)",
  border: "none",
  cursor: "pointer",
  color: "var(--fg-secondary)",
  flexShrink: 0,
};
