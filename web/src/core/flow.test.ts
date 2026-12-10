import { describe, expect, it } from "vitest";
import { flowCount, shortWorkspace, sourceLabel, waitingCount, waitingItems, type FlowSnapshot } from "./flow";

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
    events: [],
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
});
