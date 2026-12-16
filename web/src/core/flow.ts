// Swarm-native Flow wire types (`GET /api/flow`, `GET/POST /api/flow/setup`).

import { plural } from "./count";
import type { Status } from "./nav";

export type FlowConfigSummary = {
  repo: string;
  base_branch: string;
  max_concurrent_chats?: number;
  pr_debounce_secs?: number;
};

export type FlowBridgeState = {
  running: boolean;
  listen_url: string;
};

export type FlowItemStatus =
  | "starting"
  | "start_unconfirmed"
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
  can_resend?: boolean;
  title: string | null;
  swarm_session_id: string | null;
  swarm_start_id: string | null;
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
  source: string;
  received_unix_secs: number;
  disposition: string;
  title: string | null;
  can_resend?: boolean;
};

export type FlowResendTarget = { eventKey: string } | { itemKey: string };

export type FlowPendingEventStatus = "debouncing" | "queued" | "dispatching" | "uncertain";

export type FlowPendingEvent = {
  event_key: string;
  item_key: string;
  source: string;
  title: string;
  status: FlowPendingEventStatus | (string & {});
  created_unix_secs: number;
  ready_after_unix_secs: number;
};

export type FlowSnapshot = {
  version: 3;
  now_unix_secs: number;
  configured: boolean;
  paused: boolean;
  waiting_total: number;
  items_total: number;
  pending_total: number;
  events_total: number;
  events_capped: boolean;
  config: FlowConfigSummary | null;
  bridge: FlowBridgeState;
  items: FlowItem[];
  pending_events: FlowPendingEvent[];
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
  max_concurrent_chats: number;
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
  github_ignore_drafts: boolean;
  github_ignore_release_prs: boolean;
  github_debounce_secs: number;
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
  start_unconfirmed: { status: "ended", label: "Start unconfirmed" },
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

export const RULE_SKIP_PREFIX = "rule_skipped:";
export const LEGACY_SKIP_PREFIX = "lead_skipped:";

export function skipReasonOf(disposition: string): string | null {
  if (disposition.startsWith(RULE_SKIP_PREFIX)) {
    return disposition.slice(RULE_SKIP_PREFIX.length).trim();
  }
  if (disposition.startsWith(LEGACY_SKIP_PREFIX)) {
    return disposition.slice(LEGACY_SKIP_PREFIX.length).trim();
  }
  return null;
}

const shownTotal = (total: number, list: readonly unknown[]) => Math.max(total, list.length);

export function pendingCount(snapshot: FlowSnapshot): number {
  return shownTotal(snapshot.pending_total, snapshot.pending_events);
}

export function itemsTotal(snapshot: FlowSnapshot): number {
  return shownTotal(snapshot.items_total, snapshot.items);
}

export function eventsTotal(snapshot: FlowSnapshot): number {
  return shownTotal(snapshot.events_total, snapshot.events);
}

export function pendingStatusMeta(status: FlowPendingEvent["status"]): StatusMeta {
  switch (status) {
    case "debouncing": return { status: "working", label: "Debouncing" };
    case "queued": return { status: "blocked", label: "Queued" };
    case "dispatching": return { status: "working", label: "Dispatching" };
    case "uncertain": return { status: "blocked", label: "Needs confirmation" };
    default: return { status: "ended", label: status.replaceAll("_", " ") };
  }
}

type EventMeta = StatusMeta & { detail?: string };

const EVENT_DISPOSITIONS: ReadonlyMap<string, EventMeta> = new Map<string, EventMeta>([
  ["rule_spawned", { status: "done", label: "Chat spawned" }],
  ["rule_followup", { status: "done", label: "Follow-up sent" }],
  ["rule_superseded", { status: "ended", label: "Superseded" }],
  ["dispatch_failed", { status: "error", label: "Dispatch failed" }],
  ["dismissed", { status: "ended", label: "Dismissed" }],
  ["ignored_paused", { status: "ended", label: "Ignored (paused)" }],
  ["seeded", { status: "ended", label: "Seeded" }],
  ["intake_failed", { status: "error", label: "Intake failed" }],
  // Historical rows from pre-rules SQLite databases.
  ["lead_spawned", { status: "done", label: "Chat spawned" }],
  ["lead_followup", { status: "done", label: "Follow-up sent" }],
  ["lead_notified_dm", { status: "done", label: "Notify DM" }],
  ["queued_for_lead", { status: "blocked", label: "Awaiting resolution (legacy)" }],
  ["sent_to_lead", { status: "done", label: "Sent for routing (legacy)" }],
  ["lead_unconfirmed", { status: "blocked", label: "Send unconfirmed (legacy)", detail: "Check the original session." }],
  ["lead_failed", { status: "error", label: "Delivery failed" }],
  ["review_chat_starting", { status: "done", label: "Review started" }],
]);

// Handles dispositions from flow_rules.py, flow_store.py, flow_intake.py, flow_github.py, and db_actions.rs
// (plus historical lead_* rows from existing local SQLite databases).
export function eventStatusMeta(disposition: string): StatusMeta & { detail: string | null } {
  const skipReason = skipReasonOf(disposition);
  if (skipReason !== null) {
    return { status: "done", label: "Skipped", detail: skipReason || null };
  }

  const found = EVENT_DISPOSITIONS.get(disposition);
  if (found) return { ...found, detail: found.detail ?? null };
  return { status: "ended", label: disposition.replaceAll("_", " "), detail: null };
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

function emptyQueueBox(events: FlowEvent[]): StatusBoxSummary {
  const unconfirmed = events.find((e) => e.disposition === "lead_unconfirmed");
  if (unconfirmed) {
    const meta = eventStatusMeta(unconfirmed.disposition);
    return { status: meta.status, tone: "waiting", value: meta.label, detail: meta.detail ?? "" };
  }
  if (events.some((e) => e.disposition === "queued_for_lead")) {
    return { status: "blocked", tone: "waiting", value: "Legacy requests", detail: "Awaiting resolution" };
  }
  return {
    status: "done",
    tone: "neutral",
    value: "Queue clear",
    detail: events.length > 0 ? `${events.length} recent events` : "No events yet",
  };
}

export function queueBoxProps(snapshot: FlowSnapshot): StatusBoxSummary {
  const total = pendingCount(snapshot);
  if (total === 0) return emptyQueueBox(snapshot.events);

  let debouncing = 0;
  let dispatching = 0;
  let queued = 0;
  let uncertain = 0;
  for (const ev of snapshot.pending_events) {
    if (ev.status === "debouncing") debouncing++;
    else if (ev.status === "dispatching") dispatching++;
    else if (ev.status === "queued") queued++;
    else if (ev.status === "uncertain") uncertain++;
  }

  if (uncertain === total) {
    return { status: "blocked", tone: "waiting", value: pendingStatusMeta("uncertain").label, detail: "Check Swarm before dismissing" };
  }

  if (dispatching === total) {
    return { status: "working", tone: "neutral", value: `${dispatching} dispatching`, detail: "Applying Flow rules" };
  }

  if (debouncing === total) {
    return {
      status: snapshot.paused ? "blocked" : "working",
      tone: snapshot.paused ? "waiting" : "neutral",
      value: `${debouncing} debouncing`,
      detail: snapshot.paused ? "Held while Flow is paused" : "Coalescing rapid updates",
    };
  }

  if (queued === total) {
    return {
      status: "blocked",
      tone: "waiting",
      value: `${queued} queued`,
      detail: snapshot.paused ? "Held while Flow is paused" : "Waiting for dispatch",
    };
  }

  return mixedQueueBox(snapshot.paused, { total, dispatching, debouncing, queued, uncertain });
}

function mixedQueueBox(
  paused: boolean,
  { total, dispatching, debouncing, queued, uncertain }: Record<FlowPendingEventStatus | "total", number>,
): StatusBoxSummary {
  const working = dispatching > 0 || (!paused && debouncing > 0);
  const detail = dispatching + debouncing + queued + uncertain === total
    ? [
        uncertain && `${uncertain} unconfirmed`,
        dispatching && `${dispatching} dispatching`,
        debouncing && `${debouncing} debouncing`,
        queued && `${queued} queued`,
      ].filter(Boolean).join(" · ")
    : "See the dispatch queue for details";

  return {
    status: working ? "working" : "blocked",
    tone: working ? "neutral" : "waiting",
    value: `${total} pending`,
    detail,
  };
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

  const recent = plural(items.length, "recent chat", false);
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
  if (items.some((item) => item.status === "start_unconfirmed")) {
    return { status: "ended", tone: "neutral", value: ITEM_GLYPHS.start_unconfirmed.label, detail: recent };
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
