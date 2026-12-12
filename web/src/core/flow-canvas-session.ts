// Pure helpers for live Flow Canvas session nodes (tail refresh key, preview text, target copy).

import type { Agent, Row, Snapshot } from "./api";
import { firstLine } from "./app-types";
import type { CanvasNode } from "./flow-canvas-types";
import { isChair, paneStatus } from "./panes";

export const WORKING_REFETCH_MS = 3000;
export const MAX_POLL_FAILURES = 3;
const ROW_PREVIEW_CHARS = 180;

function targetAgentEntry(
  snapshot: Snapshot | null,
  sessionId: string | null | undefined,
  agent: string,
): Agent | undefined {
  if (!sessionId || !snapshot) return undefined;

  const list = snapshot.agents[sessionId] ?? [];
  if (agent !== "chair") return list.find((a) => a.id === agent);

  const session = snapshot.sessions.find((s) => s.id === sessionId);
  return list.find((a) => isChair(a, session));
}

export function isAgentWorking(
  snapshot: Snapshot | null,
  sessionId: string | null | undefined,
  agent: string,
): boolean {
  const entry = targetAgentEntry(snapshot, sessionId, agent);
  return entry !== undefined && paneStatus(entry) === "working";
}

export function agentSignature(
  snapshot: Snapshot | null,
  sessionId: string | null | undefined,
  agent: string,
): string {
  const entry = targetAgentEntry(snapshot, sessionId, agent);
  if (!entry) return "";

  const logName = typeof entry.log === "string" ? entry.log : "";
  return `${entry.state ?? ""}:${String(entry.alive)}:${logName}:${entry.background ?? 0}`;
}

export function rowTextPreview(row: Pick<Row, "kind" | "text" | "tool" | "shell">): string {
  if (row.text.trim()) return firstLine(row.text.trim(), ROW_PREVIEW_CHARS);
  if (row.tool?.header_title) return row.tool.header_title;
  if (row.shell?.command) return `$ ${row.shell.command}`;
  return row.kind;
}

export function sessionTargetMeta(
  node: Pick<CanvasNode, "kind" | "itemKey">,
  sessionId: string,
  agentName: string,
): { targetLabel: string; placeholder: string } {
  if (node.kind === "lead") {
    return { targetLabel: "To: Shared Lead (next turn)", placeholder: "Message shared Flow Lead (next turn)…" };
  }
  if (agentName === "chair") {
    return { targetLabel: `To: Chair · ${node.itemKey ?? sessionId.slice(0, 8)}`, placeholder: "Message Chair…" };
  }
  return { targetLabel: `To: ${agentName}`, placeholder: `Message ${agentName}…` };
}

export function readOnlyMessage(
  node: Pick<CanvasNode, "kind" | "workers">,
  unreachable: boolean,
  disabled: string | null,
): string | null {
  if (node.kind === "worker" && node.workers?.[0] && !node.workers[0].alive) return "worker pane ended";
  return unreachable ? (disabled ?? "session ended") : null;
}
