import { useState } from "react";
import { Button } from "../components/ui/button";
import type { App } from "../core/app";
import {
  completedEvents,
  pendingEvents,
  setupSummary,
  waitingItems,
  type FlowItem,
  type FlowPendingEvent,
  type FlowSnapshot,
  type SetupSummary,
} from "../core/flow";
import {
  Banner,
  CompletedEvents,
  Count,
  ItemRow,
  PendingEvents,
  SectionNote,
  StatusBox,
  dataText,
  panel,
  rowList,
  sectionHead,
  type StatusBoxTone,
} from "./flow-rows";
import { FlowSetupPanel, useFlowSetup } from "./flow-setup";
import type { Status } from "./status";
import { useFlow } from "./use-flow";

function setupBoxProps(summary: SetupSummary, expanded: boolean): {
  status: Status;
  tone: StatusBoxTone;
  value: string;
  detail: string;
  actionHint: string;
} {
  if (summary.state === "ready") {
    return {
      status: "done",
      tone: "neutral",
      value: `All ${summary.total} checks pass`,
      detail: expanded ? "Showing setup steps below" : "Click to inspect or edit",
      actionHint: expanded ? "Hide" : "Configure",
    };
  }
  if (summary.state === "error") {
    return {
      status: "error",
      tone: "failed",
      value: "Check failed",
      detail: "Could not read local Flow setup",
      actionHint: "Retry below",
    };
  }
  if (summary.state === "checking") {
    return {
      status: "working",
      tone: "neutral",
      value: "Checking setup…",
      detail: "Probing local tools and bridge",
      actionHint: "Inspecting",
    };
  }
  return {
    status: "blocked",
    tone: "waiting",
    value: summary.openCount > 0 ? `${summary.openCount} of ${summary.total} need setup` : "Not configured",
    detail: summary.failingTitles.slice(0, 2).join(" · ") || "Complete the steps below",
    actionHint: "Fix below",
  };
}

function bridgeBoxProps(snapshot: FlowSnapshot): {
  status: Status;
  tone: StatusBoxTone;
  value: string;
  detail: string;
  monoDetail: boolean;
} {
  if (snapshot.paused) {
    return { status: "blocked", tone: "waiting", value: "Paused", detail: "Triggers held until resumed", monoDetail: false };
  }
  if (snapshot.bridge.running) {
    return { status: "done", tone: "neutral", value: "Running", detail: snapshot.bridge.listen_url, monoDetail: true };
  }
  if (snapshot.configured) {
    return { status: "error", tone: "failed", value: "Stopped", detail: "Open Bridge & listener in Setup", monoDetail: false };
  }
  return { status: "ended", tone: "neutral", value: "Not installed", detail: "Finish Setup to start bridge", monoDetail: false };
}

function queueBoxProps(pending: FlowPendingEvent[], doneCount: number, paused: boolean): {
  status: Status;
  tone: StatusBoxTone;
  value: string;
  detail: string;
} {
  if (pending.length === 0) {
    return {
      status: "done",
      tone: "neutral",
      value: "Queue clear",
      detail: doneCount > 0 ? `${doneCount} recent completed` : "No events yet",
    };
  }
  const failed = pending.filter((ev) => ev.status === "failed").length;
  const starting = pending.filter((ev) => ev.status === "starting").length;
  const queued = pending.length - failed - starting;

  if (failed > 0) {
    const parts = [`${failed} failed`];
    if (queued > 0) parts.push(`${queued} queued`);
    if (starting > 0) parts.push(`${starting} starting`);
    return { status: "error", tone: "failed", value: `${failed} failed`, detail: parts.join(" · ") };
  }
  if (starting > 0 && queued === 0) {
    return { status: "working", tone: "neutral", value: `${starting} starting`, detail: "Starting Flow Lead chat" };
  }
  return {
    status: "blocked",
    tone: "waiting",
    value: `${pending.length} pending`,
    detail: paused ? "Held while Flow is paused" : "Waiting for Flow Lead",
  };
}

function chatsBoxProps(items: FlowItem[], waitingTotal: number): {
  status: Status;
  tone: StatusBoxTone;
  value: string;
  detail: string;
} {
  const running = items.filter((item) => item.status === "open" || item.status === "starting").length;
  const failed = items.filter((item) =>
    item.status === "start_failed" || item.status === "delivery_failed" || item.status === "missing" || item.status === "ended_empty",
  ).length;
  if (waitingTotal > 0) {
    return { status: "blocked", tone: "waiting", value: `${waitingTotal} need input`, detail: `${items.length} total triggered` };
  }
  if (failed > 0) {
    return { status: "error", tone: "failed", value: `${failed} failed`, detail: `${items.length} total triggered` };
  }
  if (running > 0) {
    return { status: "working", tone: "neutral", value: `${running} running`, detail: `${items.length} total triggered` };
  }
  if (items.length > 0) {
    return { status: "done", tone: "neutral", value: `${items.length} finished`, detail: "All triggered chats delivered" };
  }
  return { status: "ended", tone: "neutral", value: "No chats yet", detail: "Waiting for Slack, PR, or Linear" };
}

function FlowStatusGrid({
  snapshot,
  summary,
  setupNeedsAttention,
  setupVisible,
  onToggleSetup,
  pending,
  doneCount,
}: {
  snapshot: FlowSnapshot;
  summary: SetupSummary;
  setupNeedsAttention: boolean;
  setupVisible: boolean;
  onToggleSetup: () => void;
  pending: FlowPendingEvent[];
  doneCount: number;
}) {
  const setupBox = setupBoxProps(summary, setupVisible);
  const bridgeBox = bridgeBoxProps(snapshot);
  const queueBox = queueBoxProps(pending, doneCount, snapshot.paused);
  const chatsBox = chatsBoxProps(snapshot.items, snapshot.waiting_total);

  return <section aria-label="Flow status summary" className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
    <StatusBox label="Setup" value={setupBox.value} detail={setupBox.detail}
      status={setupBox.status} tone={setupBox.tone} actionHint={setupBox.actionHint}
      expanded={setupVisible} controls="flow-setup-panel"
      onClick={setupNeedsAttention ? undefined : onToggleSetup} />
    <StatusBox label="Bridge" value={bridgeBox.value} detail={bridgeBox.detail}
      status={bridgeBox.status} tone={bridgeBox.tone} monoDetail={bridgeBox.monoDetail} />
    <StatusBox label="Pending events" value={queueBox.value} detail={queueBox.detail}
      status={queueBox.status} tone={queueBox.tone} />
    <StatusBox label="Triggered chats" value={chatsBox.value} detail={chatsBox.detail}
      status={chatsBox.status} tone={chatsBox.tone} />
  </section>;
}

function FlowEventsSection({ pending, doneEvents, now, showCompleted, onToggleCompleted }: {
  pending: FlowPendingEvent[];
  doneEvents: FlowSnapshot["events"];
  now: number;
  showCompleted: boolean;
  onToggleCompleted: () => void;
}) {
  return <section className={panel} aria-labelledby="flow-events-title">
    <div className={sectionHead}>
      <h2 className="text-md font-semibold" id="flow-events-title">Pending events</h2>
      <Count value={pending.length} />
      {doneEvents.length > 0 && <Button type="button" size="sm" variant="ghost" className="ml-auto"
        aria-expanded={showCompleted} aria-controls="flow-completed-events"
        onClick={onToggleCompleted}>
        {showCompleted ? `Hide completed (${doneEvents.length})` : `Show completed (${doneEvents.length})`}
      </Button>}
    </div>
    {pending.length === 0
      ? <SectionNote>
        {doneEvents.length > 0
          ? "No pending events. Recent triggers have been delivered to Flow Lead."
          : "No events recorded yet."}
      </SectionNote>
      : <PendingEvents events={pending} now={now} />}
    {showCompleted && doneEvents.length > 0 && <div id="flow-completed-events" className="border-t border-border">
      <div className="flex items-center gap-2 bg-selected/30 px-3 py-1.5 text-xs text-muted-foreground">
        <span className="font-medium">Completed events</span>
        <Count value={doneEvents.length} />
      </div>
      <CompletedEvents events={doneEvents} now={now} />
    </div>}
  </section>;
}

export function Flow({ app }: { app: App }) {
  const { snapshot, readError, busy, togglePaused } = useFlow(app.flow);
  const [setupBusy, setSetupBusy] = useState(false);
  const [setupOpen, setSetupOpen] = useState(false);
  const [showCompleted, setShowCompleted] = useState(false);
  const setup = useFlowSetup(app.flow, busy || setupBusy, setSetupBusy);

  const openChat = (sessionId: string) => app.navigation.openChat(sessionId);
  const waiting = waitingItems(snapshot);
  const items = snapshot?.items ?? [];
  const pending = pendingEvents(snapshot);
  const doneEvents = completedEvents(snapshot);
  const config = snapshot?.config ?? null;
  const leadSessionId = snapshot?.lead_session_id ?? null;

  const summary = setupSummary(setup.rows, !(snapshot?.configured ?? false), setup.readFailed);
  const setupNeedsAttention = summary.state === "needs_action" || summary.state === "error";
  const setupVisible = setupNeedsAttention || setupOpen;

  return <main className="min-h-0 min-w-0 flex-1 overflow-auto">
    <header className="shrink-0 border-b border-border px-4 py-3 sm:px-6">
      <div className="mx-auto flex max-w-[1360px] flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="flex flex-wrap items-center gap-3">
          <h1 className="text-md font-semibold">Flow</h1>
          {config && <p className={`text-muted-foreground ${dataText}`}>{config.repo} · {config.base_branch}</p>}
        </div>
        {snapshot && <div className="flex flex-wrap items-center gap-2">
          {leadSessionId && <Button type="button" size="sm" variant="outline"
            onClick={() => openChat(leadSessionId)}>Open Lead chat</Button>}
          <Button type="button" size="sm" variant="outline" disabled={busy || setupBusy}
            className={snapshot.paused ? undefined : "text-failed hover:text-failed"}
            onClick={() => {
              // togglePaused catches failures and reports them through sonner toasts.
              void togglePaused(!snapshot.paused);
            }}>
            {snapshot.paused ? "Resume Flow" : "Pause Flow"}
          </Button>
        </div>}
      </div>
    </header>

    <div className="mx-auto grid max-w-[1360px] gap-4 px-4 py-4 sm:px-6">
      {!snapshot && !readError && <p role="status" className="text-muted-foreground">Loading Flow…</p>}
      {readError && <Banner failed>
        {snapshot ? "Could not refresh Flow. Showing the last read." : "Could not load Flow. Check that Swarm is running; this page retries automatically."}
      </Banner>}
      {snapshot?.paused && <Banner>
        <strong>Flow is paused.</strong> New Slack mentions are skipped, and GitHub/Linear polling and queued Lead triggers are held until you click Resume Flow.
      </Banner>}
      {snapshot?.configured && !snapshot.bridge.running && !snapshot.paused && <Banner>
        <strong>Local Flow bridge is stopped.</strong> Open Bridge &amp; listener in Setup below and click Install &amp; start.
      </Banner>}

      {snapshot && <div className="grid gap-4">
        <FlowStatusGrid snapshot={snapshot} summary={summary} setupNeedsAttention={setupNeedsAttention}
          setupVisible={setupVisible} onToggleSetup={() => setSetupOpen((open) => !open)}
          pending={pending} doneCount={doneEvents.length} />

        <FlowSetupPanel setup={setup} summary={summary} visible={setupVisible}
          listenUrl={snapshot.bridge.listen_url} busy={setupBusy || busy}
          onHide={setupNeedsAttention ? undefined : () => setSetupOpen(false)} />

        {waiting.length > 0 && <section className={panel} aria-labelledby="flow-waiting-title">
          <div className={sectionHead}>
            <h2 className="text-md font-semibold" id="flow-waiting-title">Needs your input</h2>
            <Count value={snapshot.waiting_total} />
          </div>
          <ul className={rowList} aria-label="Chats waiting for input">
            {waiting.map((item) => <ItemRow key={item.item_key} item={item} now={snapshot.now_unix_secs} openChat={openChat} />)}
          </ul>
        </section>}

        <FlowEventsSection pending={pending} doneEvents={doneEvents} now={snapshot.now_unix_secs}
          showCompleted={showCompleted} onToggleCompleted={() => setShowCompleted((open) => !open)} />

        <section className={panel} aria-labelledby="flow-items-title">
          <div className={sectionHead}>
            <h2 className="text-md font-semibold" id="flow-items-title">Triggered chats</h2>
            <Count value={items.length} />
          </div>
          {items.length === 0
            ? <SectionNote>No triggered chats yet. Mention yourself in a Slack channel, request a PR review, or label a Linear issue.</SectionNote>
            : <ul className={rowList} aria-label="Triggered Swarm chats">
              {items.map((item) => <ItemRow key={item.item_key} item={item} now={snapshot.now_unix_secs} openChat={openChat} />)}
            </ul>}
        </section>
      </div>}
    </div>
  </main>;
}
