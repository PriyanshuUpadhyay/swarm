// Entry point for the Flow 5-stage state-machine model shared by list (1B/2A/3A/4A) and canvas (5A/6A).

import type { Snapshot } from "./api";
import {
  eventStatusMeta,
  eventsTotal,
  itemsTotal,
  pendingCount,
  pendingStatusMeta,
  sentCount,
  sourceLabel,
  type FlowEvent,
  type FlowPendingEvent,
  type FlowSentEvent,
  type FlowSnapshot,
} from "./flow";
import { buildChatDecisionRow, buildLeadDecisionRow } from "./flow-machine-rows";
import {
  isIntakeDisposition,
  isLeadDecisionDisposition,
  itemKeyOfEvent,
  LEAD_BRANCHES,
  leadChairLiveStatus,
  matchedKeysOfEvent,
  stageNode,
  trackFromStages,
  triggerKeyOf,
  type DecisionCounts,
  type DecisionMachineRow,
  type FlowMachineModel,
  type LeadChairLiveStatus,
  type PendingMachineRow,
  type PreLeadExitRow,
  type StageNodeInfo,
  type StageState,
  type StageTrack,
} from "./flow-machine-types";

export * from "./flow-machine-types";

const BRANCH_COUNT_LABEL = `${LEAD_BRANCHES.length} possible outcomes`;
const PRE_LEAD_EXIT_TRACK: StageTrack = ["ended", "bypass", "bypass", "bypass", "bypass"];
const LEAD_IDLE_GRACE_SECS = 30;

type QueueRowSpec = Pick<
  PendingMachineRow,
  "kind" | "stalled" | "canDismiss" | "eventKey" | "itemKey" | "source" | "title" | "badge" | "glyphStatus" | "detail" | "timestampUnixSecs"
> & {
  eventConnector: string;
  leadState: StageState;
  leadHeadline: string;
  leadDetail: string;
  leadConnector: string;
  decisionHeadline: string;
  chatDetail: string;
};

function buildQueueRow(spec: QueueRowSpec, linked: FlowEvent[]): PendingMachineRow {
  const stages: StageNodeInfo[] = [
    stageNode(1, "done", sourceLabel(spec.source), spec.itemKey, { connectorLabel: spec.eventConnector }),
    stageNode(2, spec.leadState, spec.leadHeadline, spec.leadDetail, { connectorLabel: spec.leadConnector }),
    stageNode(3, "todo", spec.decisionHeadline, BRANCH_COUNT_LABEL, { branches: LEAD_BRANCHES }),
    stageNode(4, "todo", "Not started", spec.chatDetail),
    stageNode(5, "todo", "Not started", "Self-DM / Draft PR"),
  ];

  return {
    id: `${spec.kind}:${spec.eventKey}`,
    eventKey: spec.eventKey,
    kind: spec.kind,
    stalled: spec.stalled,
    canDismiss: spec.canDismiss,
    itemKey: spec.itemKey,
    source: spec.source,
    title: spec.title || spec.itemKey,
    badge: spec.badge,
    glyphStatus: spec.glyphStatus,
    detail: spec.detail,
    timestampUnixSecs: spec.timestampUnixSecs,
    track: trackFromStages(stages),
    stages,
    linkedEvents: linked,
  };
}

function buildPendingRow(ev: FlowPendingEvent, linked: FlowEvent[]): PendingMachineRow {
  const meta = pendingStatusMeta(ev.status);
  const isStarting = ev.status === "starting";

  return buildQueueRow({
    kind: "pending",
    stalled: false,
    canDismiss: !isStarting,
    eventKey: ev.event_key,
    itemKey: ev.item_key,
    source: ev.source,
    title: ev.title,
    badge: meta.label,
    glyphStatus: meta.status,
    detail: isStarting ? "Starting Flow Lead session" : "pending in lead_queue · waiting for Lead turn",
    timestampUnixSecs: ev.created_unix_secs,
    eventConnector: "queue",
    leadState: isStarting ? "working" : "waiting",
    leadHeadline: meta.label,
    leadDetail: isStarting ? "Starting Flow Lead chat" : "Pending in lead_queue",
    leadConnector: "",
    decisionHeadline: "Waiting for Lead",
    chatDetail: "Starts after decision",
  }, linked);
}

function buildSentRow(
  ev: FlowSentEvent,
  linked: FlowEvent[],
  nowUnixSecs: number,
  paused: boolean,
  leadStatus: LeadChairLiveStatus,
): PendingMachineRow {
  const timestampUnixSecs = ev.delivered_unix_secs ?? ev.created_unix_secs;
  const ageSecs = Math.max(0, nowUnixSecs - timestampUnixSecs);

  if (leadStatus === "blocked") {
    return buildQueueRow({
      kind: "sent",
      stalled: false,
      canDismiss: true,
      eventKey: ev.event_key,
      itemKey: ev.item_key,
      source: ev.source,
      title: ev.title,
      badge: "Lead needs input",
      glyphStatus: "blocked",
      detail: "sent_to_lead · Lead waiting for input",
      timestampUnixSecs,
      eventConnector: "sent",
      leadState: "waiting",
      leadHeadline: "Lead needs input",
      leadDetail: "Waiting for your answer in Lead chat",
      leadConnector: "decide",
      decisionHeadline: "Waiting for Lead",
      chatDetail: "Spawns or follows up",
    }, linked);
  }

  if (leadStatus === "idle" && ageSecs >= LEAD_IDLE_GRACE_SECS) {
    return buildQueueRow({
      kind: "sent",
      stalled: true,
      canDismiss: true,
      eventKey: ev.event_key,
      itemKey: ev.item_key,
      source: ev.source,
      title: ev.title,
      badge: "No decision",
      glyphStatus: "blocked",
      detail: paused
        ? "Flow paused · Lead idle without a decision"
        : "Lead idle without a decision · resend or dismiss",
      timestampUnixSecs,
      eventConnector: "sent",
      leadState: "waiting",
      leadHeadline: "No decision recorded",
      leadDetail: paused ? "Lead idle while paused" : "Lead idle · resend or dismiss",
      leadConnector: "retry?",
      decisionHeadline: "Not recorded",
      chatDetail: "Resend to Lead or dismiss",
    }, linked);
  }

  return buildQueueRow({
    kind: "sent",
    stalled: false,
    canDismiss: true,
    eventKey: ev.event_key,
    itemKey: ev.item_key,
    source: ev.source,
    title: ev.title,
    badge: "Sent to Lead",
    glyphStatus: "working",
    detail: "sent_to_lead · awaiting Lead decision",
    timestampUnixSecs,
    eventConnector: "sent",
    leadState: "working",
    leadHeadline: "Sent to Lead",
    leadDetail: "Awaiting Lead decision",
    leadConnector: "decide",
    decisionHeadline: "Awaiting Lead…",
    chatDetail: "Spawns or follows up",
  }, linked);
}

function makeExit(
  ev: FlowEvent,
  badge: string,
  glyphStatus: PreLeadExitRow["glyphStatus"],
  detail: string,
  track: StageTrack,
  canResend = false,
): PreLeadExitRow {
  return {
    id: `exit:${ev.event_key}`,
    eventKey: ev.event_key,
    canResend,
    source: ev.source,
    title: ev.title ?? ev.item_key ?? ev.event_key,
    badge,
    glyphStatus,
    detail,
    timestampUnixSecs: ev.received_unix_secs,
    track,
  };
}

function buildPreLeadExit(ev: FlowEvent): PreLeadExitRow | null {
  switch (ev.disposition) {
    case "intake_failed":
      return makeExit(ev, "Intake failed", "error", "Failed at Event intake", ["failed", "todo", "todo", "todo", "todo"]);

    case "lead_failed":
      return makeExit(ev, "Lead failed", "error", "Failed at Lead · start or send attempts exhausted", ["done", "failed", "todo", "todo", "todo"], true);

    case "dismissed":
      return makeExit(ev, eventStatusMeta(ev.disposition).label, "ended", "Dismissed from Lead queue", PRE_LEAD_EXIT_TRACK, true);

    case "ignored_paused":
      return makeExit(ev, eventStatusMeta(ev.disposition).label, "ended", "Pre-Lead exit · arrived while Flow was paused", PRE_LEAD_EXIT_TRACK);

    case "seeded":
      return makeExit(ev, eventStatusMeta(ev.disposition).label, "ended", "Pre-Lead exit · existing head seeded without Lead", PRE_LEAD_EXIT_TRACK);

    default:
      return null;
  }
}

function appendEvent(map: Map<string, FlowEvent[]>, key: string, ev: FlowEvent): void {
  const list = map.get(key) ?? [];
  list.push(ev);
  map.set(key, list);
}

function pairTriggerIntakes(
  intakes: readonly FlowEvent[],
  decisions: readonly FlowEvent[],
  matched: Map<string, FlowEvent[]>,
): void {
  let cursor = 0;

  for (const dec of decisions) {
    if (cursor < intakes.length && intakes[cursor].received_unix_secs <= dec.received_unix_secs) {
      matched.set(dec.event_key, [intakes[cursor]]);
      cursor += 1;
    }
  }
}

function applyServerMatches(
  chronological: readonly FlowEvent[],
  intakeByEventKey: ReadonlyMap<string, FlowEvent>,
  matched: Map<string, FlowEvent[]>,
): { claimed: Set<string>; matchedDecisions: Set<string> } {
  const claimed = new Set<string>();
  const matchedDecisions = new Set<string>();

  for (const ev of chronological) {
    if (!isLeadDecisionDisposition(ev.disposition)) continue;
    const keys = matchedKeysOfEvent(ev);
    if (keys.length === 0) continue;

    matchedDecisions.add(ev.event_key);
    const loaded: FlowEvent[] = [];

    for (const k of keys) {
      claimed.add(k);
      const intake = intakeByEventKey.get(k);
      if (intake) loaded.push(intake);
    }

    if (loaded.length > 0) matched.set(ev.event_key, loaded);
  }

  return { claimed, matchedDecisions };
}

function matchIntakeToDecisions(
  chronological: readonly FlowEvent[],
  unresolvedEventKeys: ReadonlySet<string>,
): Map<string, FlowEvent[]> {
  const intakeByEventKey = new Map<string, FlowEvent>();
  const matched = new Map<string, FlowEvent[]>();

  for (const ev of chronological) {
    if (isIntakeDisposition(ev.disposition) && !unresolvedEventKeys.has(ev.event_key)) {
      intakeByEventKey.set(ev.event_key, ev);
    }
  }

  // Honor server-paired handoff keys first so decisions never steal newer intakes across the 100-event page boundary.
  const { claimed, matchedDecisions } = applyServerMatches(chronological, intakeByEventKey, matched);
  const intakeByKey = new Map<string, FlowEvent[]>();
  const decisionsByTrigger = new Map<string, FlowEvent[]>();

  for (const ev of chronological) {
    const key = itemKeyOfEvent(ev);
    if (key && intakeByEventKey.has(ev.event_key) && !claimed.has(ev.event_key)) {
      appendEvent(intakeByKey, key, ev);
    }

    const triggerKey = triggerKeyOf(ev);
    if (triggerKey && isLeadDecisionDisposition(ev.disposition) && !matchedDecisions.has(ev.event_key) && ev.matched_intake_key === undefined) {
      appendEvent(decisionsByTrigger, triggerKey, ev);
    }
  }

  // Fallback 1-to-1 chronological pairing only when server-side matched_intake_key is absent (e.g. legacy DB without lead_queue).
  for (const [triggerKey, decisions] of decisionsByTrigger) {
    pairTriggerIntakes(intakeByKey.get(triggerKey) ?? [], decisions, matched);
  }

  return matched;
}

function groupLinkedEvents(
  events: readonly FlowEvent[],
  unresolvedEventKeys: ReadonlySet<string>,
): { byKey: Map<string, FlowEvent[]>; matchedIntake: Map<string, FlowEvent[]> } {
  const byKey = new Map<string, FlowEvent[]>();
  const chronological = [...events]
    .reverse()
    .sort((a, b) => a.received_unix_secs - b.received_unix_secs);

  for (const ev of chronological) {
    const key = itemKeyOfEvent(ev);
    if (key) appendEvent(byKey, key, ev);
  }

  const matchedIntake = matchIntakeToDecisions(chronological, unresolvedEventKeys);

  // Pull every loaded matched intake record from triggerKey into the tracked thread when a cross-item follow-up links B -> A.
  for (const ev of chronological) {
    if (ev.disposition !== "lead_followup") continue;
    const trackedKey = itemKeyOfEvent(ev);
    const triggerKey = ev.trigger_key;
    if (!trackedKey || !triggerKey || trackedKey === triggerKey) continue;

    const intakes = matchedIntake.get(ev.event_key);
    if (!intakes?.length) continue;

    const target = byKey.get(trackedKey) ?? [];
    const seen = new Set(target.map((e) => e.event_key));
    const additions = intakes.filter((intake) => !seen.has(intake.event_key));
    if (additions.length === 0) continue;

    const merged = [...target, ...additions];
    merged.sort((a, b) => a.received_unix_secs - b.received_unix_secs);
    byKey.set(trackedKey, merged);
  }

  return { byKey, matchedIntake };
}

export function buildFlowMachine(
  snapshot: FlowSnapshot,
  swarmSnapshot: Snapshot | null,
): FlowMachineModel {
  const unresolvedEventKeys = new Set([
    ...snapshot.pending_events.map((ev) => ev.event_key),
    ...snapshot.sent_events.map((ev) => ev.event_key),
    ...snapshot.events.filter((ev) => ev.unresolved === true).map((ev) => ev.event_key),
  ]);
  const { byKey: eventsByItem, matchedIntake } = groupLinkedEvents(snapshot.events, unresolvedEventKeys);
  const leadStatus = leadChairLiveStatus(snapshot.lead_session_id, swarmSnapshot);

  const sentRows = snapshot.sent_events.map((ev) =>
    buildSentRow(ev, eventsByItem.get(ev.item_key) ?? [], snapshot.now_unix_secs, snapshot.paused, leadStatus),
  );
  const pendingRows: PendingMachineRow[] = [
    ...snapshot.pending_events.map((ev) => buildPendingRow(ev, eventsByItem.get(ev.item_key) ?? [])),
    ...sentRows,
  ];
  const totalSent = sentCount(snapshot);
  const loadedStalled = sentRows.filter((row) => row.stalled).length;
  // sent_events is newest-first; combine server-counted stale rows with page-tail extrapolation when Lead is idle.
  const offPageStalled = sentRows.at(-1)?.stalled ? Math.max(0, totalSent - sentRows.length) : 0;
  const stalledCount = leadStatus === "idle"
    ? Math.max(loadedStalled + offPageStalled, snapshot.sent_stale_total)
    : 0;

  const preLeadExits: PreLeadExitRow[] = [];
  const decisionRows: DecisionMachineRow[] = [];

  for (const item of snapshot.items) {
    decisionRows.push(buildChatDecisionRow(item, eventsByItem.get(item.item_key) ?? [], swarmSnapshot, matchedIntake));
  }

  for (const ev of snapshot.events) {
    const exit = buildPreLeadExit(ev);
    if (exit) {
      preLeadExits.push(exit);
      continue;
    }

    const key = itemKeyOfEvent(ev) ?? ev.event_key;
    const row = buildLeadDecisionRow(ev, key, eventsByItem.get(key) ?? [ev], matchedIntake);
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
    preLeadExits,
    decisionRows,
    counts,
    leadStatus,
    pendingCount: pendingCount(snapshot),
    sentCount: totalSent,
    stalledCount,
    sentCapped: snapshot.sent_capped,
    itemsTotal: itemsTotal(snapshot),
    eventsLoaded: snapshot.events.length,
    eventsTotal: eventsTotal(snapshot),
    eventsCapped: snapshot.events_capped,
  };
}
