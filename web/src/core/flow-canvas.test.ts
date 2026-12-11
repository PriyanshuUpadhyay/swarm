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
    sent_total: 1,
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
    pane: i > 0 ? `pty:${i + 1}` : null,
  }));

  return {
    version: 1,
    sessions: [{ id: "sess-2527", cwd: "/tmp/work/demo/wt/feat-artifact-pics", created_at: NOW - 200, chair_provider: "claude", adapter: "pty", project: "demo", workspace: "/tmp/work/demo/wt/feat-artifact-pics" }],
    agents: {
      "sess-2527": [{ id: "orchestrator", role: "chat", state: "working", alive: true, pane: "pty:0" }, ...workers],
    },
  };
}

describe("Flow Infinite Canvas layout & viewport", () => {
  it("builds a 5-stage focused item canvas with individual or grouped workers and reports missing items explicitly", () => {
    const flow = sampleFlow();
    const smallModel = buildFlowMachine(flow, sampleSwarm(2));
    const g2 = buildItemCanvasGraph({ kind: "item", rowId: "chat:github_pr:2527", itemKey: "github_pr:2527" }, smallModel, flow.lead_session_id, {});

    expect(g2.nodes.map((n) => n.kind)).toEqual(["event", "lead", "decision", "chat", "worker", "worker", "deliver"]);
    expect(g2.wires.some((w) => w.label === "held")).toBe(true);

    const manyModel = buildFlowMachine(flow, sampleSwarm(10));
    const g10 = buildItemCanvasGraph({ kind: "item", rowId: "chat:github_pr:2527", itemKey: "github_pr:2527" }, manyModel, flow.lead_session_id, {});
    expect(g10.nodes.some((n) => n.kind === "workers_group")).toBe(true);
    expect(g10.nodes.some((n) => n.kind === "worker" && n.tone === "waiting")).toBe(true);

    const missing = buildItemCanvasGraph({ kind: "item", rowId: "pending:gone", itemKey: "gone" }, smallModel, flow.lead_session_id, {});
    expect(missing.missing).toBe(true);
    expect(missing.nodes).toHaveLength(0);
  });

  it("builds a Lead deciding canvas with 4 candidate branches and only queues pending successors", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, null);
    const gSent = buildItemCanvasGraph({ kind: "item", rowId: "sent:ev-s1", itemKey: "slack_mention:C1:88" }, model, flow.lead_session_id, {});

    expect(gSent.nodes.filter((n) => n.kind === "candidate")).toHaveLength(4);
    expect(gSent.wires.filter((w) => w.dashed && w.label?.endsWith("?"))).toHaveLength(4);
    expect(gSent.wires.some((w) => w.kind === "gate")).toBe(true);

    // Opening the only pending item must not label the already-sent row as "Queued next".
    const gPend = buildItemCanvasGraph({ kind: "item", rowId: "pending:ev-q1", itemKey: "linear:THI-418" }, model, flow.lead_session_id, {});
    expect(gPend.nodes.some((n) => n.kind === "queued_next")).toBe(false);
  });

  it("builds an All-Flow map with overrides, stopped queue gate, selected path, and minimap cues", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, sampleSwarm(2));
    const map = buildMapCanvasGraph(model, "chat:github_pr:2527", flow.lead_session_id, { "map:hub": { x: 420, y: 210 } });

    expect(map.nodes.find((n) => n.kind === "hub")).toMatchObject({ x: 420, y: 210 });
    expect(map.wires.some((w) => w.kind === "gate" && w.label === "queued")).toBe(true);
    expect(map.nodes.some((n) => n.selected && n.itemKey === "github_pr:2527")).toBe(true);

    const fit = fitViewport(map.nodes, 1100, 760);
    expect(fit.zoom).toBeGreaterThanOrEqual(0.4);
    expect(fit.zoom).toBeLessThanOrEqual(1);
    expect(clampZoom(5)).toBe(1.6);
    expect(clampZoom(0.1)).toBe(0.4);

    const mini = projectMinimap(map.nodes, 160, 78);
    expect(mini).toHaveLength(map.nodes.length);
    expect(mini.some((r) => r.cue === "!")).toBe(true);
  });

  it("resolves 5A default entry to the top priority item (waiting first) or map when empty", () => {
    const flow = sampleFlow();
    const model = buildFlowMachine(flow, null);
    expect(resolveInitialCanvasTarget(model)).toEqual({ kind: "item", rowId: "chat:slack_mention:C1:90", itemKey: "slack_mention:C1:90" });

    const empty = buildFlowMachine({ ...flow, items: [], pending_events: [], sent_events: [], sent_total: 0, events: [] }, null);
    expect(resolveInitialCanvasTarget(empty)).toEqual({ kind: "map" });
  });
});
