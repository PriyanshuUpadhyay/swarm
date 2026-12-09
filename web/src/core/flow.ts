// The version-1 page projection in paperclip-flow/STATE.md, not the state-file types.
export type FlowSnapshot = {
  version: 1;
  now_unix_secs: number;
  day_start_unix_secs: number;
  config: { repo: string; base_branch: string; paperclip_web_url: string } | null;
  paperclip: FlowPaperclip;
  trees: FlowTree[];
  stopped: { at_unix_secs: number; paperclip_paused: boolean } | null;
  ignored_while_stopped: number;
  watchdog: {
    last_check_unix_secs: number | null;
    tick_secs: number | null;
    state: "ok" | "stale" | "missing" | "no_data";
  } | null;
  sources: FlowSource[] | null;
  runs: FlowRun[] | null;
  needs: FlowNeed[] | null;
  events: FlowEvent[] | null;
  unavailable: string[];
};

export type FlowPaperclip = {
  state: "ok" | "down" | "refused" | "no_data" | "not_set_up" | "misconfigured";
  last_good_read_unix_secs: number | null;
  last_error: string | null;
};

export type FlowBlocker = {
  issue_id: string;
  issue_key: string;
  status: string;
};

export type FlowChild = {
  issue_id: string;
  issue_key: string;
  title: string;
  status: string;
  blocked_by: FlowBlocker[];
  run_id: string | null;
  paperclip_url: string | null;
};

export type FlowTree = {
  parent_issue_id: string;
  issue_key: string;
  title: string;
  paperclip_url: string | null;
  lead_result: {
    kind: "working" | "made" | "incomplete" | "no_task" | "limit_reached";
    tasks: number;
    limit: number;
    reason: string | null;
  };
  children: FlowChild[];
  read_unix_secs: number;
  stale: boolean;
  truncated: boolean;
};

export type FlowSource = {
  name: string;
  state: string;
  since_unix_secs: number | null;
  last_event_unix_secs: number | null;
  last_error: string | null;
};

export type FlowRunState = "working" | "done" | "blocked" | "stopped" | "not_started";

export type FlowRun = {
  run_id: string;
  issue_id: string | null;
  issue_key: string | null;
  issue_title: string | null;
  parent_issue_id: string | null;
  project_id: string | null;
  repo: string | null;
  base_branch: string | null;
  base_commit: null;
  workspace: string | null;
  start_unix_secs: number;
  cmd_started_unix_secs: number | null;
  deadline_unix_secs: number | null;
  cost_usd: null;
  publish_started_unix_secs: number | null;
  settled: {
    outcome: string;
    cause: string;
    command_result: string;
    publish_result: string | null;
    exit_code: number | null;
    paperclip_status: string | null;
    at_unix_secs: number;
  } | null;
  state: FlowRunState | (string & Record<never, never>);
  paperclip_url: string | null;
};

export type FlowNeed = {
  id: string;
  kind: string;
  issue_id: string;
  run_id: string;
  issue_key: string | null;
  cause: string;
  command_result: string | null;
  exit_code: number | null;
  at_unix_secs: number;
  handled_unix_secs: number | null;
  newer_run_id: string | null;
  resolving?: true;
  stop_claimed?: true;
  stop_settled?: true;
  /** The owner's answer to a held push, while its file exists. */
  push?: FlowPush;
  /** "Start again" made this new task. */
  restarted_issue_key?: string;
  /** When flow-watchdog declines an ask-first request. */
  deadline_unix_secs?: number | null;
  /** The server's kind lists (needs.rs): a held push, and a kind that Start again answers. */
  held_push?: true;
  restartable?: true;
};

export type FlowPush = { state: "pushing" | "failed"; at_unix_secs: number; error: string | null };

export type SetupRow = {
  id: string;
  state: "ok" | "needs_action" | "waiting" | "down" | "unavailable";
  detail: string;
  since_unix_secs: number | null;
  action: { step: string; label: string } | null;
};

/** One `POST /api/flow/setup` body: the row's step and its fields. */
export type SetupStep = { step: string } & Record<string, string | string[] | number>;

export type FlowEvent = {
  at_unix_secs: number;
  source: string;
  delivery_id: string | null;
  verified: boolean;
  filter: string | null;
  duplicate: boolean;
  item_key: string | null;
  sender: string | null;
  action: string | null;
  result: string;
  routine_run_id: string | null;
  issue_id: string | null;
  error: string | null;
};

export const FLOW_ERROR = {
  invalidConfiguration: "invalid_flow_configuration",
  noOpenSourceClosure: "no_open_source_closure",
  stopNotProved: "stop_not_proved",
  stopClaimed: "stop_claimed",
  superseded: "superseded",
  wakeUnknown: "wake_unknown",
  pushRunning: "push_running",
  askNotPending: "ask_not_pending",
  notBlockedYet: "not_blocked_yet",
  runLive: "run_live",
} as const;

export type FlowErrorCode = (typeof FLOW_ERROR)[keyof typeof FLOW_ERROR];

export type HandledRequest = { id: string; handled: boolean };
export type ResolveOffer =
  | { choice: "none"; reason: string }
  | { choice: "no_run" }
  | { choice: "run_started"; routine_run_id: string; issue_id: string };
export type ResolveChoice = Exclude<ResolveOffer["choice"], "none">;
export type FlowControl =
  | { kind: "stop" }
  | { kind: "turn-on" }
  | { kind: "stop-run"; run_id: string }
  | { kind: "resolve"; id: string; choice: ResolveChoice }
  | { kind: "push"; run_id: string; approve: boolean }
  | { kind: "ask"; id: string; approve: boolean }
  | { kind: "start-again"; run_id: string };
export type FlowControlResult = FlowSnapshot & {
  report?: {
    groups_stopped: string[];
    not_proved: string[];
    pause: "paused" | "sent_unconfirmed" | "not_sent" | "failed";
  } | { notice: string } | { new_issue_key: string; notice?: string };
};

export const isOpenNeed = (need: FlowNeed) => need.handled_unix_secs === null && need.newer_run_id === null;

export type NeedAction = "resolve" | "stop-run" | "handled" | "approve-push" | "refuse-push" | "ask-approve" | "ask-decline" | "start-again";

/** The answers of an open entry besides "handled". */
function openActions(need: FlowNeed, run: FlowRun | undefined, pushing: boolean): NeedAction[] {
  if (need.kind === "source_closed" && run?.state === "working") return ["stop-run"];
  if (need.held_push) return pushing ? [] : ["approve-push", "refuse-push"];
  if (need.restartable && run?.settled) return ["start-again"];
  return [];
}

/** The buttons of a Needs-you row. `handled` is "Keep working", "Mark as handled" or "Undo". */
export function needActions(need: FlowNeed, run?: FlowRun): NeedAction[] {
  const open = isOpenNeed(need);
  if (need.kind === "wake_unknown") return open && !need.resolving ? ["resolve"] : [];
  if (need.kind === "ask_first") return open ? ["ask-approve", "ask-decline"] : [];
  const pushing = need.push?.state === "pushing";
  const actions = open ? openActions(need, run, pushing) : [];
  // A restart or a newer run has no Undo; a running push answer is not handled by hand.
  const stopDone = !need.stop_claimed || need.stop_settled;
  const replaced = need.newer_run_id !== null || need.restarted_issue_key !== undefined;
  return stopDone && !replaced && !pushing ? [...actions, "handled"] : actions;
}
export const flowCount = (count: number) => count.toLocaleString("en-US");

export function flowBlockers(snapshot: FlowSnapshot) {
  const waits = new Map<string, Set<string>>();
  const blockedBy = new Map<string, FlowBlocker[]>();
  const needs = new Set(snapshot.needs?.filter(isOpenNeed).map((need) => need.issue_id));

  for (const child of snapshot.trees.flatMap((tree) => tree.children)) {
    if (child.status === "done" || child.status === "cancelled") continue;
    const blockers = child.blocked_by.filter((blocker) => blocker.status !== "done");
    blockedBy.set(child.issue_id, blockers);

    for (const { issue_id } of blockers) {
      const waiting = waits.get(issue_id) ?? new Set<string>();
      waiting.add(child.issue_id);
      waits.set(issue_id, waiting);
    }
  }
  return { needs, waits, blockedBy };
}

export type FlowBlockers = ReturnType<typeof flowBlockers>;

function sameOrder<T>(a: T[] | null, b: T[] | null, same: (x: T, y: T) => boolean) {
  return a === null || b === null ? a === b : a.length === b.length && a.every((item, i) => same(item, b[i]));
}

function changesRows(before: FlowSnapshot, after: FlowSnapshot) {
  return !sameOrder(before.runs, after.runs, (a, b) => a.run_id === b.run_id)
    || !sameOrder(before.needs, after.needs, (a, b) => a.id === b.id && isOpenNeed(a) === isOpenNeed(b)
      && a.stop_claimed === b.stop_claimed && a.stop_settled === b.stop_settled)
    || !sameOrder(before.events, after.events, (a, b) => a.source === b.source && a.delivery_id === b.delivery_id && a.at_unix_secs === b.at_unix_secs);
}

export function flowNotices(snapshot: FlowSnapshot) {
  const { config, unavailable, stopped, watchdog, paperclip } = snapshot;
  const sources = snapshot.sources ?? [];
  const late = watchdog?.state === "stale" || watchdog?.state === "missing" ? watchdog : null;

  return {
    now: snapshot.now_unix_secs,
    layout: {
      header: config && { repo: config.repo, base: config.base_branch },
      noConfig: !config && !unavailable.includes("config"),
      local: unavailable.filter((part) => !["needs", "runs", "events", "paperclip"].includes(part)
        && !part.startsWith("run:") && !part.startsWith("tree:")),
      paperclip: {
        state: paperclip.state,
        ageSince: paperclip.last_good_read_unix_secs,
        error: paperclip.state === "misconfigured" ? paperclip.last_error : null,
      },

      missingRuns: unavailable.some((part) => part.startsWith("run:")),
      missingTrees: unavailable.filter((part) => part.startsWith("tree:")),
      stopped: stopped && {
        ageSince: stopped.at_unix_secs,
        paperclipPaused: stopped.paperclip_paused,
        ignored: snapshot.events === null ? null : snapshot.ignored_while_stopped,
      },
      late: late && { state: late.state, ageSince: late.last_check_unix_secs },

      sources: sources.map(({ name, state }) => ({ name, state })),
      down: sources.filter((source) => source.state === "down" || source.state === "token_refused").map(({ name, state, since_unix_secs, last_error }) => ({
        name, state, ageSince: since_unix_secs, error: last_error || null,
      })),
    },
  };
}

export type FlowNotices = ReturnType<typeof flowNotices>;
export type ReadView = { snapshot: FlowSnapshot | null; readError: boolean };

function flowNoticeLayout(snapshot: FlowSnapshot) {
  // An age occupies one fixed line. Only its presence can change the layout.
  return JSON.stringify(flowNotices(snapshot).layout, (key, value) => key === "ageSince" ? value !== null : value);
}

export function changesLayout(before: ReadView, after: ReadView) {
  if (before.readError !== after.readError) return true;
  if (!before.snapshot || !after.snapshot) return before.snapshot !== after.snapshot;
  const trees = (snapshot: FlowSnapshot) => JSON.stringify(snapshot.trees, (key, value) => key === "read_unix_secs" ? undefined : value);
  return changesRows(before.snapshot, after.snapshot) || trees(before.snapshot) !== trees(after.snapshot)
    || flowNoticeLayout(before.snapshot) !== flowNoticeLayout(after.snapshot);
}

const LOOPBACK_HOSTS = new Set(["127.0.0.1", "localhost", "[::1]", "::1"]);

/** Only loopback http(s) URLs may load in the embedded Paperclip frame. */
export function paperclipFrameUrl(raw: string | null | undefined): string | null {
  if (!raw) return null;
  try {
    const url = new URL(raw);
    if ((url.protocol !== "http:" && url.protocol !== "https:") || !LOOPBACK_HOSTS.has(url.hostname)) return null;
    return url.toString();
  } catch {
    return null;
  }
}

/** Keeps an issue link inside the configured Paperclip loopback origin. */
export function paperclipTargetUrl(base: string | null | undefined, target: string | null | undefined): string | null {
  const baseUrl = paperclipFrameUrl(base);
  if (!baseUrl) return null;
  const targetUrl = paperclipFrameUrl(target);
  if (!targetUrl) return baseUrl;
  return new URL(targetUrl).origin === new URL(baseUrl).origin ? targetUrl : baseUrl;
}
