import { useEffect, useState, useSyncExternalStore, type SyntheticEvent } from "react";
import type { Row } from "../core/api";
import type { App } from "../core/app";
import { paneId } from "../core/app-types";
import type { CanvasNode } from "../core/flow-canvas";
import { cn } from "../lib/utils";
import { focusRing } from "./flow-rows";
import { PromptCard } from "./prompt-card";

const TAIL_ROWS = 8;

function useLiveRows(app: App, sessionId: string | null | undefined, agent: string): Row[] {
  const [rows, setRows] = useState<Row[]>([]);
  const snap = useSyncExternalStore(app.subscribe, () => app.state.snapshot);
  const agentKey = sessionId && snap ? JSON.stringify(snap.agents[sessionId] ?? null) : "";

  useEffect(() => {
    if (!sessionId) {
      setRows([]);
      return;
    }
    let alive = true;
    void app.api.rows(sessionId, agent, TAIL_ROWS).then(
      (page) => { if (alive) setRows(page.rows); },
      () => { /* Keep last rendered tail if read fails or log does not exist yet. */ },
    );
    return () => { alive = false; };
  }, [app, sessionId, agent, agentKey]);

  return rows;
}

function rowTextPreview(row: Row): string {
  if (row.text.trim()) return row.text.trim().slice(0, 180);
  if (row.tool?.header_title) return row.tool.header_title;
  if (row.shell?.command) return `$ ${row.shell.command}`;
  return row.kind;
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
  const [draft, setDraft] = useState(() => app.composing.draft(chatId));
  const [sending, setSending] = useState(false);

  useEffect(() => {
    setDraft(app.composing.draft(chatId));
  }, [app, chatId]);

  const trimmed = draft.trim();
  const locked = offline || blocked || sending || Boolean(disabledReason);
  const canSend = !locked && trimmed.length > 0;

  const submit = async (e: SyntheticEvent) => {
    e.preventDefault();
    if (!canSend) return;
    setSending(true);
    try {
      const ok = await app.composing.send(chatId, trimmed, draft);
      if (ok) setDraft("");
    } finally {
      setSending(false);
    }
  };

  return (
    <form onSubmit={(e) => { void submit(e); }}
      onPointerDown={(e) => e.stopPropagation()}
      className="flex flex-col gap-1.5 rounded-lg border border-menu-border bg-background p-2">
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
          if (e.key === "Enter" && !e.shiftKey && canSend) {
            e.preventDefault();
            void submit(e);
          }
        }}
        className="w-full resize-none bg-transparent text-xs leading-snug text-foreground placeholder:text-muted-foreground focus:outline-none disabled:opacity-60"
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
  const visibleRows = rows.slice(-4);
  return (
    <div onWheel={(e) => e.stopPropagation()} onPointerDown={(e) => e.stopPropagation()}
      className="flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto overscroll-contain pr-0.5">
      {visibleRows.length === 0 ? (
        <p className="rounded-md border border-border bg-background px-2.5 py-2 font-mono text-[11px] text-muted-foreground">
          {fallback}
        </p>
      ) : (
        visibleRows.map((row) => (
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

  useSyncExternalStore(app.subscribe, () => app.state.snapshot);
  if (!sessionId) {
    return (
      <div className="flex flex-1 flex-col justify-between gap-2 text-xs text-muted-foreground">
        <p className="rounded-md border border-border bg-background p-2">
          {node.detail ?? "No active Swarm session attached yet."}
        </p>
      </div>
    );
  }

  const chatId = agentName === "chair" ? sessionId : paneId(sessionId, agentName);
  if (agentName !== "chair") app.reading.childChat(sessionId, agentName);
  const agent = app.composing.chair(chatId);
  const inputState = app.composing.input(chatId);
  const { targetLabel, placeholder } = sessionTargetMeta(node, sessionId, agentName);

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2" onClick={onFocusNode}>
      {node.workspace && (
        <div className="flex items-center gap-2 text-[11px]">
          <span className="text-muted-foreground">Worktree</span>
          <span className="min-w-0 flex-1 truncate font-mono text-foreground">{node.workspace}</span>
        </div>
      )}
      <SessionTailList rows={rows} fallback={node.detail ?? "Waiting for session transcript…"} />
      {agent.prompt && (
        <div onPointerDown={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}
          className={cn("rounded-lg", isFocused && "ring-2 ring-waiting")}>
          <PromptCard app={app} sessionId={chatId} who={agent.who} prompt={agent.prompt} state={inputState} />
        </div>
      )}
      {agent.unreachable ? (
        <p className="rounded-md border border-dashed border-border bg-background px-2 py-1.5 font-mono text-[11px] text-muted-foreground">
          Read-only · {agent.disabled ?? "session ended"}
        </p>
      ) : (
        <LiveComposer app={app} chatId={chatId} targetLabel={targetLabel} placeholder={placeholder}
          offline={offline} blocked={agent.waiting} disabledReason={agent.disabled} />
      )}
    </div>
  );
}
