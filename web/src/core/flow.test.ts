import { describe, expect, it } from "vitest";
import { flowCount, safeHref, shortWorkspace, sourceLabel, waitingCount, type FlowSnapshot } from "./flow";

function sampleSnapshot(): FlowSnapshot {
  return {
    version: 2,
    now_unix_secs: 1_700_000_200,
    configured: true,
    paused: false,
    config: {
      project_cwd: "/tmp/work/demo/wt/main",
      repo: "acme/demo",
      base_branch: "main",
      composio_project: "acme_dev",
      slack_enabled: true,
      github_enabled: true,
      linear_enabled: false,
      roles: { slack_mention: "chat", linear: "build", github_pr: "chat" },
    },
    bridge: { running: true, listener_running: true, listen_url: "http://127.0.0.1:39015" },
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
        status: "replied",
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
    expect(flowCount(105)).toBe("99+");
  });

  it("formats sources, worktree labels, and safe external URLs", () => {
    expect(sourceLabel("slack_mention")).toBe("Slack");
    expect(sourceLabel("github_pr")).toBe("GitHub PR");
    expect(sourceLabel("linear")).toBe("Linear");
    expect(shortWorkspace("/tmp/work/demo/wt/fix-retry")).toBe("demo/wt/fix-retry");
    expect(safeHref("https://github.com/acme/demo/pull/42")).toBe("https://github.com/acme/demo/pull/42");
    expect(safeHref("javascript:alert(1)")).toBeNull();
  });
});
