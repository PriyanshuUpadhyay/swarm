// The version-1 page projection in paperclip-flow/STATE.md, not the state-file types.
export type FlowSnapshot = {
  version: 1;
  now_unix_secs: number;
  day_start_unix_secs: number;
  config: { repo: string; base_branch: string; paperclip_web_url: string; tree_task_limit: number } | null;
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
  state: "ok" | "down" | "refused" | "no_data" | "not_set_up";
  last_good_read_unix_secs: number | null;
  last_error: string | null;
};

export type FlowChild = {
  issue_id: string;
  issue_key: string;
  title: string;
  status: string;
  blocked_by: string[];
  run_id: string | null;
  paperclip_url: string | null;
};

export type FlowTree = {
  parent_issue_id: string;
  issue_key: string;
  title: string;
  paperclip_url: string | null;
  lead_run_id: string | null;
  lead_result: {
    kind: "working" | "made" | "incomplete" | "no_task" | "limit_reached";
    tasks: number;
    limit: number;
    reason: string | null;
  };
  children: FlowChild[];
  read_unix_secs: number;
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
};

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
  | { kind: "resolve"; id: string; choice: ResolveChoice };
export type FlowControlResult = FlowSnapshot & {
  report?: {
    groups_stopped: string[];
    not_proved: string[];
    pause: "paused" | "sent_unconfirmed" | "not_sent" | "failed";
  } | { notice: string };
};

export const isOpenNeed = (need: FlowNeed) => need.handled_unix_secs === null && need.newer_run_id === null;
export const flowCount = (count: number) => count.toLocaleString("en-US");

export function flowBlockers(snapshot: FlowSnapshot) {
  const keys = new Map<string, string>();
  const waits = new Map<string, Set<string>>();
  const blockedBy = new Map<string, string[]>();
  const needs = new Set<string>();
  for (const run of snapshot.runs ?? []) {
    if (run.issue_id && run.issue_key) keys.set(run.issue_id, run.issue_key);
  }
  for (const need of snapshot.needs ?? []) {
    if (need.issue_key) keys.set(need.issue_id, need.issue_key);
    if (isOpenNeed(need)) needs.add(need.issue_id);
  }
  const children = snapshot.trees.flatMap((tree) => {
    keys.set(tree.parent_issue_id, tree.issue_key);
    return tree.children;
  });
  const resolved = new Set<string>();
  for (const child of children) {
    keys.set(child.issue_id, child.issue_key);
    if (child.status === "done" || child.status === "cancelled") resolved.add(child.issue_id);
  }
  for (const child of children) {
    if (resolved.has(child.issue_id)) continue;
    const blockers = child.blocked_by.filter((id) => !resolved.has(id));
    blockedBy.set(child.issue_id, blockers);
    for (const id of blockers) {
      const waiting = waits.get(id) ?? new Set<string>();
      waiting.add(child.issue_id);
      waits.set(id, waiting);
    }
  }
  return { keys, needs, waits, blockedBy };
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
        error: paperclip.last_error,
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
