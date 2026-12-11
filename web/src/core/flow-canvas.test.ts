import { describe, expect, it } from "vitest";
import type { Snapshot } from "./api";
import type { FlowSnapshot } from "./flow";
import { buildFlowMachine } from "./flow-machine";
import {
  buildItemCanvasGraph,
  buildMapCanvasGraph,
  clampZoom,
  fitViewport,
  projectMinimap,
  resolveInitialCanvasTarget,
} from "./flow-canvas";

const NOW = 1_700_000_500;

function sampleFlow(): FlowSnapshot {
  return {
    version: 2,
    now_unix_secs: NOW,
    configured: true,
    paused: false,
    lead_session_id: "lead-1",
    waiting_total: 1,
    pending_total: 1,
    config: { repo: "acme/demo", base_branch: "develop" },
    bridge: { running: true, listen_url: "http://127.0.0.1:39015" },
    pending_events: [
      { event_key: "ev-q1", item_key: "linear:THI-418", source: "linear", title: "[THI-418] Add retry budget", status: "pending", created_unix_secs: NOW - 20 },
    ],
    sent_events: [
      { event_key: "ev-s1", item_key: "slack_mention:C1:88", source: "slack_mention", title: "Slack #eng: check latency", status: "delivered", created_unix_secs: NOW - 50, delivered_unix_secs: NOW - 45 },
    ],
    items: [
      {
        item_key: "github_pr:2527",
        source: "github_pr",
        status: "open",
        title: "Review PR #2527",
        swarm_session_id: "sess-2527",
        swarm_workspace: "/tmp/work/demo/wt/feat-artifact-pics",
        swarm_role: "chat",
        source_url: "https://github.com/acme/demo/pull/2527",
        draft_pr_url: null,
        created_unix_secs: NOW - 200,
        replied_unix_secs: null,
      },
      {
        item_key: "slack_mention:C1:90",
        source: "slack_mention",
        status: "waiting",
        title: "Slack #eng: undated items",
        swarm_session_id: "sess-wait",
        swarm_workspace: "/tmp/work/demo/wt/mcp-undated",
        swarm_role: "chat",
        source_url: null,
        draft_pr_url: null,
        created_unix_secs: NOW - 150,
        replied_unix_secs: null,
      },
    ],
    events: [
      { event_key: "lead_spawn:github_pr:2527:s1", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 200, disposition: "lead_spawned", title: null },
      { event_key: "lead_followup:github_pr:2527:s2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 80, disposition: "lead_followup", title: null },
    ],
  };
}

function sampleSwarm(workerCount: number): Snapshot {
  const workers = Array.from({ length: workerCount }, (_, i) => ({
    id: `worker-${i + 1}`,
    role: "worker",
    state: i === 0 ? "error" : i === 1 ? "blocked" : "working",
    alive: i > 0,
  }));
  return {
    version: 1,
    sessions: [{ id: "sess-2527", cwd: "/tmp/work/demo/wt/feat-artifact-pics", created_at: NOW - 200, chair_provider: "claude", adapter: "pty", project: "demo", workspace: "/tmp/work/demo/wt/feat-artifact-pics" }],
    agents: {
      "sess-2527": [{ id: "orchestrator", role: "chat", state: "working", alive: true }, ...workers],
    },
  };
}

describe("Flow Infinite Canvas layout & viewport", () => {
  it("builds a 5-stage focused item canvas with individual worker cards (1-2 workers) or grouped list (>2 workers)", () => {
    const flow = sampleFlow();
    const smallModel = buildFlowMachine(flow, sampleSwarm(2));
    const g2 = buildItemCanvasGraph("github_pr:2527", smallModel, flow.lead_session_id, {});

    expect(g2.nodes.map((n) => n.kind)).toEqual(["event", "lead", "decision", "chat", "worker", "worker", "deliver"]);
    expect(g2.wires.some((w) => w.label === "held")).toBe(true);

    const manyModel = buildFlowMachine(flow, sampleSwarm(10));
    const g10 = buildItemCanvasGraph("github_pr:2527", manyModel, flow.lead_session_id, {});
    expect(g10.nodes.some((n) => n.kind === "workers_group")).toBe(true);
    expect(g10.nodes.some((n) => n.kind === "worker" && n.tone === "waiting")).toBe(true);
  });

  it("builds a Lead deciding canvas with 4 dashed Step 3 candidate branches for sent/pending events", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, null);
    const gLead = buildItemCanvasGraph("slack_mention:C1:88", model, flow.lead_session_id, {});

    expect(gLead.nodes.filter((n) => n.kind === "candidate")).toHaveLength(4);
    expect(gLead.wires.filter((w) => w.dashed && w.label?.endsWith("?"))).toHaveLength(4);
    expect(gLead.wires.some((w) => w.kind === "gate")).toBe(true);
  });

  it("builds an All-Flow map with stopped queue gate, selected path, and accurate minimap projection", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, sampleSwarm(2));
    const map = buildMapCanvasGraph(model, "github_pr:2527", flow.lead_session_id);

    expect(map.nodes.some((n) => n.kind === "hub")).toBe(true);
    expect(map.wires.some((w) => w.kind === "gate" && w.label === "queued")).toBe(true);
    expect(map.nodes.some((n) => n.selected && n.itemKey === "github_pr:2527")).toBe(true);

    const fit = fitViewport(map.nodes, 1100, 760);
    expect(fit.zoom).toBeGreaterThanOrEqual(0.4);
    expect(fit.zoom).toBeLessThanOrEqual(1);
    expect(clampZoom(5)).toBe(1.6);
    expect(clampZoom(0.1)).toBe(0.4);

    const mini = projectMinimap(map.nodes, 160, 78);
    expect(mini.rects).toHaveLength(map.nodes.length);
  });

  it("resolves 5A default entry to the top priority item (waiting first) or map when empty", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, null);
    expect(resolveInitialCanvasTarget(model)).toEqual({ kind: "item", itemKey: "slack_mention:C1:90" });

    const empty = buildFlowMachine({ ...flow, items: [], pending_events: [], sent_events: [], events: [] }, null);
    expect(resolveInitialCanvasTarget(empty)).toEqual({ kind: "map" });
  });
});
