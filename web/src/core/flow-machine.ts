// Entry point for the Flow 4-stage state-machine model shared by list and canvas.

import type { Snapshot } from "./api";
import {
  eventStatusMeta,
  eventsTotal,
  itemsTotal,
  pendingCount,
  pendingStatusMeta,
  sourceLabel,
  type FlowEvent,
  type FlowPendingEvent,
  type FlowSnapshot,
} from "./flow";
import { buildChatDecisionRow, buildRuleDecisionRow } from "./flow-machine-rows";
import {
  itemKeyOfEvent,
  stageNode,
  trackFromStages,
  type DecisionCounts,
  type DecisionMachineRow,
  type FlowMachineModel,
  type PendingMachineRow,
  type PreRuleExitRow,
  type StageNodeInfo,
  type StageState,
  type StageTrack,
} from "./flow-machine-types";

export * from "./flow-machine-types";

const PRE_RULE_EXIT_TRACK: StageTrack = ["ended", "bypass", "bypass", "bypass"];

function buildPendingRow(
  ev: FlowPendingEvent,
  linked: FlowEvent[],
  nowUnixSecs: number,
  paused: boolean,
): PendingMachineRow {
  const meta = pendingStatusMeta(ev.status);
  const isDebouncing = ev.status === "debouncing";
  const isDispatching = ev.status === "dispatching";
  const uncertain = ev.status === "uncertain";
  const waitSecs = Math.max(0, ev.ready_after_unix_secs - nowUnixSecs);

  let rulesState: StageState;
  let detail: string;
  let rulesDetail: string;
  let eventConnector: string;
  let rulesConnector: string;

  if (uncertain) {
    rulesState = "waiting";
    detail = "Check Swarm before dismissing. No automatic retry.";
    rulesDetail = "No automatic retry";
    eventConnector = "check";
    rulesConnector = "hold";

  } else if (isDispatching) {
    rulesState = "working";
    detail = "Dispatching via deterministic rules";
    rulesDetail = "Evaluating rules and starting chat";
    eventConnector = "dispatch";
    rulesConnector = "run";

  } else if (isDebouncing) {
    rulesState = paused ? "waiting" : "working";
    const windowText = waitSecs > 0 ? `${waitSecs}s remaining` : "ready on next tick";
    detail = paused ? "Held while Flow is paused" : `Debouncing rapid updates (${windowText})`;
    rulesDetail = paused ? "Paused" : `Debounce window · ${windowText}`;
    eventConnector = "debounce";
    rulesConnector = "wait";

  } else {
    rulesState = "waiting";
    detail = paused ? "Held while Flow is paused" : "Waiting for dispatch";
    rulesDetail = detail;
    eventConnector = "queue";
    rulesConnector = "wait";
  }

  const stages: StageNodeInfo[] = [
    stageNode(1, "done", sourceLabel(ev.source), ev.item_key, { connectorLabel: eventConnector }),
    stageNode(2, rulesState, meta.label, rulesDetail, { connectorLabel: rulesConnector }),
    uncertain ? stageNode(3, "waiting", "Unconfirmed", "Check Swarm") : stageNode(3, "todo", "Not started", "Spawns or follows up chat"),
    uncertain ? stageNode(4, "waiting", "Unconfirmed", "Check Swarm") : stageNode(4, "todo", "Not started", "Slack reply / Draft PR"),
  ];

  return {
    id: `pending:${ev.event_key}`,
    eventKey: ev.event_key,
    status: ev.status,
    canDismiss: !isDispatching,
    itemKey: ev.item_key,
    source: ev.source,
    title: ev.title || ev.item_key,
    badge: meta.label,
    glyphStatus: paused && isDebouncing ? "blocked" : meta.status,
    detail,
    timestampUnixSecs: ev.created_unix_secs,
    track: trackFromStages(stages),
    stages,
    linkedEvents: linked,
  };
}

function makeExit(
  ev: FlowEvent,
  badge: string,
  glyphStatus: PreRuleExitRow["glyphStatus"],
  detail: string,
  track: StageTrack,
): PreRuleExitRow {
  return {
    id: `exit:${ev.event_key}`,
    eventKey: ev.event_key,
    canResend: Boolean(ev.can_resend),
    source: ev.source,
    title: ev.title ?? ev.item_key ?? ev.event_key,
    badge,
    glyphStatus,
    detail,
    timestampUnixSecs: ev.received_unix_secs,
    track,
  };
}

function buildPreRuleExit(ev: FlowEvent): PreRuleExitRow | null {
  switch (ev.disposition) {
    case "intake_failed":
      return makeExit(ev, "Intake failed", "error", "Failed at Event intake", ["failed", "todo", "todo", "todo"]);

    case "dispatch_failed":
      return makeExit(ev, "Dispatch failed", "error", "Check the bridge log in ~/Library/Logs/swarm-flow/", ["done", "failed", "todo", "todo"]);

    case "lead_failed":
      return makeExit(ev, "Delivery failed", "error", "Could not send for routing (legacy)", ["done", "failed", "todo", "todo"]);

    case "rule_superseded":
      return makeExit(ev, "Superseded", "ended", "This update is no longer pending", ["done", "ended", "bypass", "bypass"]);

    case "dismissed":
      return makeExit(ev, eventStatusMeta(ev.disposition).label, "ended", "Dismissed from dispatch queue", PRE_RULE_EXIT_TRACK);

    case "ignored_paused":
      return makeExit(ev, eventStatusMeta(ev.disposition).label, "ended", "Arrived while Flow was paused", PRE_RULE_EXIT_TRACK);

    case "seeded":
      return makeExit(ev, eventStatusMeta(ev.disposition).label, "ended", "Existing head seeded without chat", PRE_RULE_EXIT_TRACK);

    default:
      return null;
  }
}

function groupLinkedEvents(events: readonly FlowEvent[]): Map<string, FlowEvent[]> {
  const byKey = new Map<string, FlowEvent[]>();
  const chronological = [...events]
    .reverse()
    .sort((a, b) => a.received_unix_secs - b.received_unix_secs);

  for (const ev of chronological) {
    const key = itemKeyOfEvent(ev);
    if (!key) continue;
    const list = byKey.get(key) ?? [];
    list.push(ev.title ? ev : { ...ev, title: key });
    byKey.set(key, list);
  }

  return byKey;
}

export function buildFlowMachine(
  snapshot: FlowSnapshot,
  swarmSnapshot: Snapshot | null,
): FlowMachineModel {
  const eventsByItem = groupLinkedEvents(snapshot.events);

  const pendingRows: PendingMachineRow[] = snapshot.pending_events.map((ev) =>
    buildPendingRow(ev, eventsByItem.get(ev.item_key) ?? [], snapshot.now_unix_secs, snapshot.paused),
  );
  const pendingTotal = pendingCount(snapshot);
  const debouncingCount = pendingTotal === pendingRows.length
    ? pendingRows.filter((row) => row.status === "debouncing").length
    : null;

  const preRuleExits: PreRuleExitRow[] = [];
  const legacyRequests: FlowEvent[] = [];
  const decisionRows: DecisionMachineRow[] = [];

  const pendingItemKeys = new Set(snapshot.pending_events.map((ev) => ev.item_key));
  for (const item of snapshot.items) {
    decisionRows.push(
      buildChatDecisionRow(item, eventsByItem.get(item.item_key) ?? [], swarmSnapshot, pendingItemKeys.has(item.item_key)),
    );
  }

  for (const ev of snapshot.events) {
    if (ev.disposition === "queued_for_lead" || ev.disposition === "sent_to_lead" || ev.disposition === "lead_unconfirmed") {
      legacyRequests.push(ev);
      continue;
    }

    const exit = buildPreRuleExit(ev);
    if (exit) {
      preRuleExits.push(exit);
      continue;
    }

    const key = itemKeyOfEvent(ev);
    const event = key || ev.title ? ev : { ...ev, title: sourceLabel(ev.source) };
    const linked = key ? eventsByItem.get(key) : undefined;
    const row = buildRuleDecisionRow(event, key ?? ev.event_key, linked ?? [event]);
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
  };

  return {
    pendingRows,
    preRuleExits,
    legacyRequests,
    decisionRows,
    counts,
    pendingCount: pendingTotal,
    debouncingCount,
    itemsTotal: itemsTotal(snapshot),
    eventsLoaded: snapshot.events.length,
    eventsTotal: eventsTotal(snapshot),
    eventsCapped: snapshot.events_capped,
  };
}
