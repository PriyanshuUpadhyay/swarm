import { useEffect, useState, useSyncExternalStore, type SyntheticEvent } from "react";
import type { Row } from "../core/api";
import type { App } from "../core/app";
import { firstLine, paneId, type Input } from "../core/app-types";
import { sendKeyOf, sends } from "../core/composer";
import type { CanvasNode } from "../core/flow-canvas";
import { cn } from "../lib/utils";
import { focusRing } from "./flow-rows";
import { PromptCard } from "./prompt-card";

const TAIL_ROWS = 4;

type CachedRows = { key: string; rows: Row[] };

function agentSignature(app: App, sessionId: string | null | undefined, agent: string): string {
  const snap = app.state.snapshot;
  if (!sessionId || !snap) return "";

  const list = snap.agents[sessionId] ?? [];
  const entry = agent === "chair"
    ? list.find((a) => a.id === "orchestrator") ?? list[0]
    : list.find((a) => a.id === agent);
  if (!entry) return "";

  const workingTick = entry.state === "working" ? Math.floor((app.state.lastStreamUpdate ?? 0) / 3000) : 0;
  const logName = typeof entry.log === "string" ? entry.log : "";
  return `${entry.state ?? ""}:${String(entry.alive)}:${logName}:${entry.background ?? 0}:${workingTick}`;
}

function useLiveRows(app: App, sessionId: string | null | undefined, agent: string): Row[] {
  const targetKey = sessionId ? `${sessionId}:${agent}` : "";
  const [cached, setCached] = useState<CachedRows>({ key: "", rows: [] });
  const sig = useSyncExternalStore(app.subscribe, () => agentSignature(app, sessionId, agent));

  useEffect(() => {
    if (!sessionId) return;
    let alive = true;

    // Fetch errors are ignored here; stale tails never cross session boundaries because cached.key must match.
    void app.api.rows(sessionId, agent, TAIL_ROWS).then(
      (page) => { if (alive) setCached({ key: targetKey, rows: page.rows }); },
      () => { /* Keep empty or current target's tail when the log is not created yet. */ },
    );
    return () => { alive = false; };
  }, [app, sessionId, agent, targetKey, sig]);

  return cached.key === targetKey ? cached.rows : [];
}

function rowTextPreview(row: Row): string {
  if (row.text.trim()) return firstLine(row.text.trim(), 180);
  if (row.tool?.header_title) return row.tool.header_title;
  if (row.shell?.command) return `$ ${row.shell.command}`;
  return row.kind;
}

function LiveComposer({
  app,
  chatId,
  inputState,
  placeholder,
  targetLabel,
  offline,
  blocked,
  disabledReason,
}: {
  app: App;
  chatId: string;
  inputState: Input;
  placeholder: string;
  targetLabel: string;
  offline: boolean;
  blocked: boolean;
  disabledReason: string | null;
}) {
  const sendKey = useSyncExternalStore(app.subscribe, () => sendKeyOf(app.state.tree?.prefs));
  const [draft, setDraft] = useState(() => app.composing.draft(chatId));
  const [sending, setSending] = useState(false);

  // Reload from AppComposer when chatId changes or send/pull-back bumps draftRev.
  useEffect(() => {
    setDraft(app.composing.draft(chatId));
  }, [app, chatId, inputState.draftRev]);

  const trimmed = draft.trim();
  const locked = offline || blocked || sending || Boolean(disabledReason);
  const canSend = !locked && trimmed.length > 0;

  const submit = async (e: SyntheticEvent) => {
    e.preventDefault();
    if (!canSend) return;
    setSending(true);
    try {
      // AppComposer clears only the sent draft via draftRev and preserves newer text typed in flight.
      await app.composing.send(chatId, trimmed, draft);
    } finally {
      setSending(false);
    }
  };

  return (
    <form
      onSubmit={(e) => {
        // Rejection is handled inside submit() and AppComposer surfaces server errors via inputState.banner.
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
            // Rejection is handled inside submit() and AppComposer surfaces server errors via inputState.banner.
            void submit(e);
          }
        }}
        className="w-full resize-none bg-transparent text-xs leading-snug text-foreground placeholder:text-muted-foreground focus:outline-none disabled:opacity-60 pointer-coarse:text-[16px]"
      />

      <div className="flex items-center gap-2">
        <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground">
          {offline ? "Draft preserved · offline" : blocked ? "Draft kept · resolve wait first" : disabledReason ?? targetLabel}
        </span>
        <button
          type="submit"
          disabled={!canSend}
          data-testid="canvas-send"
          className={cn(
            "flex h-[28px] w-[64px] shrink-0 items-center justify-center rounded-md text-xs font-semibold transition-colors",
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

function SessionTailList({ rows, fallback }: { rows: readonly Row[]; fallback: string }) {
  return (
    <div onWheel={(e) => e.stopPropagation()} onPointerDown={(e) => e.stopPropagation()}
      className="flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto overscroll-contain pr-0.5">
      {rows.length === 0 ? (
        <p className="rounded-md border border-border bg-background px-2.5 py-2 font-mono text-[11px] text-muted-foreground">
          {fallback}
        </p>
      ) : (
        rows.map((row) => (
          <div key={row.id} className={cn(
            "rounded-md border px-2 py-1.5 text-xs leading-snug break-words",
            row.kind === "user"
              ? "border-menu-border bg-selected text-foreground"
              : row.kind === "toolUse" || row.kind === "shell"
                ? "border-border bg-background font-mono text-[11px] text-muted-foreground"
                : "border-border bg-background text-foreground",
          )}>
            {rowTextPreview(row)}
          </div>
        ))
      )}
    </div>
  );
}

function sessionTargetMeta(node: CanvasNode, sessionId: string, agentName: string): { targetLabel: string; placeholder: string } {
  if (node.kind === "lead") {
    return { targetLabel: "To: Shared Lead (next turn)", placeholder: "Message shared Flow Lead (next turn)…" };
  }
  if (agentName === "chair") {
    return { targetLabel: `To: Chair · ${node.itemKey ?? sessionId.slice(0, 8)}`, placeholder: "Message Chair…" };
  }
  return { targetLabel: `To: ${agentName}`, placeholder: `Message ${agentName}…` };
}

function InputErrorBanner({ banner }: { banner: Input["banner"] }) {
  if (!banner) return null;
  return (
    <div role="alert" onPointerDown={(e) => e.stopPropagation()}
      className="flex items-center gap-2 rounded-md border border-failed/40 bg-failed/10 px-2 py-1 text-[11px] text-failed">
      <span className="min-w-0 flex-1 truncate">{banner.text}</span>
      <button type="button" onClick={banner.retry}
        className={cn("shrink-0 rounded border border-failed/50 px-1.5 py-0.5 font-medium hover:bg-failed/15", focusRing)}>
        Retry
      </button>
    </div>
  );
}

function readOnlyMessage(node: CanvasNode, unreachable: boolean, disabled: string | null): string | null {
  if (node.kind === "worker" && node.workers?.[0] && !node.workers[0].alive) return "worker pane ended";
  return unreachable ? (disabled ?? "session ended") : null;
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
  const rows = useLiveRows(app, sessionId, agentName);

  // Re-render when composer input banners, prompts, or draft revisions update.
  const chatId = sessionId ? (agentName === "chair" ? sessionId : paneId(sessionId, agentName)) : "";
  const inputState = useSyncExternalStore(app.subscribe, () => app.composing.input(chatId));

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

  const agent = app.composing.chair(chatId);
  const { targetLabel, placeholder } = sessionTargetMeta(node, sessionId, agentName);
  const readOnlyReason = readOnlyMessage(node, agent.unreachable, agent.disabled);

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2" onFocusCapture={onFocusNode}>
      {node.workspace && (
        <div className="flex items-center gap-2 text-[11px]">
          <span className="text-muted-foreground">Worktree</span>
          <span className="min-w-0 flex-1 truncate font-mono text-foreground">{node.workspace}</span>
        </div>
      )}

      <SessionTailList rows={rows} fallback={node.detail ?? "Waiting for session transcript…"} />

      {agent.prompt && (
        <div onPointerDown={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}
          onWheel={(e) => e.stopPropagation()}
          className={cn("max-h-[220px] overflow-y-auto overscroll-contain rounded-lg", isFocused && "ring-2 ring-waiting")}>
          <PromptCard app={app} sessionId={chatId} who={agent.who} prompt={agent.prompt} state={inputState} />
        </div>
      )}

      <InputErrorBanner banner={inputState.banner} />

      {readOnlyReason ? (
        <p className="rounded-md border border-dashed border-border bg-background px-2 py-1.5 font-mono text-[11px] text-muted-foreground">
          Read-only · {readOnlyReason}
        </p>
      ) : (
        <LiveComposer app={app} chatId={chatId} inputState={inputState} targetLabel={targetLabel} placeholder={placeholder}
          offline={offline} blocked={agent.waiting} disabledReason={agent.disabled} />
      )}
    </div>
  );
}
