// 4-stage row builders for Triggered chats and rule decisions (Rule skip / legacy Notify DM).

import type { Snapshot } from "./api";
import { plural } from "./count";
import {
  itemGlyph,
  LEGACY_SKIP_PREFIX,
  shortWorkspace,
  skipReasonOf,
  sourceLabel,
  type FlowEvent,
  type FlowItem,
} from "./flow";
import {
  CHAT_DECISION_META,
  isChatDecisionDisposition,
  stageNode,
  trackFromStages,
  workersForSession,
  type ChatDecisionMeta,
  type DecisionMachineRow,
  type FlowWorkerSummary,
  type StageNodeInfo,
} from "./flow-machine-types";

type ChatStatusView = Pick<
  DecisionMachineRow,
  "track" | "badge" | "badgeTone" | "glyphStatus" | "detail" | "isActive" | "isWaiting" | "isFailed" | "isSkipped"
> & {
  chatHeadline: string;
  chatDetail: string;
  deliverHeadline: string;
  deliverDetail: string;
  deliverConn: string;
};

type ChatStatusBase = Omit<ChatStatusView, "track" | "badge" | "glyphStatus" | "detail">;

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
    track: ["done", "done", "working", "todo"],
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

function describeFailedChat(status: string, isMonitor: boolean, glyphLabel: string, wt: string | null): ChatStatusView {
  if (status === "delivery_failed") {
    return {
      track: ["done", "done", "done", "failed"],
      badge: isMonitor ? "Delivery unconfirmed" : glyphLabel,
      badgeTone: "failed",
      glyphStatus: "error",
      detail: isMonitor ? "Check the alert thread or your self-DM · no automatic resend" : "Reply delivery failed · chat output intact",
      chatHeadline: wt ?? "Worktree chat",
      chatDetail: "Finished · output intact",
      deliverHeadline: isMonitor ? "Check alert thread" : "Delivery failed",
      deliverDetail: isMonitor ? "No auto-resend" : "Could not read or send self-DM",
      deliverConn: "fail",
      isActive: false,
      isWaiting: false,
      isFailed: true,
      isSkipped: false,
    };
  }

  const detail = status === "start_failed"
    ? "Failed at Chat · session did not start"
    : status === "ended_empty"
      ? "Failed at Chat · chair ended with no new reply"
      : "Failed at Chat · chair session not found";

  return {
    track: ["done", "done", "failed", "todo"],
    badge: glyphLabel,
    badgeTone: "failed",
    glyphStatus: "error",
    detail,
    chatHeadline: glyphLabel,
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

type FinishedChatStatus = "replied" | "done" | "skipped";

function isFinishedChatStatus(status: string): status is FinishedChatStatus {
  return status === "replied" || status === "done" || status === "skipped";
}

function describeFinishedChat(
  status: FinishedChatStatus,
  isMonitor: boolean,
  glyph: ReturnType<typeof itemGlyph>,
  draftPrUrl: string | null,
  wt: string | null,
  base: ChatStatusBase,
): ChatStatusView {
  switch (status) {
    case "replied": {
      const deliveredTarget = isMonitor ? "Reply" : "Self-DM";

      return {
        ...base,
        track: ["done", "done", "done", "done"],
        badge: glyph.label,
        badgeTone: "done",
        glyphStatus: glyph.status,
        detail: [wt, draftPrUrl ? "Draft PR attached" : `${deliveredTarget} delivered`].filter(Boolean).join(" · "),
        chatDetail: "Finished · reply recorded",
        deliverHeadline: "Delivered (replied)",
        deliverDetail: draftPrUrl ? `${deliveredTarget} + Draft PR` : `${deliveredTarget} delivered`,
        deliverConn: isMonitor ? "Sent" : "DM",
      };
    }

    case "done":
      return {
        ...base,
        track: ["done", "done", "done", "ended"],
        badge: "Done (no DM)",
        badgeTone: "skip",
        glyphStatus: glyph.status,
        detail: [wt, "Finished without self-DM"].filter(Boolean).join(" · "),
        chatDetail: "Finished",
        deliverHeadline: "Finished",
        deliverDetail: "No self-DM sent",
        deliverConn: "done",
      };

    case "skipped":
      return {
        ...base,
        track: ["done", "done", "ended", "bypass"],
        badge: "Skipped (Chair)",
        badgeTone: "skip",
        glyphStatus: "ended",
        detail: "Chair returned skip marker · Deliver bypassed · chat openable",
        chatHeadline: "Chair returned skip",
        chatDetail: "ACTION: SKIP · openable",
        deliverHeadline: "Bypassed",
        deliverDetail: "No reply sent",
        deliverConn: "skip",
        isSkipped: true,
      };
  }
}

function describeChatStatus(
  item: FlowItem,
  wt: string | null,
  hasFollowup: boolean,
  workers: FlowWorkerSummary[],
  holdingWorkers: FlowWorkerSummary[],
): ChatStatusView {
  const glyph = itemGlyph(item.status);
  const isMonitor = item.source === "slack_monitor";
  const base: ChatStatusBase = {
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

  if (isFinishedChatStatus(item.status)) {
    return describeFinishedChat(item.status, isMonitor, glyph, item.draft_pr_url, wt, base);
  }
  if (glyph.status === "error") return describeFailedChat(item.status, isMonitor, glyph.label, wt);
  if (item.status === "open") return describeOpenChat(wt, hasFollowup, workers, holdingWorkers);

  if (item.status === "starting") {
    return {
      ...base,
      track: ["done", "done", "working", "todo"],
      badge: glyph.label,
      glyphStatus: glyph.status,
      detail: "Starting worktree chat… (no live chat controls yet)",
      chatHeadline: "Starting session…",
      chatDetail: "Waiting for session ID",
      isActive: true,
    };
  }

  if (item.status === "send_unconfirmed") {
    return {
      ...base,
      track: ["done", "done", "waiting", "todo"],
      badge: glyph.label,
      badgeTone: "waiting",
      glyphStatus: glyph.status,
      detail: "Check the session before sending again.",
      chatHeadline: glyph.label,
      chatDetail: "Check the session",
      deliverConn: "wait",
      isWaiting: true,
    };
  }

  if (item.status === "waiting") {
    return {
      ...base,
      track: ["done", "done", "waiting", "todo"],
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
    track: ["done", "done", "ended", "todo"],
    badge: glyph.label.replaceAll("_", " "),
    glyphStatus: "ended",
    detail: wt ?? item.item_key,
  };
}

const FALLBACK_CHAT_META: ChatDecisionMeta = {
  ruleLabel: "Tracked Swarm chat",
  ruleDetail: "Decision outside event window",
  ruleConn: "open",
};

function chatDecisionMeta(latestDecision: FlowEvent | undefined): ChatDecisionMeta {
  if (latestDecision && isChatDecisionDisposition(latestDecision.disposition)) {
    return CHAT_DECISION_META[latestDecision.disposition];
  }
  return FALLBACK_CHAT_META;
}

export function buildChatDecisionRow(
  item: FlowItem,
  linked: FlowEvent[],
  swarmSnapshot: Snapshot | null,
  hasPending: boolean = false,
): DecisionMachineRow {
  const holdingIds = item.delivery_pending && item.holding_worker_ids?.length
    ? new Set(item.holding_worker_ids)
    : undefined;
  const workers = workersForSession(item.swarm_session_id, swarmSnapshot, holdingIds);
  const holdingWorkers = workers.filter((w) => w.holdsDelivery);
  const wt = shortWorkspace(item.swarm_workspace);

  const chatDecisions = linked.filter((e) => isChatDecisionDisposition(e.disposition));
  const latestDecision = chatDecisions.at(-1);
  const hasFollowup = latestDecision?.disposition === "rule_followup" || latestDecision?.disposition === "lead_followup";
  const eventCount = Math.max(1, chatDecisions.length);
  const view = describeChatStatus(item, wt, hasFollowup, workers, holdingWorkers);
  const meta = chatDecisionMeta(latestDecision);

  const stages: StageNodeInfo[] = [
    stageNode(1, view.track[0], sourceLabel(item.source), eventCount > 1 ? `${eventCount} linked events` : item.item_key, { connectorLabel: eventCount > 1 ? `${eventCount} ev` : "matched" }),
    stageNode(2, view.track[1], meta.ruleLabel, wt ?? meta.ruleDetail, { connectorLabel: meta.ruleConn }),
    stageNode(3, view.track[2], view.chatHeadline, view.chatDetail, { connectorLabel: view.deliverConn }),
    stageNode(4, view.track[3], view.deliverHeadline, view.deliverDetail),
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
    track: trackFromStages(stages),
    stages,
    sessionId: item.swarm_session_id,
    startId: item.swarm_start_id || undefined,
    workspace: wt,
    sourceUrl: item.source_url,
    draftPrUrl: item.draft_pr_url,
    linkedEvents: linked,
    eventCount,
    workers,
    holdingWorkers,
    isActive: view.isActive,
    isWaiting: view.isWaiting,
    isFailed: view.isFailed,
    isSkipped: view.isSkipped,
    canResend: Boolean(item.can_resend) && !hasPending,
  };
}

function makeStandaloneDecision(
  ev: FlowEvent,
  itemKey: string,
  linked: FlowEvent[],
  fields: Pick<DecisionMachineRow, "id" | "kind" | "badge" | "badgeTone" | "glyphStatus" | "detail" | "stages" | "isSkipped">,
): DecisionMachineRow {
  return {
    ...fields,
    track: trackFromStages(fields.stages),
    itemKey,
    source: ev.source,
    title: ev.title ?? itemKey,
    timestampUnixSecs: ev.received_unix_secs,
    sessionId: null,
    workspace: null,
    sourceUrl: null,
    draftPrUrl: null,
    linkedEvents: linked,
    eventCount: 1,
    workers: [],
    holdingWorkers: [],
    isActive: false,
    isWaiting: false,
    isFailed: false,
    canResend: false,
  };
}

export function buildRuleDecisionRow(
  ev: FlowEvent,
  itemKey: string,
  linked: FlowEvent[],
): DecisionMachineRow | null {
  const eventLabel = ev.item_key ?? ev.title ?? sourceLabel(ev.source);
  if (ev.disposition === "lead_notified_dm") {
    const stages: StageNodeInfo[] = [
      stageNode(1, "done", sourceLabel(ev.source), eventLabel, { connectorLabel: "matched" }),
      stageNode(2, "done", "Notify DM (legacy)", "Direct self-DM reply", { connectorLabel: "DM" }),
      stageNode(3, "bypass", "Bypassed", "No chat opened", { connectorLabel: "DM" }),
      stageNode(4, "done", "Self-DM delivered", "Logged in events"),
    ];

    return makeStandaloneDecision(ev, itemKey, linked, {
      id: `notify:${ev.event_key}`,
      kind: "notify_dm",
      badge: "Notify DM",
      badgeTone: "done",
      glyphStatus: "done",
      detail: "Legacy direct self-DM · Chat bypassed",
      stages,
      isSkipped: false,
    });
  }

  const skipReason = skipReasonOf(ev.disposition);
  if (skipReason !== null) {
    const reason = skipReason || "Filtered by rule";
    const isLegacy = ev.disposition.startsWith(LEGACY_SKIP_PREFIX);
    const stages: StageNodeInfo[] = [
      stageNode(1, "done", sourceLabel(ev.source), eventLabel, { connectorLabel: "matched" }),
      stageNode(2, "ended", isLegacy ? "Skipped (legacy)" : "Skipped by rule", reason, { connectorLabel: "skip" }),
      stageNode(3, "bypass", "Bypassed", "No chat opened", { connectorLabel: "skip" }),
      stageNode(4, "bypass", "Bypassed", "No reply sent"),
    ];

    return makeStandaloneDecision(ev, itemKey, linked, {
      id: `skip:${ev.event_key}`,
      kind: "rule_skip",
      badge: isLegacy ? "Skipped (legacy)" : "Skipped (rule)",
      badgeTone: "skip",
      glyphStatus: "ended",
      detail: `Skipped: ${reason}`,
      stages,
      isSkipped: true,
    });
  }

  return null;
}
