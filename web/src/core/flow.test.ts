import { describe, expect, it, vi } from "vitest";
import { Api } from "./api";
import { parsePaneId } from "./app-types";
import { FlowFeed } from "./flow-feed";
import {
  bridgeBoxProps,
  chatsBoxProps,
  eventStatusMeta,
  flowCount,
  pendingCount,
  pendingStatusMeta,
  queueBoxProps,
  setupBoxProps,
  setupSummary,
  shortWorkspace,
  sourceLabel,
  waitingCount,
  type FlowSnapshot,
  type SetupRow,
} from "./flow";
import { makeFlowEvent, makeFlowItem, makeFlowSnapshot } from "./flow-fixtures";

function sampleSnapshot(): FlowSnapshot {
  return makeFlowSnapshot({
    now_unix_secs: 1_700_000_200,
    waiting_total: 1,
    pending_total: 1,
    config: { repo: "acme/demo", base_branch: "main", max_concurrent_chats: 3, pr_debounce_secs: 60 },
    items: [
      makeFlowItem({
        item_key: "slack_mention:C1:1",
        source: "slack_mention",
        status: "waiting",
        title: "Slack #eng: fix retry",
        swarm_session_id: "sess-1",
        swarm_workspace: "/tmp/work/demo/wt/fix-retry",
        source_url: "https://acme.slack.com/archives/C1/p1",
        created_unix_secs: 1_700_000_100,
      }),
      makeFlowItem({
        item_key: "github_pr:42",
        source: "github_pr",
        status: "done",
        title: "Review PR #42",
        swarm_session_id: "sess-2",
        swarm_workspace: "/tmp/work/demo/wt/review-42",
        source_url: "https://github.com/acme/demo/pull/42",
        created_unix_secs: 1_700_000_050,
        replied_unix_secs: 1_700_000_150,
      }),
    ],
    pending_events: [
      {
        event_key: "ev-queued",
        item_key: "github_pr:50",
        source: "github_pr",
        title: "PR #50: fix token",
        status: "queued",
        created_unix_secs: 1_700_000_180,
        ready_after_unix_secs: 1_700_000_180,
      },
    ],
    events: [
      makeFlowEvent({
        event_key: "ev-spawned",
        item_key: "github_pr:42",
        source: "github_pr",
        received_unix_secs: 1_700_000_050,
        disposition: "rule_spawned",
        title: "PR #42: add search",
      }),
      makeFlowEvent({
        event_key: "ev-failed",
        item_key: "github_pr:43",
        source: "github_pr",
        received_unix_secs: 1_700_000_060,
        disposition: "dispatch_failed",
        title: "PR #43: flaky test",
      }),
    ],
  });
}

describe("Swarm-native Flow helpers", () => {
  it("counts waiting items for the sidebar badge", () => {
    expect(waitingCount(null)).toBeNull();
    expect(waitingCount(sampleSnapshot())).toBe(1);
    expect(flowCount(105)).toBe("99+");
  });

  it("formats sources and worktree labels", () => {
    expect(sourceLabel("slack_mention")).toBe("Slack");
    expect(sourceLabel("slack_monitor")).toBe("Monitor");
    expect(sourceLabel("github_pr")).toBe("GitHub PR");
    expect(sourceLabel("linear")).toBe("Linear");
    expect(sourceLabel("custom_hook")).toBe("custom hook");
    expect(shortWorkspace("/tmp/work/demo/wt/fix-retry")).toBe("demo/wt/fix-retry");
  });

  it("maps dispatch queue statuses and deterministic + legacy event dispositions", () => {
    const snap = sampleSnapshot();

    expect(pendingCount(snap)).toBe(1);
    expect(pendingCount({ ...snap, pending_total: 60 })).toBe(60);

    expect(pendingStatusMeta("debouncing")).toEqual({ status: "working", label: "Debouncing" });
    expect(pendingStatusMeta("queued")).toEqual({ status: "blocked", label: "Queued" });
    expect(pendingStatusMeta("dispatching")).toEqual({ status: "working", label: "Dispatching" });

    expect(eventStatusMeta("rule_spawned")).toEqual({ status: "done", label: "Chat spawned", detail: null });
    expect(eventStatusMeta("rule_followup")).toEqual({ status: "done", label: "Follow-up sent", detail: null });
    expect(eventStatusMeta("rule_superseded")).toEqual({ status: "ended", label: "Superseded", detail: null });
    expect(eventStatusMeta("dispatch_failed")).toEqual({ status: "error", label: "Dispatch failed", detail: null });
    expect(eventStatusMeta("dismissed")).toEqual({ status: "ended", label: "Dismissed", detail: null });
    expect(eventStatusMeta("rule_skipped: release PR")).toEqual({
      status: "done",
      label: "Skipped",
      detail: "release PR",
    });
    // Legacy SQLite rows still map cleanly.
    expect(eventStatusMeta("lead_skipped: duplicate PR")).toEqual({
      status: "done",
      label: "Skipped",
      detail: "duplicate PR",
    });
    expect(eventStatusMeta("lead_failed")).toEqual({ status: "error", label: "Delivery failed", detail: null });
    expect(eventStatusMeta("lead_unconfirmed")).toEqual({
      status: "blocked", label: "Send unconfirmed (legacy)", detail: "Check the original session.",
    });
    expect(eventStatusMeta("queued_for_lead")).toMatchObject({ status: "blocked", label: "Awaiting resolution (legacy)" });
  });
});

describe("Swarm-native Flow status boxes", () => {
  it("reports a mixed pending queue without assuming any event is queued", () => {
    const [event] = sampleSnapshot().pending_events;
    const mixed = makeFlowSnapshot({
      pending_events: [
        { ...event, status: "dispatching" },
        { ...event, item_key: "github_pr:55", event_key: "next", status: "debouncing", ready_after_unix_secs: event.created_unix_secs + 60 },
      ],
    });
    const uncertain = { ...event, status: "uncertain" };
    expect(queueBoxProps(makeFlowSnapshot({ pending_events: [uncertain] }))).toMatchObject({
      status: "blocked", tone: "waiting", value: "Needs confirmation",
    });
    expect(queueBoxProps(mixed)).toMatchObject({
      status: "working", tone: "neutral", value: "2 pending", detail: "1 dispatching · 1 debouncing",
    });
  });

  it("summarizes setup check health and dashboard status boxes", () => {
    const okRow: SetupRow = {
      id: "workspace",
      title: "3. Workspace & Swarm roles",
      state: "ok",
      detail: "acme/demo",
      action: { step: "workspace", label: "Edit" },
    };

    const badRow: SetupRow = {
      id: "bridge",
      title: "9. Bridge & listener",
      state: "needs_action",
      detail: "bridge stopped",
      action: { step: "bridge_install", label: "Install & start" },
    };

    expect(setupSummary(null, false, false).state).toBe("checking");
    expect(setupSummary(null, false, true).state).toBe("error");
    expect(setupSummary([okRow], false, true).state).toBe("error");
    expect(setupSummary([okRow], true, false).state).toBe("needs_action");

    const ready = setupSummary([okRow], false, false);
    expect(ready).toEqual({ state: "ready", openCount: 0, total: 1, failingTitles: [] });
    expect(setupBoxProps(ready, false).value).toBe("All 1 checks pass");

    const needsAction = setupSummary([okRow, badRow], false, false);
    expect(needsAction).toEqual({
      state: "needs_action",
      openCount: 1,
      total: 2,
      failingTitles: [badRow.title],
    });
    expect(setupBoxProps(needsAction, true).tone).toBe("waiting");

    const snap = sampleSnapshot();
    expect(bridgeBoxProps(snap).value).toBe("Running");
    expect(bridgeBoxProps({ ...snap, paused: true }).value).toBe("Paused");
    expect(queueBoxProps({ ...snap, pending_total: 60 }).value).toBe("60 pending");
    expect(queueBoxProps(snap)).toMatchObject({ value: "1 queued", detail: "Waiting for dispatch" });
    expect(queueBoxProps({ ...snap, pending_events: [], pending_total: 0 }).value).toBe("Queue clear");
    const awaiting = makeFlowEvent({ event_key: "old", source: "linear", received_unix_secs: 1, disposition: "queued_for_lead" });
    expect(queueBoxProps(makeFlowSnapshot({ events: [awaiting] }))).toMatchObject({ status: "blocked", value: "Legacy requests" });
    expect(queueBoxProps({
      ...snap,
      pending_total: 1,
      pending_events: [{ ...snap.pending_events[0], status: "debouncing" }],
    })).toMatchObject({ status: "working", tone: "neutral", value: "1 debouncing" });
    expect(queueBoxProps({
      ...snap,
      pending_total: 1,
      pending_events: [{ ...snap.pending_events[0], status: "dispatching" }],
    })).toMatchObject({ status: "working", tone: "neutral", value: "1 dispatching" });
    const uncertain = { ...snap.events[0], disposition: "lead_unconfirmed" };
    expect(queueBoxProps(makeFlowSnapshot({ events: [uncertain] }))).toMatchObject({ value: "Send unconfirmed (legacy)", tone: "waiting" });

    const now = snap.now_unix_secs;
    const recentFailed = { ...snap.items[0], status: "start_failed", created_unix_secs: now - 3600 };
    const oldFailed = { ...snap.items[0], status: "start_failed", created_unix_secs: now - 7 * 86_400 };
    const running = { ...snap.items[0], status: "open", created_unix_secs: now - 120 };

    expect(chatsBoxProps(snap.items, 1, now).value).toBe("1 need input");
    expect(chatsBoxProps([{ ...running, status: "send_unconfirmed" }], 0, now)).toMatchObject({ value: "1 unconfirmed", tone: "waiting" });
    expect(chatsBoxProps([running, recentFailed], 0, now)).toMatchObject({
      value: "1 running",
      tone: "neutral",
      detail: "1 failed (24h) · 2 recent chats",
    });

    expect(chatsBoxProps([recentFailed], 0, now)).toMatchObject({
      value: "1 failed (24h)",
      tone: "failed",
      detail: "1 recent chat",
    });
    expect(chatsBoxProps([{ ...running, status: "start_unconfirmed" }], 0, now)).toMatchObject({
      value: "Start unconfirmed", tone: "neutral",
    });
    expect(chatsBoxProps([oldFailed], 0, now)).toMatchObject({
      value: "No active chats",
      tone: "neutral",
      detail: "1 recent chat (1 older failed)",
    });
  });
});

describe("FlowFeed visibility & paneId helpers", () => {
  it("requires fresh confirmation before dismissing a now-uncertain event", async () => {
    const snap = sampleSnapshot();
    const [event] = snap.pending_events;
    const posts: unknown[] = [];

    const feed = new FlowFeed(new Api("tok", (_url, init) => {
      if (init?.method === "POST" && typeof init.body === "string") posts.push(JSON.parse(init.body));
      return Promise.resolve(Response.json(snap));
    }));
    const ac = new AbortController();
    let unsubscribe: (() => void) | undefined;
    const ready = new Promise<void>((resolve) => {
      unsubscribe = feed.subscribe(resolve);
    });

    try {
      feed.start(ac.signal, true);
      await ready;
      feed.snapshot = { ...snap, pending_events: [{ ...event, status: "uncertain" }] };
      await feed.dismissEvent(event.event_key, ac.signal, false);
      expect(posts).toEqual([]);

      await feed.dismissEvent(event.event_key, ac.signal, true);
      expect(posts).toEqual([{ event_key: event.event_key, confirm_uncertain: true }]);
    } finally {
      unsubscribe?.();
      ac.abort();
    }
  }, 1_000);

  it("parses pane ids and resumes FlowFeed polling after a tab switch during a write", async () => {
    expect(parsePaneId("sess-1:worker-2")).toEqual({ session: "sess-1", agent: "worker-2" });
    expect(parsePaneId("sess-1")).toBeNull();

    vi.useFakeTimers();
    const doc = new EventTarget();
    let hidden = false;
    Object.defineProperty(doc, "hidden", { get: () => hidden });
    vi.stubGlobal("document", doc);

    let reads = 0;
    let resolvePause: ((res: Response) => void) | undefined;
    const snap = sampleSnapshot();
    const api = new Api("tok", (input) => {
      const path = typeof input === "string" ? input : "";
      if (path.includes("/pause")) return new Promise<Response>((res) => { resolvePause = res; });
      reads += 1;
      return Promise.resolve(new Response(JSON.stringify({ ...snap, now_unix_secs: snap.now_unix_secs + reads * 40 })));
    });

    const ac = new AbortController();
    const feed = new FlowFeed(api);
    feed.start(ac.signal, true);
    await vi.advanceTimersByTimeAsync(0);
    expect(reads).toBe(1);

    const write = feed.pause(ac.signal);
    hidden = true;
    doc.dispatchEvent(new Event("visibilitychange"));
    hidden = false;
    doc.dispatchEvent(new Event("visibilitychange"));
    resolvePause?.(new Response(JSON.stringify({ ...snap, paused: true })));
    await write;

    // Visibility return during write triggers an immediate follow-up read and keeps polling alive.
    await vi.advanceTimersByTimeAsync(10_000);
    expect(reads).toBeGreaterThanOrEqual(3);

    ac.abort();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });
});
