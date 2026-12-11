// 5-stage row builders for Triggered chats and inline Lead decisions (Notify DM / Lead skip).

import type { Snapshot } from "./api";
import { shortWorkspace, sourceLabel, type FlowEvent, type FlowItem } from "./flow";
import {
  workersForSession,
  type DecisionMachineRow,
  type FlowWorkerSummary,
  type StageNodeInfo,
  type StageTrack,
} from "./flow-machine-types";
import type { Status } from "./nav";

const SKIP_DISPOSITION_PREFIX = "lead_skipped:";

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
  eventCount: number,
  workers: FlowWorkerSummary[],
  holdingWorkers: FlowWorkerSummary[],
): ChatStatusView {
  const held = holdingWorkers.length > 0;
  return {
    track: ["done", "done", "done", "working", "todo"],
    badge: hasFollowup || eventCount > 1 ? "Follow-up" : "Running",
    badgeTone: "neutral",
    glyphStatus: "working",
    detail: ["Running", wt, held ? `held by ${holdingWorkers[0].id}` : null].filter(Boolean).join(" · "),
    chatHeadline: wt ?? "Worktree chat",
    chatDetail: workers.length > 0 ? `Running · ${workers.length} child pane${workers.length === 1 ? "" : "s"}` : "Running",
    deliverHeadline: held ? "Held by worker" : "Pending finish",
    deliverDetail: held ? holdingWorkers.map((w) => w.id).join(", ") : "Pending chat finish",
    deliverConn: held ? "held" : "next",
    isActive: true,
    isWaiting: false,
    isFailed: false,
    isSkipped: false,
  };
}

function describeFailedChat(item: FlowItem): ChatStatusView {
  if (item.status === "delivery_failed") {
    return {
      track: ["done", "done", "done", "done", "failed"],
      badge: "Delivery failed",
      badgeTone: "failed",
      glyphStatus: "error",
      detail: "Self-DM failed after 5 attempts · chat output intact",
      chatHeadline: shortWorkspace(item.swarm_workspace) ?? "Worktree chat",
      chatDetail: "Finished · review intact",
      deliverHeadline: "Delivery failed",
      deliverDetail: "5 self-DM attempts failed",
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
      : "Failed at Chat · no chair found after 180s";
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

function describeFinishedChat(
  item: FlowItem,
  wt: string | null,
  base: Omit<ChatStatusView, "track" | "badge" | "glyphStatus" | "detail">,
): ChatStatusView {
  if (item.status === "replied") {
    return { ...base, track: ["done", "done", "done", "done", "done"], badge: "Delivered", badgeTone: "done", glyphStatus: "done", detail: [wt, item.draft_pr_url ? "Draft PR attached" : "Self-DM replied"].filter(Boolean).join(" · "), chatDetail: "Finished · reply recorded", deliverHeadline: "Delivered (replied)", deliverDetail: item.draft_pr_url ? "Self-DM + Draft PR" : "Self-DM delivered", deliverConn: "DM" };
  }
  if (item.status === "done") {
    return { ...base, track: ["done", "done", "done", "done", "ended"], badge: "Done (DM off)", badgeTone: "skip", glyphStatus: "done", detail: [wt, "Finished without self-DM"].filter(Boolean).join(" · "), chatDetail: "Finished", deliverHeadline: "Done (DM off)", deliverDetail: "Self-DM disabled", deliverConn: "done" };
  }
  return { ...base, track: ["done", "done", "done", "ended", "bypass"], badge: "Skipped (Chair)", badgeTone: "skip", glyphStatus: "ended", detail: "Chair returned skip marker · Deliver bypassed · chat openable", chatHeadline: "Chair returned skip", chatDetail: "ACTION: SKIP · openable", deliverHeadline: "Bypassed", deliverDetail: "No self-DM sent", deliverConn: "skip", isSkipped: true };
}

function describeChatStatus(
  item: FlowItem,
  wt: string | null,
  hasFollowup: boolean,
  eventCount: number,
  workers: FlowWorkerSummary[],
  holdingWorkers: FlowWorkerSummary[],
): ChatStatusView {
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
  switch (item.status) {
    case "starting":
      return { ...base, track: ["done", "done", "done", "working", "todo"], badge: "Starting", glyphStatus: "working", detail: "Starting worktree chat… (no live chat controls yet)", chatHeadline: "Starting session…", chatDetail: "Waiting for session ID", isActive: true };
    case "open":
      return describeOpenChat(wt, hasFollowup, eventCount, workers, holdingWorkers);
    case "waiting":
      return { ...base, track: ["done", "done", "done", "waiting", "todo"], badge: "Needs input", badgeTone: "waiting", glyphStatus: "blocked", detail: ["Waiting for your answer", wt].filter(Boolean).join(" · "), chatHeadline: "Needs your input", chatDetail: "Waiting for your answer", deliverHeadline: "Alert unconfirmed", deliverDetail: "Resumes after answer", deliverConn: "wait", isWaiting: true };
    case "replied":
    case "done":
    case "skipped":
      return describeFinishedChat(item, wt, base);
    case "delivery_failed":
    case "start_failed":
    case "ended_empty":
    case "missing":
      return describeFailedChat(item);
    default:
      return { ...base, track: ["done", "done", "done", "ended", "todo"], badge: item.status.replaceAll("_", " "), glyphStatus: "ended", detail: wt ?? item.item_key };
  }
}

export function buildChatDecisionRow(
  item: FlowItem,
  linked: FlowEvent[],
  swarmSnapshot: Snapshot | null,
): DecisionMachineRow {
  const workers = workersForSession(item.swarm_session_id, swarmSnapshot);
  const holdingWorkers = workers.filter((w) => w.holdsDelivery);
  const wt = shortWorkspace(item.swarm_workspace);
  const hasFollowup = linked.some((e) => e.disposition === "lead_followup");
  const decisionEvents = linked.filter((e) => e.disposition === "lead_spawned" || e.disposition === "lead_followup" || e.disposition === "sent_to_lead");
  const eventCount = Math.max(1, decisionEvents.length || linked.length);
  const view = describeChatStatus(item, wt, hasFollowup, eventCount, workers, holdingWorkers);

  const decisionLabel = hasFollowup ? "Follow up existing chat" : "Spawn worktree chat";
  const stages: StageNodeInfo[] = [
    { step: 1, name: "Event", state: view.track[0], headline: sourceLabel(item.source), detail: eventCount > 1 ? `${eventCount} linked events` : item.item_key, connectorLabel: eventCount > 1 ? `${eventCount} ev` : "sent" },
    { step: 2, name: "Lead", state: view.track[1], headline: "Flow Lead", detail: hasFollowup ? "Matched open session" : "Triaged trigger", connectorLabel: hasFollowup ? "follow" : "spawn" },
    { step: 3, name: "Decision", state: view.track[2], headline: decisionLabel, detail: wt ?? item.item_key, connectorLabel: hasFollowup ? "reopen" : "open" },
    { step: 4, name: "Chat", state: view.track[3], headline: view.chatHeadline, detail: view.chatDetail, connectorLabel: view.deliverConn },
    { step: 5, name: "Deliver", state: view.track[4], headline: view.deliverHeadline, detail: view.deliverDetail },
  ];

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
    sessionId: item.swarm_session_id && item.swarm_session_id !== "seeded" ? item.swarm_session_id : null,
    workspace: wt,
    sourceUrl: item.source_url,
    draftPrUrl: item.draft_pr_url,
    item,
    linkedEvents: linked,
    eventCount,
    workers,
    holdingWorkers,
    isActive: view.isActive,
    isWaiting: view.isWaiting,
    isFailed: view.isFailed,
    isSkipped: view.isSkipped,
  };
}

export function buildLeadDecisionRow(ev: FlowEvent, itemKey: string, linked: FlowEvent[]): DecisionMachineRow | null {
  if (ev.disposition === "lead_notified_dm") {
    const track: StageTrack = ["done", "done", "done", "bypass", "done"];
    const stages: StageNodeInfo[] = [
      { step: 1, name: "Event", state: "done", headline: sourceLabel(ev.source), detail: itemKey, connectorLabel: "sent" },
      { step: 2, name: "Lead", state: "done", headline: "Flow Lead", detail: "Answered directly", connectorLabel: "DM" },
      { step: 3, name: "Decision", state: "done", headline: "Notify DM (no chat)", detail: "Direct self-DM reply", connectorLabel: "skip" },
      { step: 4, name: "Chat", state: "bypass", headline: "Bypassed", detail: "No chat opened", connectorLabel: "DM" },
      { step: 5, name: "Deliver", state: "done", headline: "Self-DM delivered", detail: "Logged in events" },
    ];
    return {
      id: `notify:${ev.event_key}`,
      kind: "notify_dm",
      itemKey,
      source: ev.source,
      title: ev.title ?? itemKey,
      badge: "Notify DM",
      badgeTone: "done",
      glyphStatus: "done",
      detail: "Lead replied directly in self-DM · Chat bypassed",
      timestampUnixSecs: ev.received_unix_secs,
      track,
      stages,
      sessionId: null,
      workspace: null,
      sourceUrl: null,
      draftPrUrl: null,
      item: null,
      linkedEvents: linked,
      eventCount: Math.max(1, linked.length),
      workers: [],
      holdingWorkers: [],
      isActive: false,
      isWaiting: false,
      isFailed: false,
      isSkipped: false,
    };
  }

  if (ev.disposition.startsWith(SKIP_DISPOSITION_PREFIX)) {
    const reason = ev.disposition.slice(SKIP_DISPOSITION_PREFIX.length).trim() || "No action needed";
    const track: StageTrack = ["done", "done", "ended", "bypass", "bypass"];
    const stages: StageNodeInfo[] = [
      { step: 1, name: "Event", state: "done", headline: sourceLabel(ev.source), detail: itemKey, connectorLabel: "sent" },
      { step: 2, name: "Lead", state: "done", headline: "Flow Lead", detail: "Triaged trigger", connectorLabel: "skip" },
      { step: 3, name: "Decision", state: "ended", headline: "Skipped by Lead", detail: reason, connectorLabel: "skip" },
      { step: 4, name: "Chat", state: "bypass", headline: "Bypassed", detail: "No chat opened", connectorLabel: "skip" },
      { step: 5, name: "Deliver", state: "bypass", headline: "Bypassed", detail: "No self-DM sent" },
    ];
    return {
      id: `skip:${ev.event_key}`,
      kind: "lead_skip",
      itemKey,
      source: ev.source,
      title: ev.title ?? itemKey,
      badge: "Skipped (Lead)",
      badgeTone: "skip",
      glyphStatus: "ended",
      detail: `Skipped: ${reason}`,
      timestampUnixSecs: ev.received_unix_secs,
      track,
      stages,
      sessionId: null,
      workspace: null,
      sourceUrl: null,
      draftPrUrl: null,
      item: null,
      linkedEvents: linked,
      eventCount: Math.max(1, linked.length),
      workers: [],
      holdingWorkers: [],
      isActive: false,
      isWaiting: false,
      isFailed: false,
      isSkipped: true,
    };
  }

  return null;
}
