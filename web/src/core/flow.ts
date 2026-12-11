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
  | "missing"
  | "ended_empty";

export type FlowItem = {
  item_key: string;
  source: string;
  status: FlowItemStatus | (string & {});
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

export type FlowSnapshot = {
  version: 2;
  now_unix_secs: number;
  configured: boolean;
  paused: boolean;
  lead_session_id: string | null;
  waiting_total: number;
  pending_total: number;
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
  prompts_dir: string;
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

export function waitingItems(snapshot: FlowSnapshot | null): FlowItem[] {
  return snapshot?.items.filter((item) => item.status === "waiting") ?? [];
}

export function waitingCount(snapshot: FlowSnapshot | null): number | null {
  if (!snapshot) return null;
  return snapshot.waiting_total;
}

export function sourceLabel(source: string): string {
  switch (source) {
    case "slack_mention": return "Slack";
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

const ITEM_GLYPHS: Record<FlowItemStatus, { status: Status; label: string }> = {
  starting: { status: "working", label: "Starting" },
  open: { status: "working", label: "Running" },
  waiting: { status: "blocked", label: "Needs input" },
  replied: { status: "done", label: "Delivered" },
  done: { status: "done", label: "Done" },
  skipped: { status: "done", label: "Skipped" },
  start_failed: { status: "error", label: "start failed" },
  delivery_failed: { status: "error", label: "delivery failed" },
  missing: { status: "error", label: "missing" },
  ended_empty: { status: "error", label: "ended empty" },
};

const ITEM_GLYPH_MAP: ReadonlyMap<string, { status: Status; label: string }> = new Map(Object.entries(ITEM_GLYPHS));

export function itemGlyph(status: FlowItem["status"]): { status: Status | "idle"; label: string } {
  return ITEM_GLYPH_MAP.get(status) ?? { status: "idle", label: status };
}

const PENDING_DISPOSITION: Record<FlowPendingEventStatus, string> = {
  pending: "queued_for_lead",
  starting: "starting_lead",
};

const PENDING_DISPOSITION_MAP: ReadonlyMap<string, string> = new Map(Object.entries(PENDING_DISPOSITION));
const PENDING_DISPOSITIONS = new Set(Object.values(PENDING_DISPOSITION));
const SKIP_PREFIX = "lead_skipped:";

export function pendingEvents(snapshot: FlowSnapshot | null): FlowPendingEvent[] {
  return snapshot?.pending_events ?? [];
}

export function completedEvents(snapshot: FlowSnapshot | null): FlowEvent[] {
  if (!snapshot) return [];
  const pendingKeys = new Set(snapshot.pending_events.map((ev) => ev.event_key));
  return snapshot.events.filter((ev) => !pendingKeys.has(ev.event_key) && !PENDING_DISPOSITIONS.has(ev.disposition));
}

export function pendingStatusMeta(status: FlowPendingEvent["status"]): { status: Status; label: string } {
  const disposition = PENDING_DISPOSITION_MAP.get(status);
  if (disposition) {
    const meta = eventStatusMeta(disposition);
    return { status: meta.status, label: meta.label };
  }
  return { status: "ended", label: status.replaceAll("_", " ") };
}

export function eventStatusMeta(disposition: string): { status: Status; label: string; detail: string | null } {
  if (disposition.startsWith(SKIP_PREFIX)) {
    const reason = disposition.slice(SKIP_PREFIX.length).trim();
    return { status: "done", label: "Skipped", detail: reason || null };
  }

  switch (disposition) {
    case "queued_for_lead": return { status: "blocked", label: "Queued for Lead", detail: null };
    case "starting_lead": return { status: "working", label: "Starting Lead", detail: null };
    case "sent_to_lead": return { status: "done", label: "Sent to Lead", detail: null };
    case "lead_failed": return { status: "error", label: "Delivery failed", detail: null };
    case "lead_spawned": return { status: "done", label: "Chat spawned", detail: null };
    case "lead_followup": return { status: "done", label: "Follow-up sent", detail: null };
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
  if (!rows) {
    return { state: readFailed ? "error" : "checking", openCount: 0, total: 0, failingTitles: [] };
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
    return { status: "blocked", tone: "waiting", value: "Paused", detail: "Triggers held until resumed" };
  }
  if (snapshot.bridge.running) {
    return { status: "done", tone: "neutral", value: "Running", detail: snapshot.bridge.listen_url, monoDetail: true };
  }
  if (snapshot.configured) {
    return { status: "error", tone: "failed", value: "Stopped", detail: "Open Bridge & listener in Setup" };
  }
  return { status: "ended", tone: "neutral", value: "Not installed", detail: "Finish Setup to start bridge" };
}

export function queueBoxProps(
  pending: FlowPendingEvent[],
  pendingTotal: number,
  doneCount: number,
  paused: boolean,
): StatusBoxSummary {
  const total = Math.max(pendingTotal, pending.length);
  if (total === 0) {
    return {
      status: "done",
      tone: "neutral",
      value: "Queue clear",
      detail: doneCount > 0 ? `${doneCount} recent events` : "No events yet",
    };
  }

  const starting = pending.filter((ev) => ev.status === "starting").length;
  if (starting > 0 && starting === total) {
    return { status: "working", tone: "neutral", value: `${starting} starting`, detail: "Starting Flow Lead chat" };
  }

  return {
    status: "blocked",
    tone: "waiting",
    value: `${total} pending`,
    detail: paused ? "Held while Flow is paused" : "Waiting for Flow Lead",
  };
}

export function chatsBoxProps(items: FlowItem[], waitingTotal: number): StatusBoxSummary {
  let running = 0;
  let failed = 0;
  for (const item of items) {
    const kind = itemGlyph(item.status).status;
    if (kind === "working") running++;
    if (kind === "error") failed++;
  }

  if (waitingTotal > 0) {
    return { status: "blocked", tone: "waiting", value: `${waitingTotal} need input`, detail: `${items.length} recent chats` };
  }
  if (failed > 0) {
    return { status: "error", tone: "failed", value: `${failed} failed`, detail: `${items.length} recent chats` };
  }
  if (running > 0) {
    return { status: "working", tone: "neutral", value: `${running} running`, detail: `${items.length} recent chats` };
  }
  if (items.length > 0) {
    return { status: "done", tone: "neutral", value: `${items.length} finished`, detail: "All recent chats finished" };
  }
  return { status: "ended", tone: "neutral", value: "No chats yet", detail: "Waiting for Slack, PR, or Linear" };
}
