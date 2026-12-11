import { describe, expect, it } from "vitest";
import {
  completedEvents,
  eventStatusMeta,
  flowCount,
  pendingEvents,
  pendingStatusMeta,
  setupSummary,
  shortWorkspace,
  sourceLabel,
  waitingCount,
  waitingItems,
  type FlowSnapshot,
  type SetupRow,
} from "./flow";

function sampleSnapshot(): FlowSnapshot {
  return {
    version: 2,
    now_unix_secs: 1_700_000_200,
    configured: true,
    paused: false,
    lead_session_id: "lead-sess-1",
    waiting_total: 1,
    config: { repo: "acme/demo", base_branch: "main" },
    bridge: { running: true, listen_url: "http://127.0.0.1:39015" },
    items: [
      {
        item_key: "slack_mention:C1:1:1",
        source: "slack_mention",
        status: "waiting",
        title: "Slack #eng: fix retry",
        swarm_session_id: "sess-1",
        swarm_workspace: "/tmp/work/demo/wt/fix-retry",
        swarm_role: "chat",
        source_url: "https://acme.slack.com/archives/C1/p1",
        draft_pr_url: null,
        created_unix_secs: 1_700_000_100,
        replied_unix_secs: null,
      },
      {
        item_key: "github_pr:42",
        source: "github_pr",
        status: "done",
        title: "Review PR #42",
        swarm_session_id: "sess-2",
        swarm_workspace: "/tmp/work/demo/wt/review-42",
        swarm_role: "chat",
        source_url: "https://github.com/acme/demo/pull/42",
        draft_pr_url: null,
        created_unix_secs: 1_700_000_050,
        replied_unix_secs: 1_700_000_150,
      },
    ],
    pending_events: [
      {
        event_key: "ev-queued",
        item_key: "github_pr:50",
        source: "github_pr",
        title: "PR #50: fix token",
        status: "pending",
        created_unix_secs: 1_700_000_180,
        delivered_unix_secs: null,
      },
    ],
    events: [
      {
        event_key: "ev-queued",
        item_key: "github_pr:50",
        source: "github_pr",
        received_unix_secs: 1_700_000_180,
        disposition: "queued_for_lead",
        title: "PR #50: fix token",
        delivered_unix_secs: null,
      },
      {
        event_key: "ev-sent",
        item_key: "github_pr:42",
        source: "github_pr",
        received_unix_secs: 1_700_000_050,
        disposition: "sent_to_lead",
        title: "PR #42: add search",
        delivered_unix_secs: 1_700_000_055,
      },
    ],
  };
}

describe("Swarm-native Flow helpers", () => {
  it("counts waiting items for the sidebar badge", () => {
    expect(waitingCount(null)).toBeNull();
    expect(waitingCount(sampleSnapshot())).toBe(1);
    expect(waitingItems(sampleSnapshot())).toHaveLength(1);
    expect(flowCount(105)).toBe("99+");
  });

  it("formats sources and worktree labels", () => {
    expect(sourceLabel("slack_mention")).toBe("Slack");
    expect(sourceLabel("github_pr")).toBe("GitHub PR");
    expect(sourceLabel("linear")).toBe("Linear");
    expect(sourceLabel("custom_hook")).toBe("custom hook");
    expect(shortWorkspace("/tmp/work/demo/wt/fix-retry")).toBe("demo/wt/fix-retry");
  });

  it("splits pending queue events from completed history without duplicating keys", () => {
    const snap = sampleSnapshot();
    expect(pendingEvents(snap).map((ev) => ev.event_key)).toEqual(["ev-queued"]);
    expect(completedEvents(snap).map((ev) => ev.event_key)).toEqual(["ev-sent"]);
    expect(pendingStatusMeta("pending")).toEqual({ status: "blocked", label: "Queued for Lead" });
    expect(pendingStatusMeta("failed")).toEqual({ status: "error", label: "Delivery failed" });
    expect(eventStatusMeta("sent_to_lead")).toEqual({ status: "done", label: "Sent to Lead", detail: null });
    expect(eventStatusMeta("lead_skipped: duplicate PR")).toEqual({
      status: "done",
      label: "Skipped",
      detail: "duplicate PR",
    });
  });

  it("summarizes setup check health for the top status box", () => {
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
    expect(setupSummary([okRow], false, false)).toEqual({
      state: "ready",
      passCount: 1,
      openCount: 0,
      total: 1,
      failingTitles: [],
    });
    expect(setupSummary([okRow, badRow], false, false)).toEqual({
      state: "needs_action",
      passCount: 1,
      openCount: 1,
      total: 2,
      failingTitles: ["Bridge & listener"],
    });
  });
});
