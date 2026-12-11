import { useState } from "react";
import { Button } from "../components/ui/button";
import type { App } from "../core/app";
import {
  bridgeBoxProps,
  chatsBoxProps,
  completedEvents,
  pendingEvents,
  queueBoxProps,
  setupBoxProps,
  setupSummary,
  waitingItems,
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
} from "./flow-rows";
import { FlowSetupPanel, useFlowSetup } from "./flow-setup";
import { useFlow } from "./use-flow";

function FlowStatusGrid({
  snapshot,
  summary,
  setupLockedOpen,
  setupVisible,
  onToggleSetup,
  pending,
  doneCount,
}: {
  snapshot: FlowSnapshot;
  summary: SetupSummary;
  setupLockedOpen: boolean;
  setupVisible: boolean;
  onToggleSetup: () => void;
  pending: FlowPendingEvent[];
  doneCount: number;
}) {
  const setupBox = setupBoxProps(summary, setupVisible);
  const bridgeBox = bridgeBoxProps(snapshot);
  const queueBox = queueBoxProps(pending, snapshot.pending_total, doneCount, snapshot.paused);
  const chatsBox = chatsBoxProps(snapshot.items, snapshot.waiting_total);

  return <section aria-label="Flow status summary" className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
    <StatusBox label="Setup" {...setupBox} expanded={setupVisible} controls="flow-setup-panel"
      onClick={setupLockedOpen ? undefined : onToggleSetup} />
    <StatusBox label="Bridge" {...bridgeBox} />
    <StatusBox label="Pending events" {...queueBox} />
    <StatusBox label="Triggered chats" {...chatsBox} />
  </section>;
}

function FlowEventsSection({ pending, pendingTotal, doneEvents, now, showCompleted, onToggleCompleted }: {
  pending: FlowPendingEvent[];
  pendingTotal: number;
  doneEvents: FlowSnapshot["events"];
  now: number;
  showCompleted: boolean;
  onToggleCompleted: () => void;
}) {
  const count = Math.max(pendingTotal, pending.length);

  return <section className={panel} aria-labelledby="flow-events-title">
    <div className={sectionHead}>
      <h2 className="text-md font-semibold" id="flow-events-title">Pending events</h2>
      <Count value={count} />
      {doneEvents.length > 0 && <Button type="button" size="sm" variant="ghost" className="ml-auto"
        aria-expanded={showCompleted} aria-controls={showCompleted ? "flow-completed-events" : undefined}
        onClick={onToggleCompleted}>
        {showCompleted ? `Hide completed (${doneEvents.length})` : `Show completed (${doneEvents.length})`}
      </Button>}
    </div>

    {pending.length === 0
      ? <SectionNote>{doneEvents.length > 0 ? "No pending events." : "No events recorded yet."}</SectionNote>
      : <>
        <PendingEvents events={pending} now={now} />
        {count > pending.length && <SectionNote>Showing first {pending.length} of {count} pending events.</SectionNote>}
      </>}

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
  const setupLockedOpen = summary.state === "needs_action" || summary.state === "error" || !(snapshot?.configured ?? true);
  const setupVisible = setupLockedOpen || setupOpen;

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
        <FlowStatusGrid snapshot={snapshot} summary={summary} setupLockedOpen={setupLockedOpen}
          setupVisible={setupVisible} onToggleSetup={() => setSetupOpen((open) => !open)}
          pending={pending} doneCount={doneEvents.length} />

        <FlowSetupPanel setup={setup} summary={summary} visible={setupVisible}
          listenUrl={snapshot.bridge.listen_url}
          onHide={setupLockedOpen ? undefined : () => setSetupOpen(false)} />

        {waiting.length > 0 && <section className={panel} aria-labelledby="flow-waiting-title">
          <div className={sectionHead}>
            <h2 className="text-md font-semibold" id="flow-waiting-title">Needs your input</h2>
            <Count value={snapshot.waiting_total} />
          </div>
          <ul className={rowList} aria-label="Chats waiting for input">
            {waiting.map((item) => <ItemRow key={item.item_key} item={item} now={snapshot.now_unix_secs} openChat={openChat} />)}
          </ul>
        </section>}

        <FlowEventsSection pending={pending} pendingTotal={snapshot.pending_total} doneEvents={doneEvents}
          now={snapshot.now_unix_secs} showCompleted={showCompleted}
          onToggleCompleted={() => setShowCompleted((open) => !open)} />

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
