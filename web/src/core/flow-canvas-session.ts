// Pure helpers for live Flow Canvas session nodes (tail refresh key, preview text, target copy).

import type { Snapshot } from "./api";
import { firstLine } from "./app-types";
import type { CanvasNode } from "./flow-canvas-types";

export const WORKING_REFETCH_MS = 3000;
const ROW_PREVIEW_CHARS = 180;

export function agentSignature(
  snapshot: Snapshot | null,
  lastStreamUpdate: number | null,
  sessionId: string | null | undefined,
  agent: string,
): string {
  if (!sessionId || !snapshot) return "";

  const list = snapshot.agents[sessionId] ?? [];
  const entry = agent === "chair"
    ? list.find((a) => a.id === "orchestrator") ?? list[0]
    : list.find((a) => a.id === agent);
  if (!entry) return "";

  const workingTick = entry.state === "working" ? Math.floor((lastStreamUpdate ?? 0) / WORKING_REFETCH_MS) : 0;
  const logName = typeof entry.log === "string" ? entry.log : "";
  return `${entry.state ?? ""}:${String(entry.alive)}:${logName}:${entry.background ?? 0}:${workingTick}`;
}

export function rowTextPreview(row: {
  kind: string;
  text: string;
  tool?: { header_title?: string } | null;
  shell?: { command?: string } | null;
}): string {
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
