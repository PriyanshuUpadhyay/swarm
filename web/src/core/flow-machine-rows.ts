// 5-stage row builders for Triggered chats and inline Lead decisions (Notify DM / Lead skip).

import type { Snapshot } from "./api";
import { plural } from "./count";
import {
  itemGlyph,
  SKIP_PREFIX,
  shortWorkspace,
  sourceLabel,
  type FlowEvent,
  type FlowItem,
  type FlowItemStatus,
} from "./flow";
import {
  trackFromStages,
  triggerKeyOfEvent,
  workersForSession,
  type DecisionMachineRow,
  type FlowWorkerSummary,
  type StageNodeInfo,
  type StageTrack,
} from "./flow-machine-types";
import type { Status } from "./nav";

const SEEDED_SESSION_SENTINEL = "seeded";

type ChatStatusView = {
  track: StageTrack;
  badge: string;
  badgeTone: DecisionMachineRow["badgeTone"];
  glyphStatus: Status | "idle";
  detail: string;
  chatHeadline: string;
  chatDetail: string;
  deliverHeadline: string;
  deliverDetail: string;
  deliverConn: string;
  isActive: boolean;
  isWaiting: boolean;
  isFailed: boolean;
  isSkipped: boolean;
};

function describeOpenChat(
  wt: string | null,
  hasFollowup: boolean,
  workers: FlowWorkerSummary[],
  holdingWorkers: FlowWorkerSummary[],
): ChatStatusView {
  const held = holdingWorkers.length > 0;
  const glyph = itemGlyph("open");
  const paneLabel = workers.length > 0 ? `Running · ${plural(workers.length, "child pane")}` : glyph.label;

  return {
    track: ["done", "done", "done", "working", "todo"],
    badge: hasFollowup ? "Follow-up" : glyph.label,
    badgeTone: "neutral",
    glyphStatus: glyph.status,
    detail: [glyph.label, wt, held ? `held by ${holdingWorkers[0].id}` : null].filter(Boolean).join(" · "),
    chatHeadline: wt ?? "Worktree chat",
    chatDetail: paneLabel,
    deliverHeadline: held ? "Held by worker" : "Pending finish",
    deliverDetail: held ? holdingWorkers.map((w) => w.id).join(", ") : "Pending chat finish",
    deliverConn: held ? "held" : "next",
    isActive: true,
    isWaiting: false,
    isFailed: false,
    isSkipped: false,
  };
}

function describeFailedChat(item: FlowItem, wt: string | null): ChatStatusView {
  if (item.status === "delivery_failed") {
    return {
      track: ["done", "done", "done", "done", "failed"],
      badge: "Delivery failed",
      badgeTone: "failed",
      glyphStatus: "error",
      detail: "Reply delivery failed · chat output intact",
      chatHeadline: wt ?? "Worktree chat",
      chatDetail: "Finished · output intact",
      deliverHeadline: "Delivery failed",
      deliverDetail: "Could not read or send self-DM",
      deliverConn: "fail",
      isActive: false,
      isWaiting: false,
      isFailed: true,
      isSkipped: false,
    };
  }

  const badge = item.status === "start_failed" ? "Start failed" : item.status === "ended_empty" ? "Ended empty" : "Missing";
  const detail = item.status === "start_failed"
    ? "Failed at Chat · session did not start"
    : item.status === "ended_empty"
      ? "Failed at Chat · chair ended with no new reply"
      : "Failed at Chat · chair session not found";

  return {
    track: ["done", "done", "done", "failed", "todo"],
    badge,
    badgeTone: "failed",
    glyphStatus: "error",
    detail,
    chatHeadline: badge,
    chatDetail: detail,
    deliverHeadline: "Not delivered",
    deliverDetail: "Chat did not finish",
    deliverConn: "next",
    isActive: false,
    isWaiting: false,
    isFailed: true,
    isSkipped: false,
  };
}

type FinishedChatStatus = Extract<FlowItemStatus, "replied" | "done" | "skipped">;

function describeFinishedChat(
  status: FinishedChatStatus,
  draftPrUrl: string | null,
  wt: string | null,
  base: Omit<ChatStatusView, "track" | "badge" | "glyphStatus" | "detail">,
): ChatStatusView {
  const glyph = itemGlyph(status);

  switch (status) {
    case "replied":
      return {
        ...base,
        track: ["done", "done", "done", "done", "done"],
        badge: glyph.label,
        badgeTone: "done",
        glyphStatus: glyph.status,
        detail: [wt, draftPrUrl ? "Draft PR attached" : "Self-DM replied"].filter(Boolean).join(" · "),
        chatDetail: "Finished · reply recorded",
        deliverHeadline: "Delivered (replied)",
        deliverDetail: draftPrUrl ? "Self-DM + Draft PR" : "Self-DM delivered",
        deliverConn: "DM",
      };

    case "done":
      return {
        ...base,
        track: ["done", "done", "done", "done", "ended"],
        badge: "Done (DM off)",
        badgeTone: "skip",
        glyphStatus: glyph.status,
        detail: [wt, "Finished without self-DM"].filter(Boolean).join(" · "),
        chatDetail: "Finished",
        deliverHeadline: "Done (DM off)",
        deliverDetail: "Self-DM disabled",
        deliverConn: "done",
      };

    case "skipped":
      return {
        ...base,
        track: ["done", "done", "done", "ended", "bypass"],
        badge: "Skipped (Chair)",
        badgeTone: "skip",
        glyphStatus: "ended",
        detail: "Chair returned skip marker · Deliver bypassed · chat openable",
        chatHeadline: "Chair returned skip",
        chatDetail: "ACTION: SKIP · openable",
        deliverHeadline: "Bypassed",
        deliverDetail: "No self-DM sent",
        deliverConn: "skip",
        isSkipped: true,
      };
  }
}

const FINISHED_STATUS = new Map<string, FinishedChatStatus>([
  ["replied", "replied"],
  ["done", "done"],
  ["skipped", "skipped"],
]);

const FAILED_STATUSES = new Set<string>(["delivery_failed", "start_failed", "ended_empty", "missing"]);

function describeChatStatus(
  item: FlowItem,
  wt: string | null,
  hasFollowup: boolean,
  workers: FlowWorkerSummary[],
  holdingWorkers: FlowWorkerSummary[],
): ChatStatusView {
  const glyph = itemGlyph(item.status);
  const base: Omit<ChatStatusView, "track" | "badge" | "glyphStatus" | "detail"> = {
    badgeTone: "neutral",
    chatHeadline: wt ?? "Worktree chat",
    chatDetail: item.swarm_role ? `role: ${item.swarm_role}` : "Swarm session",
    deliverHeadline: "Pending finish",
    deliverDetail: "Pending chat finish",
    deliverConn: "next",
    isActive: false,
    isWaiting: false,
    isFailed: false,
    isSkipped: false,
  };

  const finished = FINISHED_STATUS.get(item.status);
  if (finished) return describeFinishedChat(finished, item.draft_pr_url, wt, base);
  if (FAILED_STATUSES.has(item.status)) return describeFailedChat(item, wt);
  if (item.status === "open") return describeOpenChat(wt, hasFollowup, workers, holdingWorkers);

  if (item.status === "starting") {
    return {
      ...base,
      track: ["done", "done", "done", "working", "todo"],
      badge: glyph.label,
      glyphStatus: glyph.status,
      detail: "Starting worktree chat… (no live chat controls yet)",
      chatHeadline: "Starting session…",
      chatDetail: "Waiting for session ID",
      isActive: true,
    };
  }

  if (item.status === "waiting") {
    return {
      ...base,
      track: ["done", "done", "done", "waiting", "todo"],
      badge: glyph.label,
      badgeTone: "waiting",
      glyphStatus: glyph.status,
      detail: ["Waiting for your answer", wt].filter(Boolean).join(" · "),
      chatHeadline: "Needs your input",
      chatDetail: "Waiting for your answer",
      deliverHeadline: "Alert unconfirmed",
      deliverDetail: "Resumes after answer",
      deliverConn: "wait",
      isWaiting: true,
    };
  }

  return {
    ...base,
    track: ["done", "done", "done", "ended", "todo"],
    badge: glyph.label.replaceAll("_", " "),
    glyphStatus: glyph.status === "idle" ? "ended" : glyph.status,
    detail: wt ?? item.item_key,
  };
}

export function buildChatDecisionRow(
  item: FlowItem,
  linked: FlowEvent[],
  swarmSnapshot: Snapshot | null,
): DecisionMachineRow {
  const workers = workersForSession(item.swarm_session_id, swarmSnapshot);
  // Matches flow_delivery.py: only open and waiting threads are eligible for delivery holds.
  const deliveryEligible = item.status === "open" || item.status === "waiting";
  const holdingWorkers = deliveryEligible ? workers.filter((w) => w.holdsDelivery) : [];
  const wt = shortWorkspace(item.swarm_workspace);

  const chatDecisions = linked.filter((e) => e.disposition === "lead_spawned" || e.disposition === "lead_followup");
  const latestDecision = chatDecisions.at(-1);
  const hasFollowup = latestDecision?.disposition === "lead_followup";
  const eventCount = Math.max(1, chatDecisions.length);
  const view = describeChatStatus(item, wt, hasFollowup, workers, holdingWorkers);

  const linkedTriggerKeys = Array.from(
    new Set(linked.map((e) => triggerKeyOfEvent(e)).filter((k): k is string => Boolean(k))),
  );

  const decisionLabel = hasFollowup ? "Follow up existing chat" : "Spawn worktree chat";
  const stages: StageNodeInfo[] = [
    { step: 1, name: "Event", state: view.track[0], headline: sourceLabel(item.source), detail: eventCount > 1 ? `${eventCount} linked events` : item.item_key, connectorLabel: eventCount > 1 ? `${eventCount} ev` : "sent" },
    { step: 2, name: "Lead", state: view.track[1], headline: "Flow Lead", detail: hasFollowup ? "Matched open session" : "Triaged trigger", connectorLabel: hasFollowup ? "follow" : "spawn" },
    { step: 3, name: "Decision", state: view.track[2], headline: decisionLabel, detail: wt ?? item.item_key, connectorLabel: hasFollowup ? "reopen" : "open" },
    { step: 4, name: "Chat", state: view.track[3], headline: view.chatHeadline, detail: view.chatDetail, connectorLabel: view.deliverConn },
    { step: 5, name: "Deliver", state: view.track[4], headline: view.deliverHeadline, detail: view.deliverDetail },
  ];

  const sessionId = item.swarm_session_id && item.swarm_session_id !== SEEDED_SESSION_SENTINEL
    ? item.swarm_session_id
    : null;

  return {
    id: `chat:${item.item_key}`,
    kind: "chat",
    itemKey: item.item_key,
    source: item.source,
    title: item.title ?? item.item_key,
    badge: view.badge,
    badgeTone: view.badgeTone,
    glyphStatus: view.glyphStatus,
    detail: view.detail,
    timestampUnixSecs: item.replied_unix_secs ?? item.created_unix_secs,
    track: view.track,
    stages,
    sessionId,
    workspace: wt,
    sourceUrl: item.source_url,
    draftPrUrl: item.draft_pr_url,
    linkedEvents: linked,
    linkedTriggerKeys,
    eventCount,
    workers,
    holdingWorkers,
    isActive: view.isActive,
    isWaiting: view.isWaiting,
    isFailed: view.isFailed,
    isSkipped: view.isSkipped,
  };
}

function makeStandaloneDecision(
  ev: FlowEvent,
  itemKey: string,
  linked: FlowEvent[],
  fields: Pick<DecisionMachineRow, "id" | "kind" | "badge" | "badgeTone" | "glyphStatus" | "detail" | "stages" | "isSkipped">,
): DecisionMachineRow {
  const linkedTitle = linked.find((e) => e.title)?.title;

  return {
    ...fields,
    track: trackFromStages(fields.stages),
    itemKey,
    source: ev.source,
    title: ev.title ?? linkedTitle ?? itemKey,
    timestampUnixSecs: ev.received_unix_secs,
    sessionId: null,
    workspace: null,
    sourceUrl: null,
    draftPrUrl: null,
    linkedEvents: linked,
    linkedTriggerKeys: [itemKey],
    eventCount: Math.max(1, linked.length),
    workers: [],
    holdingWorkers: [],
    isActive: false,
    isWaiting: false,
    isFailed: false,
  };
}

export function buildLeadDecisionRow(ev: FlowEvent, itemKey: string, linked: FlowEvent[]): DecisionMachineRow | null {
  if (ev.disposition === "lead_notified_dm") {
    const stages: StageNodeInfo[] = [
      { step: 1, name: "Event", state: "done", headline: sourceLabel(ev.source), detail: itemKey, connectorLabel: "sent" },
      { step: 2, name: "Lead", state: "done", headline: "Flow Lead", detail: "Answered directly", connectorLabel: "DM" },
      { step: 3, name: "Decision", state: "done", headline: "Notify DM (no chat)", detail: "Direct self-DM reply", connectorLabel: "skip" },
      { step: 4, name: "Chat", state: "bypass", headline: "Bypassed", detail: "No chat opened", connectorLabel: "DM" },
      { step: 5, name: "Deliver", state: "done", headline: "Self-DM delivered", detail: "Logged in events" },
    ];

    return makeStandaloneDecision(ev, itemKey, linked, {
      id: `notify:${ev.event_key}`,
      kind: "notify_dm",
      badge: "Notify DM",
      badgeTone: "done",
      glyphStatus: "done",
      detail: "Lead replied directly in self-DM · Chat bypassed",
      stages,
      isSkipped: false,
    });
  }

  if (ev.disposition.startsWith(SKIP_PREFIX)) {
    const reason = ev.disposition.slice(SKIP_PREFIX.length).trim() || "No action needed";
    const stages: StageNodeInfo[] = [
      { step: 1, name: "Event", state: "done", headline: sourceLabel(ev.source), detail: itemKey, connectorLabel: "sent" },
      { step: 2, name: "Lead", state: "done", headline: "Flow Lead", detail: "Triaged trigger", connectorLabel: "skip" },
      { step: 3, name: "Decision", state: "ended", headline: "Skipped by Lead", detail: reason, connectorLabel: "skip" },
      { step: 4, name: "Chat", state: "bypass", headline: "Bypassed", detail: "No chat opened", connectorLabel: "skip" },
      { step: 5, name: "Deliver", state: "bypass", headline: "Bypassed", detail: "No self-DM sent" },
    ];

    return makeStandaloneDecision(ev, itemKey, linked, {
      id: `skip:${ev.event_key}`,
      kind: "lead_skip",
      badge: "Skipped (Lead)",
      badgeTone: "skip",
      glyphStatus: "ended",
      detail: `Skipped: ${reason}`,
      stages,
      isSkipped: true,
    });
  }

  return null;
}
