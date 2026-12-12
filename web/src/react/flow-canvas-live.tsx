import { useEffect, useRef, useState, useSyncExternalStore, type SyntheticEvent } from "react";
import type { Row } from "../core/api";
import type { App } from "../core/app";
import { paneId, type Input } from "../core/app-types";
import { poll } from "../core/background";
import { agentInput, outgoing, sendKeyOf, sends, type AgentInput } from "../core/composer";
import { isComposing } from "../core/focus";
import type { CanvasNode } from "../core/flow-canvas";
import {
  agentSignature,
  isAgentWorking,
  readOnlyMessage,
  rowTextPreview,
  sessionTargetMeta,
} from "../core/flow-canvas-session";
import { sessionAgents } from "../core/flow-machine";
import { hasPendingImage } from "../core/images";
import { toSend, type CommandList } from "../core/slash";
import { cn } from "../lib/utils";
import { ChatBanner } from "./chat-input";
import { focusRing } from "./flow-rows";
import { PromptCard } from "./prompt-card";

const TAIL_ROWS = 4;
const WORKING_REFETCH_MS = 3000;
const MAX_POLL_FAILURES = 3;

type CachedRows = { key: string; rows: Row[]; failed: boolean };

function useLiveRows(
  app: App,
  sessionId: string | null | undefined,
  agent: string,
  offline: boolean,
): { rows: Row[]; failed: boolean; retry: () => void } {
  const targetKey = sessionId ? `${sessionId}:${agent}` : "";
  const [cached, setCached] = useState<CachedRows>({ key: "", rows: [], failed: false });
  const [retryTick, setRetryTick] = useState(0);
  const sig = useSyncExternalStore(
    app.subscribe,
    () => agentSignature(app.state.snapshot, sessionId, agent),
  );
  const working = useSyncExternalStore(
    app.subscribe,
    () => isAgentWorking(app.state.snapshot, sessionId, agent),
  );

  useEffect(() => {
    if (!sessionId || offline) return;
    let alive = true;
    let failures = 0;

    // Errors update cached.failed for the inline Retry alert; stop polling after MAX_POLL_FAILURES consecutive errors.
    const load = () => app.api.rows(sessionId, agent, TAIL_ROWS).then(
      (page) => {
        failures = 0;
        if (alive) setCached({ key: targetKey, rows: page.rows, failed: false });
      },
      () => {
        failures += 1;
        if (alive) setCached((prev) => ({ key: targetKey, rows: prev.key === targetKey ? prev.rows : [], failed: true }));
      },
    );

    if (!working) {
      void load();
      return () => { alive = false; };
    }

    const stop = poll(load, WORKING_REFETCH_MS, () => document.hidden || failures >= MAX_POLL_FAILURES);
    return () => {
      alive = false;
      stop();
    };
  }, [app, sessionId, agent, targetKey, sig, working, offline, retryTick]);

  const current = cached.key === targetKey ? cached : { rows: [], failed: false };
  return { rows: current.rows, failed: current.failed, retry: () => setRetryTick((n) => n + 1) };
}

async function sendPreparedDraft(
  app: App,
  chatId: string,
  draft: string,
  provider: string | null,
  commands: CommandList | null,
  setCommands: (next: CommandList | null) => void,
  setDraft: (next: string) => void,
): Promise<void> {
  const picks = app.composing.draftPicks(chatId);
  const out = await toSend(draft, provider, commands, () => app.composing.menuCommands(chatId), picks);
  if (out.list !== commands) {
    setCommands(out.list);
    if (app.composing.draft(chatId) !== draft) {
      app.notice("Not sent, because the draft changed while pi listed its skills. Send again.");
      return;
    }
  }

  if (out.text !== draft && !picks.length) {
    setDraft(out.text);
    app.composing.editDraft(chatId, out.text);
  }

  // AppComposer.send catches server errors via act() and surfaces them in inputState.banner.
  await app.composing.send(chatId, out.text, picks.length ? draft : out.text);
}

// Compact canvas composer without slash menus, attachments, or run chips; shares app.composing, pending-image guard, and Pi skill prep with ComposerBox.
function LiveComposer({
  app,
  chatId,
  provider,
  draftRev,
  placeholder,
  targetLabel,
  offline,
  blocked,
  disabledReason,
}: {
  app: App;
  chatId: string;
  provider: string | null;
  draftRev: number;
  placeholder: string;
  targetLabel: string;
  offline: boolean;
  blocked: boolean;
  disabledReason: string | null;
}) {
  const sendKey = useSyncExternalStore(app.subscribe, () => sendKeyOf(app.state.tree?.prefs));
  const [draft, setDraft] = useState(() => app.composing.draft(chatId));
  const [sending, setSending] = useState(false);
  const [commands, setCommands] = useState<CommandList | null>(null);
  const loadingSkills = useRef(false);

  // Resync draft on external clears/sends/image-upload finishes without remounting the textarea so keyboard focus stays in place.
  useEffect(() => {
    setDraft(app.composing.draft(chatId));
  }, [app, chatId, draftRev]);

  const locked = offline || blocked || sending || Boolean(disabledReason);
  const canSend = !locked && !hasPendingImage(draft) && outgoing(draft) !== null;

  const submit = async (e: SyntheticEvent) => {
    e.preventDefault();
    if (!canSend || loadingSkills.current) return;

    loadingSkills.current = true;
    setSending(true);
    try {
      await sendPreparedDraft(app, chatId, draft, provider, commands, setCommands, setDraft);
    } finally {
      loadingSkills.current = false;
      setSending(false);
    }
  };

  return (
    <form
      onSubmit={(e) => {
        // AppComposer.send handles request errors inside act() and updates inputState.banner.
        void submit(e);
      }}
      onPointerDown={(e) => e.stopPropagation()}
      className="flex flex-col gap-1.5 rounded-lg border border-menu-border bg-background p-2 focus-within:ring-1 focus-within:ring-ring"
    >
      <textarea
        rows={2}
        value={draft}
        aria-label={targetLabel}
        placeholder={offline ? "Offline · draft preserved until reconnected" : blocked ? "Composer locked while waiting for answer…" : placeholder}
        disabled={offline}
        onChange={(e) => {
          setDraft(e.target.value);
          app.composing.setDraft(chatId, e.target.value);
        }}
        onKeyDown={(e) => {
          e.stopPropagation();
          if (isComposing(e.nativeEvent)) return;
          if (e.key === "Enter" && sends(e, sendKey) && canSend) {
            e.preventDefault();
            // AppComposer.send handles request errors inside act() and updates inputState.banner.
            void submit(e);
          }
        }}
        className="w-full resize-none bg-transparent text-xs leading-snug text-foreground placeholder:text-muted-foreground focus:outline-none disabled:opacity-60 pointer-coarse:text-[16px]"
      />

      <div className="flex items-center gap-2">
        <span className="min-w-0 flex-1 truncate font-mono text-xs text-muted-foreground">
          {offline ? "Draft preserved · offline" : blocked ? "Draft kept · resolve wait first" : disabledReason ?? targetLabel}
        </span>

        <button
          type="submit"
          disabled={!canSend}
          data-testid="canvas-send"
          className={cn(
            "flex h-7 min-w-14 shrink-0 items-center justify-center rounded-md px-3 text-xs font-semibold transition-colors",
            focusRing,
            canSend
              ? "bg-brand text-brand-foreground hover:bg-brand-hover"
              : "bg-brand-disabled text-disabled-foreground",
          )}>
          {sending ? "…" : "Send"}
        </button>
      </div>
    </form>
  );
}

function SessionTailList({
  rows,
  failed,
  offline,
  fallback,
  onRetry,
}: {
  rows: readonly Row[];
  failed: boolean;
  offline: boolean;
  fallback: string;
  onRetry: () => void;
}) {
  return (
    <div onWheel={(e) => e.stopPropagation()} onPointerDown={(e) => e.stopPropagation()}
      className="flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto overscroll-contain pr-0.5">
      {failed && (
        <div role="alert" className="flex items-center gap-2 rounded-md border border-failed/40 bg-failed/10 px-2.5 py-2 text-xs text-failed">
          <span className="min-w-0 flex-1">
            {rows.length > 0 ? "Could not refresh transcript. Showing last rows." : "Could not load session transcript."}
          </span>
          <button type="button" disabled={offline} onClick={onRetry}
            className={cn("shrink-0 rounded border border-failed/50 px-1.5 py-0.5 font-medium hover:bg-failed/15 disabled:opacity-50", focusRing)}>
            Retry
          </button>
        </div>
      )}

      {rows.length === 0 ? (
        !failed && (
          <p className="rounded-md border border-border bg-background px-2.5 py-2 font-mono text-xs text-muted-foreground">
            {fallback}
          </p>
        )
      ) : (
        rows.map((row) => (
          <div key={row.id} className={cn(
            "rounded-md border px-2 py-1.5 text-xs leading-snug break-words",
            row.kind === "user"
              ? "border-menu-border bg-selected text-foreground"
              : row.kind === "toolUse" || row.kind === "shell"
                ? "border-border bg-background font-mono text-muted-foreground"
                : "border-border bg-background text-foreground",
          )}>
            {rowTextPreview(row)}
          </div>
        ))
      )}
    </div>
  );
}

function LivePromptBlock({
  app,
  chatId,
  agent,
  inputState,
  offline,
  isFocused,
}: {
  app: App;
  chatId: string;
  agent: AgentInput;
  inputState: Input;
  offline: boolean;
  isFocused: boolean;
}) {
  if (!agent.prompt) return null;

  return (
    <div onPointerDown={(e) => e.stopPropagation()}
      onKeyDownCapture={(e) => {
        if (offline) {
          e.preventDefault();
          e.stopPropagation();
        }
      }}
      onKeyDown={(e) => e.stopPropagation()}
      className={cn("max-h-[220px] overflow-y-auto overscroll-contain rounded-lg", isFocused && "ring-2 ring-waiting")}>
      {offline && (
        <p role="status" className="mb-1 font-mono text-xs text-muted-foreground">
          Offline · prompt actions paused until reconnected.
        </p>
      )}
      <fieldset disabled={offline} className={cn("min-w-0", offline && "opacity-75")}>
        <PromptCard app={app} sessionId={chatId} who={agent.who} prompt={agent.prompt} state={inputState} />
      </fieldset>
    </div>
  );
}

export function LiveSessionBody({
  app,
  node,
  offline,
  isFocused,
  onFocusNode,
}: {
  app: App;
  node: CanvasNode;
  offline: boolean;
  isFocused: boolean;
  onFocusNode: () => void;
}) {
  const sessionId = node.sessionId ?? null;
  const agentName = node.agentId ?? "chair";
  const tail = useLiveRows(app, sessionId, agentName, offline);

  const chatId = sessionId ? (agentName === "chair" ? sessionId : paneId(sessionId, agentName)) : "";
  const inputState = useSyncExternalStore(app.subscribe, () => app.composing.input(chatId));
  const snapshot = useSyncExternalStore(app.subscribe, () => app.state.snapshot);

  useEffect(() => {
    if (sessionId && agentName !== "chair") app.reading.childChat(sessionId, agentName);
  }, [app, sessionId, agentName]);

  if (!sessionId) {
    return (
      <div className="flex flex-1 flex-col justify-between gap-2 text-xs text-muted-foreground">
        <p className="rounded-md border border-border bg-background p-2">
          {node.detail ?? "No active Swarm session attached yet."}
        </p>
      </div>
    );
  }

  const { session, agents } = sessionAgents(snapshot, sessionId);
  const agent = agentInput(session, agents, agentName === "chair" ? null : agentName);
  const { targetLabel, placeholder } = sessionTargetMeta(node, sessionId, agentName);
  const readOnlyReason = readOnlyMessage(node, agent.unreachable, agent.disabled);

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2" onFocusCapture={onFocusNode}>
      {node.workspace && (
        <div className="flex items-center gap-2 text-xs">
          <span className="text-muted-foreground">Worktree</span>
          <span className="min-w-0 flex-1 truncate font-mono text-foreground">{node.workspace}</span>
        </div>
      )}

      <SessionTailList rows={tail.rows} failed={tail.failed} offline={offline}
        fallback={node.detail ?? "Waiting for session transcript…"} onRetry={tail.retry} />

      <LivePromptBlock app={app} chatId={chatId} agent={agent} inputState={inputState} offline={offline} isFocused={isFocused} />

      {inputState.banner && (
        <div onPointerDown={(e) => e.stopPropagation()}>
          <ChatBanner app={app} sessionId={chatId} banner={inputState.banner} offline={offline} />
        </div>
      )}

      {readOnlyReason ? (
        <p role="status" className="rounded-md border border-dashed border-border bg-background px-2 py-1.5 font-mono text-xs text-muted-foreground">
          Read-only · {readOnlyReason}
        </p>
      ) : (
        <LiveComposer key={chatId} app={app} chatId={chatId} provider={agent.provider}
          draftRev={inputState.draftRev} targetLabel={targetLabel} placeholder={placeholder}
          offline={offline} blocked={agent.waiting} disabledReason={agent.disabled} />
      )}
    </div>
  );
}
