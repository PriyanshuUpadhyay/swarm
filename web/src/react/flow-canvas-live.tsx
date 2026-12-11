import { useEffect, useState, useSyncExternalStore, type SyntheticEvent } from "react";
import type { Row } from "../core/api";
import type { App } from "../core/app";
import { paneId, type Input } from "../core/app-types";
import { agentInput, sendKeyOf, sends } from "../core/composer";
import type { CanvasNode } from "../core/flow-canvas";
import {
  agentSignature,
  readOnlyMessage,
  rowTextPreview,
  sessionTargetMeta,
} from "../core/flow-canvas-session";
import { cn } from "../lib/utils";
import { focusRing } from "./flow-rows";
import { PromptCard } from "./prompt-card";

const TAIL_ROWS = 4;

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
    () => agentSignature(app.state.snapshot, app.state.lastStreamUpdate, sessionId, agent),
  );

  useEffect(() => {
    if (!sessionId || offline) return;
    let alive = true;

    // Fetch results are keyed by targetKey so stale tails never cross session boundaries.
    void app.api.rows(sessionId, agent, TAIL_ROWS).then(
      (page) => { if (alive) setCached({ key: targetKey, rows: page.rows, failed: false }); },
      () => { if (alive) setCached((prev) => ({ key: targetKey, rows: prev.key === targetKey ? prev.rows : [], failed: true })); },
    );
    return () => { alive = false; };
  }, [app, sessionId, agent, targetKey, sig, offline, retryTick]);

  const current = cached.key === targetKey ? cached : { rows: [], failed: false };
  return { rows: current.rows, failed: current.failed, retry: () => setRetryTick((n) => n + 1) };
}

function LiveComposer({
  app,
  chatId,
  placeholder,
  targetLabel,
  offline,
  blocked,
  disabledReason,
}: {
  app: App;
  chatId: string;
  placeholder: string;
  targetLabel: string;
  offline: boolean;
  blocked: boolean;
  disabledReason: string | null;
}) {
  const sendKey = useSyncExternalStore(app.subscribe, () => sendKeyOf(app.state.tree?.prefs));
  const [draft, setDraft] = useState(() => app.composing.draft(chatId));
  const [sending, setSending] = useState(false);

  const trimmed = draft.trim();
  const locked = offline || blocked || sending || Boolean(disabledReason);
  const canSend = !locked && trimmed.length > 0;

  const submit = async (e: SyntheticEvent) => {
    e.preventDefault();
    if (!canSend) return;
    setSending(true);
    try {
      // AppComposer.send catches server errors via act() and surfaces them in inputState.banner.
      await app.composing.send(chatId, trimmed, draft);
    } finally {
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
          if (e.nativeEvent.isComposing || e.key === "Process") return;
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
      {rows.length === 0 ? (
        failed ? (
          <div role="alert" className="flex items-center gap-2 rounded-md border border-failed/40 bg-failed/10 px-2.5 py-2 text-xs text-failed">
            <span className="min-w-0 flex-1">Could not load session transcript.</span>
            <button type="button" disabled={offline} onClick={onRetry}
              className={cn("shrink-0 rounded border border-failed/50 px-1.5 py-0.5 font-medium hover:bg-failed/15 disabled:opacity-50", focusRing)}>
              Retry
            </button>
          </div>
        ) : (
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

function InputErrorBanner({ banner, offline }: { banner: Input["banner"]; offline: boolean }) {
  if (!banner) return null;
  return (
    <div role="alert" onPointerDown={(e) => e.stopPropagation()}
      className="flex items-center gap-2 rounded-md border border-failed/40 bg-failed/10 px-2 py-1 text-xs text-failed">
      <span className="min-w-0 flex-1 truncate">{banner.text}</span>
      <button type="button" disabled={offline} onClick={() => !offline && banner.retry()}
        className={cn("shrink-0 rounded border border-failed/50 px-1.5 py-0.5 font-medium hover:bg-failed/15 disabled:opacity-50", focusRing)}>
        Retry
      </button>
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

  const agent = agentInput(
    snapshot?.sessions.find((s) => s.id === sessionId),
    snapshot?.agents[sessionId],
    agentName === "chair" ? null : agentName,
  );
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

      {agent.prompt && (
        <div onPointerDown={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}
          onWheel={(e) => e.stopPropagation()}
          className={cn("max-h-[220px] overflow-y-auto overscroll-contain rounded-lg", isFocused && "ring-2 ring-waiting")}>
          <PromptCard app={app} sessionId={chatId} who={agent.who} prompt={agent.prompt} state={inputState} />
        </div>
      )}

      <InputErrorBanner banner={inputState.banner} offline={offline} />

      {readOnlyReason ? (
        <p role="status" className="rounded-md border border-dashed border-border bg-background px-2 py-1.5 font-mono text-xs text-muted-foreground">
          Read-only · {readOnlyReason}
        </p>
      ) : (
        <LiveComposer key={`${chatId}:${inputState.draftRev}`} app={app} chatId={chatId}
          targetLabel={targetLabel} placeholder={placeholder}
          offline={offline} blocked={agent.waiting} disabledReason={agent.disabled} />
      )}
    </div>
  );
}
