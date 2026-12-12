import { describe, expect, it } from "vitest";
import {
  bridgeBoxProps,
  chatsBoxProps,
  eventStatusMeta,
  flowCount,
  pendingCount,
  pendingStatusMeta,
  queueBoxProps,
  queueChipText,
  queueSummaryBox,
  sentCount,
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
    sent_total: 0,
    config: { repo: "acme/demo", base_branch: "main" },
    items: [
      makeFlowItem({
        item_key: "slack_mention:C1:1:1",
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
        status: "pending",
        created_unix_secs: 1_700_000_180,
      },
    ],
    events: [
      makeFlowEvent({
        event_key: "ev-sent",
        item_key: "github_pr:42",
        source: "github_pr",
        received_unix_secs: 1_700_000_050,
        disposition: "sent_to_lead",
        title: "PR #42: add search",
      }),
      makeFlowEvent({
        event_key: "ev-failed",
        item_key: "github_pr:43",
        source: "github_pr",
        received_unix_secs: 1_700_000_060,
        disposition: "lead_failed",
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
    expect(sourceLabel("github_pr")).toBe("GitHub PR");
    expect(sourceLabel("linear")).toBe("Linear");
    expect(sourceLabel("custom_hook")).toBe("custom hook");
    expect(shortWorkspace("/tmp/work/demo/wt/fix-retry")).toBe("demo/wt/fix-retry");
  });

  it("maps pending queue statuses and completed event dispositions", () => {
    const snap = sampleSnapshot();

    expect(pendingCount(snap)).toBe(1);
    expect(pendingCount({ ...snap, pending_total: 60 })).toBe(60);
    expect(sentCount({ ...snap, sent_total: 12 })).toBe(12);
    expect(queueChipText(2, 3)).toBe("2 pending · 3 sent");
    expect(queueChipText(0, 3)).toBe("3 sent");
    expect(queueSummaryBox({ ...snap, sent_total: 2 })).toMatchObject({ value: "1 pending · 2 sent", tone: "waiting" });
    expect(queueSummaryBox({ ...snap, pending_events: [], pending_total: 0, sent_total: 2 })).toMatchObject({ value: "2 sent to Lead", tone: "neutral", status: "working" });
    expect(queueSummaryBox({ ...snap, pending_events: [], pending_total: 0, sent_events: [], sent_total: 0 })).toMatchObject({ value: "Queue clear", tone: "neutral", status: "done" });
    expect(queueSummaryBox({ ...snap, pending_events: [], pending_total: 0, sent_events: [], sent_total: 0, sent_capped: true })).toMatchObject({ value: "Queue capped", tone: "waiting", status: "blocked" });

    expect(pendingStatusMeta("pending")).toEqual({ status: "blocked", label: "Queued for Lead" });
    expect(pendingStatusMeta("starting")).toEqual({ status: "working", label: "Starting Lead" });
    expect(eventStatusMeta("sent_to_lead")).toEqual({ status: "done", label: "Sent to Lead", detail: null });
    expect(eventStatusMeta("lead_failed")).toEqual({ status: "error", label: "Delivery failed", detail: null });
    expect(eventStatusMeta("lead_skipped: duplicate PR")).toEqual({
      status: "done",
      label: "Skipped",
      detail: "duplicate PR",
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
      title: "8. Bridge & listener",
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
      failingTitles: ["8. Bridge & listener"],
    });
    expect(setupBoxProps(needsAction, true).tone).toBe("waiting");

    const snap = sampleSnapshot();
    expect(bridgeBoxProps(snap).value).toBe("Running");
    expect(bridgeBoxProps({ ...snap, paused: true }).value).toBe("Paused");
    expect(queueBoxProps({ ...snap, pending_total: 60 }).value).toBe("60 pending");
    expect(queueBoxProps({ ...snap, pending_events: [], pending_total: 0 }).value).toBe("Queue clear");
    const now = snap.now_unix_secs;
    const recentFailed = { ...snap.items[0], status: "start_failed", created_unix_secs: now - 3600 };
    const oldFailed = { ...snap.items[0], status: "start_failed", created_unix_secs: now - 7 * 86_400 };
    const running = { ...snap.items[0], status: "open", created_unix_secs: now - 120 };

    expect(chatsBoxProps(snap.items, 1, now).value).toBe("1 need input");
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
    expect(chatsBoxProps([oldFailed], 0, now)).toMatchObject({
      value: "No active chats",
      tone: "neutral",
      detail: "1 recent chat (1 older failed)",
    });
  });
});
