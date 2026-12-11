// Entry point for the Flow 5-stage state-machine model shared by list (1B/2A/3A/4A) and canvas (5A/6A).

import type { Snapshot } from "./api";
import {
  eventStatusMeta,
  pendingCount,
  pendingStatusMeta,
  sourceLabel,
  type FlowEvent,
  type FlowPendingEvent,
  type FlowSentEvent,
  type FlowSnapshot,
} from "./flow";
import { buildChatDecisionRow, buildLeadDecisionRow } from "./flow-machine-rows";
import {
  itemKeyOfEvent,
  type DecisionCounts,
  type DecisionMachineRow,
  type FlowMachineModel,
  type PendingMachineRow,
  type PreLeadExitRow,
  type StageNodeInfo,
  type StageTrack,
} from "./flow-machine-types";

export * from "./flow-machine-types";

const LEAD_BRANCHES = ["spawn", "followup", "notify-dm", "skip"] as const;

function buildPendingRow(ev: FlowPendingEvent, linked: FlowEvent[]): PendingMachineRow {
  const meta = pendingStatusMeta(ev.status);
  const isStarting = ev.status === "starting";
  const track: StageTrack = ["done", isStarting ? "working" : "waiting", "todo", "todo", "todo"];
  const stages: StageNodeInfo[] = [
    { step: 1, name: "Event", state: "done", headline: sourceLabel(ev.source), detail: ev.item_key, connectorLabel: "queue" },
    { step: 2, name: "Lead", state: track[1], headline: meta.label, detail: isStarting ? "Starting Flow Lead chat" : "Pending in lead_queue", connectorLabel: "" },
    { step: 3, name: "Decision", state: "todo", headline: "Waiting for Lead", detail: "4 possible outcomes", branches: LEAD_BRANCHES },
    { step: 4, name: "Chat", state: "todo", headline: "Not started", detail: "Starts after decision" },
    { step: 5, name: "Deliver", state: "todo", headline: "Not started", detail: "Self-DM / Draft PR" },
  ];
  return {
    id: `pending:${ev.event_key}`,
    kind: "pending",
    eventKey: ev.event_key,
    itemKey: ev.item_key,
    source: ev.source,
    title: ev.title || ev.item_key,
    badge: meta.label,
    glyphStatus: meta.status,
    detail: isStarting ? "Starting Flow Lead session" : "pending in lead_queue · waiting for Lead turn",
    timestampUnixSecs: ev.created_unix_secs,
    track,
    stages,
    linkedEvents: linked,
  };
}

function buildSentRow(ev: FlowSentEvent, linked: FlowEvent[]): PendingMachineRow {
  const track: StageTrack = ["done", "working", "todo", "todo", "todo"];
  const stages: StageNodeInfo[] = [
    { step: 1, name: "Event", state: "done", headline: sourceLabel(ev.source), detail: ev.item_key, connectorLabel: "sent" },
    { step: 2, name: "Lead", state: "working", headline: "Sent to Lead", detail: "Awaiting Lead decision", connectorLabel: "decide" },
    { step: 3, name: "Decision", state: "todo", headline: "Awaiting Lead…", detail: "4 possible outcomes", branches: LEAD_BRANCHES },
    { step: 4, name: "Chat", state: "todo", headline: "Not started", detail: "Spawns or follows up" },
    { step: 5, name: "Deliver", state: "todo", headline: "Not started", detail: "Self-DM / Draft PR" },
  ];
  return {
    id: `sent:${ev.event_key}`,
    kind: "sent",
    eventKey: ev.event_key,
    itemKey: ev.item_key,
    source: ev.source,
    title: ev.title || ev.item_key,
    badge: "Sent to Lead",
    glyphStatus: "working",
    detail: "sent_to_lead · awaiting Lead decision",
    timestampUnixSecs: ev.delivered_unix_secs ?? ev.created_unix_secs,
    track,
    stages,
    linkedEvents: linked,
  };
}

function buildPreLeadExit(ev: FlowEvent): PreLeadExitRow | null {
  const d = ev.disposition;
  if (d === "intake_failed") {
    return {
      id: `exit:${ev.event_key}`,
      eventKey: ev.event_key,
      itemKey: itemKeyOfEvent(ev),
      source: ev.source,
      title: ev.title ?? ev.item_key ?? ev.event_key,
      badge: "Intake failed",
      glyphStatus: "error",
      detail: "Failed at Event intake",
      timestampUnixSecs: ev.received_unix_secs,
      track: ["failed", "todo", "todo", "todo", "todo"],
    };
  }
  if (d === "lead_failed") {
    return {
      id: `exit:${ev.event_key}`,
      eventKey: ev.event_key,
      itemKey: itemKeyOfEvent(ev),
      source: ev.source,
      title: ev.title ?? ev.item_key ?? ev.event_key,
      badge: "Lead failed",
      glyphStatus: "error",
      detail: "Failed at Lead · start or send attempts exhausted",
      timestampUnixSecs: ev.received_unix_secs,
      track: ["done", "failed", "todo", "todo", "todo"],
    };
  }
  if (d === "ignored_paused" || d === "seeded") {
    const meta = eventStatusMeta(d);
    return {
      id: `exit:${ev.event_key}`,
      eventKey: ev.event_key,
      itemKey: itemKeyOfEvent(ev),
      source: ev.source,
      title: ev.title ?? ev.item_key ?? ev.event_key,
      badge: meta.label,
      glyphStatus: "ended",
      detail: d === "ignored_paused" ? "Pre-Lead exit · arrived while Flow was paused" : "Pre-Lead exit · existing head seeded without Lead",
      timestampUnixSecs: ev.received_unix_secs,
      track: ["ended", "bypass", "bypass", "bypass", "bypass"],
    };
  }
  return null;
}

export function buildFlowMachine(
  snapshot: FlowSnapshot,
  swarmSnapshot: Snapshot | null,
): FlowMachineModel {
  const eventsByItem = new Map<string, FlowEvent[]>();
  const chronological = [...snapshot.events].reverse();
  for (const ev of chronological) {
    const key = itemKeyOfEvent(ev);
    if (!key) continue;
    const list = eventsByItem.get(key) ?? [];
    list.push(ev);
    eventsByItem.set(key, list);
  }

  const pendingRows: PendingMachineRow[] = [
    ...snapshot.pending_events.map((ev) => buildPendingRow(ev, eventsByItem.get(ev.item_key) ?? [])),
    ...(snapshot.sent_events ?? []).map((ev) => buildSentRow(ev, eventsByItem.get(ev.item_key) ?? [])),
  ];

  const preLeadExits: PreLeadExitRow[] = [];
  const decisionRows: DecisionMachineRow[] = [];
  const chatItemKeys = new Set<string>();

  for (const item of snapshot.items) {
    chatItemKeys.add(item.item_key);
    decisionRows.push(buildChatDecisionRow(item, eventsByItem.get(item.item_key) ?? [], swarmSnapshot));
  }

  for (const ev of snapshot.events) {
    const exit = buildPreLeadExit(ev);
    if (exit) {
      preLeadExits.push(exit);
      continue;
    }
    const key = itemKeyOfEvent(ev) ?? ev.event_key;
    if (chatItemKeys.has(key)) continue;
    const row = buildLeadDecisionRow(ev, key, eventsByItem.get(key) ?? [ev]);
    if (row) decisionRows.push(row);
  }

  decisionRows.sort((a, b) => {
    const rank = (r: DecisionMachineRow) => (r.isWaiting ? 0 : r.isActive ? 1 : r.isFailed ? 2 : 3);
    return rank(a) - rank(b) || b.timestampUnixSecs - a.timestampUnixSecs;
  });

  const counts: DecisionCounts = {
    all: decisionRows.length,
    active: decisionRows.filter((r) => r.isActive).length,
    needsInput: decisionRows.filter((r) => r.isWaiting).length,
    failed: decisionRows.filter((r) => r.isFailed).length,
    skipped: decisionRows.filter((r) => r.isSkipped).length,
  };

  return {
    pendingRows,
    preLeadExits,
    decisionRows,
    counts,
    pendingCount: pendingCount(snapshot),
    sentCount: (snapshot.sent_events ?? []).length,
  };
}
