// Swarm-native Flow wire types (`GET /api/flow`, `GET/POST /api/flow/setup`).

import type { Status } from "./nav";

export type FlowConfigSummary = {
  repo: string;
  base_branch: string;
};

export type FlowBridgeState = {
  running: boolean;
  listen_url: string;
};

export type FlowItemStatus =
  | "starting"
  | "open"
  | "waiting"
  | "replied"
  | "done"
  | "skipped"
  | "start_failed"
  | "delivery_failed"
  | "send_unconfirmed"
  | "missing"
  | "ended_empty";

export type FlowItem = {
  item_key: string;
  source: string;
  status: FlowItemStatus | (string & {});
  delivery_pending?: boolean;
  holding_worker_ids?: string[];
  title: string | null;
  swarm_session_id: string | null;
  swarm_workspace: string | null;
  swarm_role: string | null;
  source_url: string | null;
  draft_pr_url: string | null;
  created_unix_secs: number;
  replied_unix_secs: number | null;
};

export type FlowEvent = {
  event_key: string;
  item_key: string | null;
  trigger_key: string | null;
  matched_intake_key?: string | null;
  matched_intake_keys?: string[];
  unresolved?: boolean;
  source: string;
  received_unix_secs: number;
  disposition: string;
  title: string | null;
};

export type FlowPendingEventStatus = "pending" | "starting";

export type FlowPendingEvent = {
  event_key: string;
  item_key: string;
  source: string;
  title: string;
  status: FlowPendingEventStatus | (string & {});
  created_unix_secs: number;
};

export type FlowSentEvent = Omit<FlowPendingEvent, "status"> & {
  status: string;
  delivered_unix_secs: number | null;
  stale?: boolean;
};

export type FlowSnapshot = {
  version: 2;
  now_unix_secs: number;
  configured: boolean;
  paused: boolean;
  lead_session_id: string | null;
  waiting_total: number;
  items_total: number;
  pending_total: number;
  sent_total: number;
  sent_stale_total: number;
  sent_capped: boolean;
  events_total: number;
  events_capped: boolean;
  config: FlowConfigSummary | null;
  bridge: FlowBridgeState;
  items: FlowItem[];
  pending_events: FlowPendingEvent[];
  sent_events: FlowSentEvent[];
  events: FlowEvent[];
};

export type SetupRow = {
  id: string;
  title: string;
  state: "ok" | "needs_action" | "waiting";
  detail: string;
  action: { step: string; label: string };
};

export type SetupPrefill = {
  composio_bin: string;
  composio_project: string;
  project_cwd: string;
  repo: string;
  base_branch: string;
  slack_role: string;
  linear_role: string;
  github_role: string;
  monitor_role: string;
  slack_enabled: boolean;
  slack_team_id: string;
  slack_workspace_url: string;
  slack_user_id: string;
  slack_mention_names: string;
  slack_draft_dm_channel_id: string;
  slack_ignore_own_messages: boolean;
  github_enabled: boolean;
  github_username: string;
  github_trigger_on_review_requested: boolean;
  github_trigger_on_assigned: boolean;
  github_poll_interval_secs: number;
  linear_enabled: boolean;
  linear_team_id: string;
  linear_label_id: string;
  linear_label_name: string;
  linear_poll_interval_secs: number;
  monitor_enabled: boolean;
  monitor_channel_ids: string;
  monitor_include_patterns: string;
  monitor_exclude_patterns: string;
  monitor_reply_in_thread: boolean;
  monitor_poll_interval_secs: number;
  prompts_dir: string;
  prompt_files: string[];
};

export type SetupReadResponse = {
  rows: SetupRow[];
  prefill: SetupPrefill;
};

export type SlackDetected = {
  team_id: string;
  workspace_url: string;
  user_id: string;
  mention_name: string;
  draft_dm_channel_id: string;
};

export type SetupStep = { step: string } & Record<string, string | string[] | boolean | number>;

export type FlowStepResult = FlowSnapshot & {
  report?: {
    notice?: string;
    detected?: SlackDetected;
  };
};

export function flowCount(n: number): string {
  return n > 99 ? "99+" : String(n);
}

export function waitingCount(snapshot: FlowSnapshot | null): number | null {
  if (!snapshot) return null;
  return snapshot.waiting_total;
}

export function sourceLabel(source: string): string {
  switch (source) {
    case "slack_mention": return "Slack";
    case "slack_monitor": return "Monitor";
    case "github_pr": return "GitHub PR";
    case "linear": return "Linear";
    default: return source.replaceAll("_", " ");
  }
}

export function shortWorkspace(path: string | null): string | null {
  if (!path) return null;
  const parts = path.split("/").filter(Boolean);
  const wt = parts.lastIndexOf("wt");
  if (wt > 0 && wt < parts.length - 1) return `${parts[wt - 1]}/wt/${parts[wt + 1]}`;
  return parts[parts.length - 1] ?? path;
}

type StatusMeta = { status: Status; label: string };

const ITEM_GLYPHS: Record<FlowItemStatus, StatusMeta> = {
  starting: { status: "working", label: "Starting" },
  open: { status: "working", label: "Running" },
  waiting: { status: "blocked", label: "Needs input" },
  replied: { status: "done", label: "Delivered" },
  done: { status: "done", label: "Done" },
  skipped: { status: "done", label: "Skipped" },
  start_failed: { status: "error", label: "start failed" },
  delivery_failed: { status: "error", label: "delivery failed" },
  send_unconfirmed: { status: "blocked", label: "Send unconfirmed" },
  missing: { status: "error", label: "missing" },
  ended_empty: { status: "error", label: "ended empty" },
};

const ITEM_GLYPH_MAP: ReadonlyMap<string, StatusMeta> = new Map(Object.entries(ITEM_GLYPHS));

export function itemGlyph(status: FlowItem["status"]): { status: Status | "idle"; label: string } {
  return ITEM_GLYPH_MAP.get(status) ?? { status: "idle", label: status };
}

export const SKIP_PREFIX = "lead_skipped:";

const shownTotal = (total: number, list: readonly unknown[]) => Math.max(total, list.length);

export function pendingCount(snapshot: FlowSnapshot): number {
  return shownTotal(snapshot.pending_total, snapshot.pending_events);
}

export function sentCount(snapshot: FlowSnapshot): number {
  return shownTotal(snapshot.sent_total, snapshot.sent_events);
}

export function itemsTotal(snapshot: FlowSnapshot): number {
  return shownTotal(snapshot.items_total, snapshot.items);
}

export function eventsTotal(snapshot: FlowSnapshot): number {
  return shownTotal(snapshot.events_total, snapshot.events);
}

export function queueChipText(pending: number, sent: number): string {
  if (pending > 0 && sent > 0) return `${pending} pending · ${sent} sent`;
  if (pending > 0) return `${pending} pending`;
  return `${sent} sent`;
}

export function pendingStatusMeta(status: FlowPendingEvent["status"]): StatusMeta {
  switch (status) {
    case "pending": return { status: "blocked", label: "Queued for Lead" };
    case "starting": return { status: "working", label: "Starting Lead" };
    default: return { status: "ended", label: status.replaceAll("_", " ") };
  }
}

// Handles dispositions from flow_ctl.py, flow_intake.py, flow_github.py, flow_lead.py, and src/serve/flow.rs
// (plus legacy review_chat_starting rows).
export function eventStatusMeta(disposition: string): StatusMeta & { detail: string | null } {
  if (disposition.startsWith(SKIP_PREFIX)) {
    const reason = disposition.slice(SKIP_PREFIX.length).trim();
    return { status: "done", label: "Skipped", detail: reason || null };
  }

  switch (disposition) {
    case "sent_to_lead": return { status: "done", label: "Sent to Lead", detail: null };
    case "lead_unconfirmed": return { status: "blocked", label: "Send to Lead unconfirmed", detail: "Check the Lead session." };
    case "lead_failed": return { status: "error", label: "Delivery failed", detail: null };
    case "dismissed": return { status: "ended", label: "Dismissed", detail: null };
    case "lead_spawned": return { status: "done", label: "Chat spawned", detail: null };
    case "lead_followup": return { status: "done", label: "Follow-up sent", detail: null };
    case "lead_notified_dm": return { status: "done", label: "Notify DM", detail: null };
    case "ignored_paused": return { status: "ended", label: "Ignored (paused)", detail: null };
    case "seeded": return { status: "ended", label: "Seeded", detail: null };
    case "intake_failed": return { status: "error", label: "Intake failed", detail: null };
    case "review_chat_starting": return { status: "done", label: "Review started", detail: null };
    default: return { status: "ended", label: disposition.replaceAll("_", " "), detail: null };
  }
}

export type SetupSummary = {
  state: "checking" | "error" | "ready" | "needs_action";
  openCount: number;
  total: number;
  failingTitles: string[];
};

export function allChecksPassText(total: number): string {
  return `All ${total} checks pass`;
}

export function setupSummary(rows: SetupRow[] | null, notSetUp: boolean, readFailed: boolean): SetupSummary {
  if (readFailed) {
    return { state: "error", openCount: 0, total: rows?.length ?? 0, failingTitles: [] };
  }
  if (!rows) {
    return { state: "checking", openCount: 0, total: 0, failingTitles: [] };
  }

  const failing = rows.filter((row) => row.state !== "ok");
  const openCount = failing.length;
  const ready = openCount === 0 && !notSetUp;

  return {
    state: ready ? "ready" : "needs_action",
    openCount,
    total: rows.length,
    failingTitles: failing.map((row) => row.title),
  };
}

export type StatusBoxTone = "neutral" | "waiting" | "failed";

export type StatusBoxSummary = {
  status: Status;
  tone: StatusBoxTone;
  value: string;
  detail: string;
  actionHint?: string;
  monoDetail?: boolean;
};

const MAX_BOX_TITLES = 2;

export function setupBoxProps(summary: SetupSummary, expanded: boolean): StatusBoxSummary {
  switch (summary.state) {
    case "ready":
      return {
        status: "done",
        tone: "neutral",
        value: allChecksPassText(summary.total),
        detail: expanded ? "Showing setup steps below" : "Click to inspect or edit",
        actionHint: expanded ? "Hide" : "Configure",
      };

    case "error":
      return {
        status: "error",
        tone: "failed",
        value: "Check failed",
        detail: "Could not read local Flow setup",
        actionHint: "Retry below",
      };

    case "checking":
      return {
        status: "working",
        tone: "neutral",
        value: "Checking setup…",
        detail: "Probing local tools and bridge",
        actionHint: "Inspecting",
      };

    case "needs_action":
      return {
        status: "blocked",
        tone: "waiting",
        value: summary.openCount > 0 ? `${summary.openCount} of ${summary.total} need setup` : "Not configured",
        detail: summary.failingTitles.slice(0, MAX_BOX_TITLES).join(" · ") || "Complete the steps below",
        actionHint: "Fix below",
      };
  }
}

export function bridgeBoxProps(snapshot: FlowSnapshot): StatusBoxSummary {
  if (snapshot.paused) {
    return { status: "blocked", tone: "waiting", value: "Paused", detail: "Polling & queue held; mentions skipped" };
  }
  if (snapshot.bridge.running) {
    return { status: "done", tone: "neutral", value: "Running", detail: snapshot.bridge.listen_url, monoDetail: true };
  }
  if (snapshot.configured) {
    return { status: "error", tone: "failed", value: "Stopped", detail: "Open Bridge & listener in Setup" };
  }
  return { status: "ended", tone: "neutral", value: "Not installed", detail: "Finish Setup to start bridge" };
}

export function queueBoxProps(snapshot: FlowSnapshot): StatusBoxSummary {
  const total = pendingCount(snapshot);
  if (total === 0) {
    const unconfirmed = snapshot.events.find((ev) => ev.disposition === "lead_unconfirmed");
    if (unconfirmed) {
      const meta = eventStatusMeta(unconfirmed.disposition);
      return { status: meta.status, tone: "waiting", value: meta.label, detail: meta.detail ?? "" };
    }
    return {
      status: "done",
      tone: "neutral",
      value: "Queue clear",
      detail: snapshot.events.length > 0 ? `${snapshot.events.length} recent events` : "No events yet",
    };
  }

  const starting = snapshot.pending_events.filter((ev) => ev.status === "starting").length;
  if (starting > 0 && starting === total) {
    return { status: "working", tone: "neutral", value: `${starting} starting`, detail: "Starting Flow Lead chat" };
  }

  return {
    status: "blocked",
    tone: "waiting",
    value: `${total} pending`,
    detail: snapshot.paused ? "Held while Flow is paused" : "Waiting for Flow Lead",
  };
}

function sentSummaryBox(sent: number, stalledCount: number, paused: boolean, leadBlocked: boolean): StatusBoxSummary {
  if (leadBlocked) {
    return {
      status: "blocked",
      tone: "waiting",
      value: `${sent} waiting on Lead`,
      detail: "Lead needs input in chat",
    };
  }

  if (stalledCount >= sent) {
    return {
      status: "blocked",
      tone: "waiting",
      value: `${sent} unanswered`,
      detail: paused ? "Flow paused · resend or dismiss" : "Lead idle · resend or dismiss",
    };
  }

  if (stalledCount > 0) {
    return {
      status: "blocked",
      tone: "waiting",
      value: `${sent} sent to Lead`,
      detail: `${stalledCount} unanswered · Lead idle`,
    };
  }

  return {
    status: "working",
    tone: "neutral",
    value: `${sent} sent to Lead`,
    detail: "Awaiting Lead decision",
  };
}

export function queueSummaryBox(snapshot: FlowSnapshot, stalledCount = 0, leadBlocked = false): StatusBoxSummary {
  const pend = pendingCount(snapshot);
  const sent = sentCount(snapshot);

  if (pend > 0 && sent > 0) {
    const detail = snapshot.paused
      ? "Queue held while Flow is paused"
      : leadBlocked
        ? `${pend} queued · Lead needs input`
        : stalledCount > 0
          ? `${pend} queued · ${stalledCount} unanswered`
          : `${pend} queued · ${sent} awaiting Lead`;

    return {
      status: "blocked",
      tone: "waiting",
      value: queueChipText(pend, sent),
      detail,
    };
  }

  if (pend === 0 && sent > 0) {
    return sentSummaryBox(sent, stalledCount, snapshot.paused, leadBlocked);
  }

  if (pend === 0 && snapshot.sent_capped) {
    return {
      status: "blocked",
      tone: "waiting",
      value: "Queue capped",
      detail: "Older handoffs omitted at scan cap",
    };
  }

  return queueBoxProps(snapshot);
}

const RECENT_FAILURE_WINDOW_SECS = 24 * 60 * 60;

export function chatsBoxProps(items: FlowItem[], waitingTotal: number, nowUnixSecs: number): StatusBoxSummary {
  let running = 0;
  let recentFailed = 0;
  let totalFailed = 0;
  let unconfirmed = 0;
  for (const item of items) {
    if (item.status === "send_unconfirmed") unconfirmed++;
    const kind = itemGlyph(item.status).status;
    if (kind === "working") running++;
    if (kind === "error") {
      totalFailed++;
      if (nowUnixSecs - item.created_unix_secs <= RECENT_FAILURE_WINDOW_SECS) recentFailed++;
    }
  }

  const recent = items.length === 1 ? "1 recent chat" : `${items.length} recent chats`;
  if (waitingTotal > 0) {
    return { status: "blocked", tone: "waiting", value: `${waitingTotal} need input`, detail: recent };
  }
  if (unconfirmed > 0) {
    return { status: "blocked", tone: "waiting", value: `${unconfirmed} unconfirmed`, detail: "Check the chat sessions." };
  }

  if (running > 0) {
    const detail = recentFailed > 0 ? `${recentFailed} failed (24h) · ${recent}` : recent;
    return { status: "working", tone: "neutral", value: `${running} running`, detail };
  }
  if (recentFailed > 0) {
    return { status: "error", tone: "failed", value: `${recentFailed} failed (24h)`, detail: recent };
  }
  if (items.length > 0) {
    return {
      status: "done",
      tone: "neutral",
      value: totalFailed > 0 ? "No active chats" : `${items.length} finished`,
      detail: totalFailed > 0 ? `${recent} (${totalFailed} older failed)` : "All recent chats finished",
    };
  }
  return { status: "ended", tone: "neutral", value: "No chats yet", detail: "Waiting for Slack, PR, or Linear" };
}
