import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { Button } from "../components/ui/button";
import type { App } from "../core/app";
import {
  bridgeBoxProps,
  chatsBoxProps,
  queueChipText,
  queueSummaryBox,
  setupBoxProps,
  setupSummary,
  type FlowSnapshot,
  type SetupSummary,
} from "../core/flow";
import { canvasTargetKey, resolveCanvasTarget, resolveInitialCanvasTarget, type CanvasTarget } from "../core/flow-canvas";
import {
  buildFlowMachine,
  DECISION_FILTERS,
  filterDecisionRows,
  type DecisionFilter,
  type FlowMachineModel,
  type LeadChairLiveStatus,
  type PendingMachineRow,
} from "../core/flow-machine";
import { cn } from "../lib/utils";
import { CutLine } from "./cut-line";
import { FlowCanvas } from "./flow-canvas";
import {
  Banner,
  Count,
  FlowPauseButton,
  FlowViewSwitch,
  SectionNote,
  StatusBox,
  dataText,
  focusRing,
  panel,
  rowList,
  sectionHead,
} from "./flow-rows";
import { FLOW_SETUP_PANEL_ID, FlowSetupPanel, useFlowSetup } from "./flow-setup";
import {
  DecisionMachineRowItem,
  EmptyStateMachine,
  PendingMachineRowItem,
  PreLeadExitRowItem,
  StageTrackHeader,
} from "./flow-state-machine";
import { Frame } from "./lifecycle-shared";
import { PRESSED_PILL } from "./run-picker";
import { useFlow } from "./use-flow";

const COMPLETED_EVENTS_ID = "flow-completed-events";
const INITIAL_VISIBLE_ROWS = 12;
const FILTER_PILL = cn(PRESSED_PILL, "h-6 py-0 font-medium text-muted-foreground", focusRing);

function FlowStatusGrid({
  snapshot,
  summary,
  stalledCount,
  leadStatus,
  setupLockedOpen,
  setupVisible,
  onToggleSetup,
}: {
  snapshot: FlowSnapshot;
  summary: SetupSummary;
  stalledCount: number;
  leadStatus: LeadChairLiveStatus;
  setupLockedOpen: boolean;
  setupVisible: boolean;
  onToggleSetup: () => void;
}) {
  const setupBox = setupBoxProps(summary, setupVisible);
  const bridgeBox = bridgeBoxProps(snapshot);
  const queueBox = queueSummaryBox(snapshot, stalledCount, leadStatus === "blocked");
  const chatsBox = chatsBoxProps(snapshot.items, snapshot.waiting_total, snapshot.now_unix_secs);

  return (
    <section aria-label="Flow status summary" className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
      <StatusBox label="Setup" {...setupBox} expanded={setupVisible} controls={FLOW_SETUP_PANEL_ID}
        onClick={setupLockedOpen ? undefined : onToggleSetup} />
      <StatusBox label="Bridge" {...bridgeBox} />
      <StatusBox label="Pending events" {...queueBox} />
      <StatusBox label="Triggered chats" {...chatsBox} />
    </section>
  );
}

function PendingSectionNotes({ snapshot, model }: { snapshot: FlowSnapshot; model: FlowMachineModel }) {
  return (
    <>
      {model.pendingCount > snapshot.pending_events.length && (
        <SectionNote>Showing oldest {snapshot.pending_events.length} of {model.pendingCount} pending events.</SectionNote>
      )}
      {model.sentCount > snapshot.sent_events.length && (
        <SectionNote>Showing newest {snapshot.sent_events.length} of {model.sentCount} events awaiting Lead decision.</SectionNote>
      )}
      {model.sentCapped && (
        <SectionNote>Older delivered handoffs were omitted at the resolution scan cap.</SectionNote>
      )}
    </>
  );
}

function FlowPendingSection({
  snapshot,
  model,
  expandedId,
  busy,
  showCompleted,
  onToggleRow,
  onToggleCompleted,
  onOpenLead,
  onOpenCanvas,
  onResend,
  onDismiss,
}: {
  snapshot: FlowSnapshot;
  model: FlowMachineModel;
  expandedId: string | null;
  busy: boolean;
  showCompleted: boolean;
  onToggleRow: (id: string) => void;
  onToggleCompleted: () => void;
  onOpenLead: (id: string) => void;
  onOpenCanvas: (target: CanvasTarget) => void;
  onResend: (eventKey: string) => Promise<void>;
  onDismiss: (row: PendingMachineRow) => void;
}) {
  const totalLabel = model.sentCount > 0 ? queueChipText(model.pendingCount, model.sentCount) : null;

  return (
    <section className={cn(panel, "@container")} aria-labelledby="flow-events-title">
      <div className={sectionHead}>
        <h2 className="text-md font-semibold" id="flow-events-title">Pending events</h2>
        {totalLabel
          ? <span className={cn("inline-block rounded-full bg-selected px-2 py-0.5 text-xs tabular-nums", model.pendingCount > 0 || model.stalledCount > 0 || model.leadStatus === "blocked" ? "text-waiting" : "text-muted-foreground")}>{totalLabel}</span>
          : <Count value={model.pendingCount} />}
        {model.pendingRows.length === 0 && (
          <span className={cn("font-mono text-xs", model.sentCapped ? "text-waiting" : "text-muted-foreground")}>
            {model.sentCapped ? "Queue capped" : "Queue clear"}
          </span>
        )}
        <div className="ml-auto flex flex-wrap items-center gap-1.5">
          {model.preLeadExits.length > 0 && (
            <Button type="button" size="sm" variant="ghost"
              aria-expanded={showCompleted} aria-controls={showCompleted ? COMPLETED_EVENTS_ID : undefined}
              onClick={onToggleCompleted}>
              {showCompleted ? `Hide completed (${model.preLeadExits.length})` : `Show completed (${model.preLeadExits.length})`}
            </Button>
          )}
          <Button type="button" size="sm" variant="outline"
            onClick={() => onOpenCanvas({ kind: "map" })}>
            All-Flow canvas ↗
          </Button>
        </div>
      </div>

      {model.pendingRows.length > 0 && (
        <>
          <StageTrackHeader />
          <ul className={rowList} aria-label="Pending and sent Flow events">
            {model.pendingRows.map((row) => (
              <PendingMachineRowItem key={row.id} row={row} now={snapshot.now_unix_secs}
                expanded={expandedId === row.id} busy={busy} leadSessionId={snapshot.lead_session_id}
                onToggle={onToggleRow} onOpenLead={onOpenLead} onOpenCanvas={onOpenCanvas}
                onResend={onResend} onDismiss={onDismiss} />
            ))}
          </ul>
        </>
      )}
      <PendingSectionNotes snapshot={snapshot} model={model} />

      {showCompleted && model.preLeadExits.length > 0 && (
        <div id={COMPLETED_EVENTS_ID} className="border-t border-border">
          <div className="flex items-center gap-2 bg-selected/30 px-3 py-1.5 text-xs text-muted-foreground">
            <span className="font-medium">Pre-Lead completed exits</span>
            <Count value={model.preLeadExits.length} />
          </div>
          <ul className={rowList} aria-label="Pre-Lead completed exits">
            {model.preLeadExits.map((row) => (
              <PreLeadExitRowItem key={row.id} row={row} now={snapshot.now_unix_secs}
                busy={busy} onResend={onResend} />
            ))}
          </ul>
        </div>
      )}
    </section>
  );
}

function FilterBar({
  model,
  filter,
  hideSkipped,
  onFilter,
  onToggleHideSkipped,
}: {
  model: FlowMachineModel;
  filter: DecisionFilter;
  hideSkipped: boolean;
  onFilter: (next: DecisionFilter) => void;
  onToggleHideSkipped: () => void;
}) {
  return (
    <div className="ml-auto flex flex-wrap items-center gap-1" role="group" aria-label="Filter triggered chats and decisions">
      {DECISION_FILTERS.map((f) => (
        <button key={f.id} type="button" onClick={() => onFilter(f.id)}
          aria-pressed={filter === f.id} className={FILTER_PILL}>
          {`${f.label} · ${model.counts[f.countKey]}`}
        </button>
      ))}
      <button type="button" onClick={onToggleHideSkipped} aria-pressed={hideSkipped} className={FILTER_PILL}>
        Hide skipped
      </button>
    </div>
  );
}

function FlowDecisionsSection({
  snapshot,
  model,
  expandedId,
  filter,
  hideSkipped,
  showAll,
  onToggleRow,
  onFilter,
  onToggleHideSkipped,
  onShowAll,
  onOpenChat,
  onOpenLead,
  onOpenCanvas,
}: {
  snapshot: FlowSnapshot;
  model: FlowMachineModel;
  expandedId: string | null;
  filter: DecisionFilter;
  hideSkipped: boolean;
  showAll: boolean;
  onToggleRow: (id: string) => void;
  onFilter: (next: DecisionFilter) => void;
  onToggleHideSkipped: () => void;
  onShowAll: () => void;
  onOpenChat: (id: string) => void;
  onOpenLead: (id: string) => void;
  onOpenCanvas: (target: CanvasTarget) => void;
}) {
  const filtered = filterDecisionRows(model.decisionRows, filter, hideSkipped);
  const visible = showAll ? filtered : filtered.slice(0, INITIAL_VISIBLE_ROWS);
  const hiddenCount = filtered.length - visible.length;
  const hasAnyEvents = model.pendingRows.length > 0 || model.preLeadExits.length > 0 || model.eventsLoaded > 0;

  return (
    <section className={cn(panel, "@container")} aria-labelledby="flow-items-title">
      <div className={sectionHead}>
        <h2 className="text-md font-semibold" id="flow-items-title">Triggered chats &amp; decisions</h2>
        <Count value={filtered.length} />
        <FilterBar model={model} filter={filter} hideSkipped={hideSkipped}
          onFilter={onFilter} onToggleHideSkipped={onToggleHideSkipped} />
      </div>

      {model.decisionRows.length === 0 ? (
        <EmptyStateMachine hasAnyEvents={hasAnyEvents} />
      ) : filtered.length === 0 ? (
        <p role="status" className="border-t border-border px-3 py-2.5 text-muted-foreground">
          No items match the current filter.
        </p>
      ) : (
        <>
          <StageTrackHeader />
          <ul className={rowList} aria-label="Triggered Swarm chats and Lead decisions">
            {visible.map((row) => (
              <DecisionMachineRowItem key={row.id} row={row} now={snapshot.now_unix_secs}
                expanded={expandedId === row.id} leadSessionId={snapshot.lead_session_id}
                onToggle={onToggleRow} onOpenChat={onOpenChat} onOpenLead={onOpenLead}
                onOpenCanvas={onOpenCanvas} />
            ))}
          </ul>
          {hiddenCount > 0 && (
            <div className="border-t border-border px-3 py-1.5">
              <CutLine count={`${hiddenCount} more`} show={onShowAll} testid="flow-show-all" />
            </div>
          )}
        </>
      )}

      {model.itemsTotal > snapshot.items.length && (
        <SectionNote>Showing {snapshot.items.length} of {model.itemsTotal} triggered chats (waiting chats first, then newest).</SectionNote>
      )}
      {model.eventsTotal > model.eventsLoaded && (
        <SectionNote>
          Showing newest {model.eventsLoaded} of {model.eventsTotal.toLocaleString()}{model.eventsCapped ? "+" : ""} Flow events.
        </SectionNote>
      )}
    </section>
  );
}

function FlowHeader({
  snapshot,
  model,
  busy,
  onOpenCanvas,
  onOpenLead,
  onTogglePaused,
}: {
  snapshot: FlowSnapshot | null;
  model: FlowMachineModel | null;
  busy: boolean;
  onOpenCanvas: (target: CanvasTarget) => void;
  onOpenLead: (id: string) => void;
  onTogglePaused: (paused: boolean) => Promise<void>;
}) {
  const config = snapshot?.config ?? null;
  const leadSessionId = snapshot?.lead_session_id ?? null;

  return (
    <header className="shrink-0 border-b border-border px-4 py-3 sm:px-6">
      <div className="mx-auto flex max-w-[1360px] flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="flex flex-wrap items-center gap-3">
          <h1 className="text-md font-semibold">Flow</h1>
          {config && <p className={`text-muted-foreground ${dataText}`}>{config.repo} · {config.base_branch}</p>}
        </div>
        {snapshot && (
          <div className="flex flex-wrap items-center gap-2">
            {model && (
              <FlowViewSwitch mode="list" onSelect={() => onOpenCanvas(resolveInitialCanvasTarget(model))} />
            )}
            {leadSessionId && (
              <Button type="button" size="sm" variant="outline" onClick={() => onOpenLead(leadSessionId)}>
                Open Lead chat
              </Button>
            )}
            <FlowPauseButton paused={snapshot.paused} busy={busy} onTogglePaused={onTogglePaused} />
          </div>
        )}
      </div>
    </header>
  );
}

function FlowAlerts({ snapshot, readError }: { snapshot: FlowSnapshot | null; readError: boolean }) {
  return (
    <>
      {!snapshot && !readError && <p role="status" className="text-muted-foreground">Loading Flow…</p>}
      {readError && (
        <Banner failed>
          {snapshot ? "Could not refresh Flow. Showing the last read." : "Could not load Flow. Check that Swarm is running; this page retries automatically."}
        </Banner>
      )}
      {snapshot?.paused && (
        <Banner>
          <strong>Flow is paused.</strong> New queue work is held and mentions are ignored; existing starts and completions can still finish until you click Resume Flow.
        </Banner>
      )}
      {snapshot?.configured && !snapshot.bridge.running && !snapshot.paused && (
        <Banner>
          <strong>Local Flow bridge is stopped.</strong> Open Bridge &amp; listener in Setup below and click Install &amp; start.
        </Banner>
      )}
    </>
  );
}

function isSetupLockedOpen(snapshot: FlowSnapshot | null, summary: SetupSummary | null): boolean {
  return snapshot !== null && summary !== null
    && (!snapshot.configured || summary.state === "needs_action" || summary.state === "error");
}

export function Flow({ app }: { app: App }) {
  const { snapshot, readError, busy, togglePaused, resendEvent, dismissEvent } = useFlow(app.flow);
  const swarmSnapshot = useSyncExternalStore(app.subscribe, () => app.state.snapshot);
  const [setupBusy, setSetupBusy] = useState(false);
  const [setupOpen, setSetupOpen] = useState(false);
  const [showCompleted, setShowCompleted] = useState(false);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [filter, setFilter] = useState<DecisionFilter>("all");
  const [hideSkipped, setHideSkipped] = useState(false);
  const [showAll, setShowAll] = useState(false);
  const [canvasTarget, setCanvasTarget] = useState<CanvasTarget | null>(null);
  const [dismissTarget, setDismissTarget] = useState<PendingMachineRow | null>(null);
  const setup = useFlowSetup(app.flow, busy || setupBusy, setSetupBusy);

  const openChat = useCallback((sessionId: string) => app.navigation.openChat(sessionId), [app]);
  const model = useMemo(
    () => (snapshot ? buildFlowMachine(snapshot, swarmSnapshot) : null),
    [snapshot, swarmSnapshot],
  );
  const summary = snapshot ? setupSummary(setup.rows, !snapshot.configured, setup.readFailed) : null;
  const setupLockedOpen = isSetupLockedOpen(snapshot, summary);
  const setupVisible = setupLockedOpen || setupOpen;
  const toggleRow = useCallback((id: string) => setExpandedId((cur) => (cur === id ? null : id)), []);

  const resolvedTarget = useMemo(
    () => (canvasTarget && model ? resolveCanvasTarget(canvasTarget, model) : null),
    [canvasTarget, model],
  );

  // Persist the resolved canvas identity once a pending/sent handoff settles into a concrete decision row.
  useEffect(() => {
    if (canvasTarget && resolvedTarget && canvasTargetKey(canvasTarget) !== canvasTargetKey(resolvedTarget)) {
      setCanvasTarget(resolvedTarget);
    }
  }, [canvasTarget, resolvedTarget]);

  if (resolvedTarget && snapshot && model) {
    return (
      <FlowCanvas key={canvasTargetKey(resolvedTarget)} app={app} snapshot={snapshot} model={model} target={resolvedTarget}
        readError={readError} busy={busy || setupBusy} onTarget={setCanvasTarget}
        onBackToList={() => setCanvasTarget(null)} onTogglePaused={togglePaused} />
    );
  }

  return (
    <main className="min-h-0 min-w-0 flex-1 overflow-auto">
      <FlowHeader snapshot={snapshot} model={model} busy={busy || setupBusy}
        onOpenCanvas={setCanvasTarget} onOpenLead={openChat} onTogglePaused={togglePaused} />

      <div className="mx-auto grid max-w-[1360px] gap-4 px-4 py-4 sm:px-6">
        <FlowAlerts snapshot={snapshot} readError={readError} />

        {snapshot && summary && model && (
          <div className="grid gap-4">
            <FlowStatusGrid snapshot={snapshot} summary={summary} stalledCount={model.stalledCount}
              leadStatus={model.leadStatus} setupLockedOpen={setupLockedOpen} setupVisible={setupVisible}
              onToggleSetup={() => setSetupOpen((open) => !open)} />
            <FlowSetupPanel setup={setup} summary={summary} visible={setupVisible}
              listenUrl={snapshot.bridge.listen_url}
              onHide={setupLockedOpen ? undefined : () => setSetupOpen(false)} />
            <FlowPendingSection snapshot={snapshot} model={model} expandedId={expandedId}
              busy={busy || setupBusy} showCompleted={showCompleted} onToggleRow={toggleRow}
              onToggleCompleted={() => setShowCompleted((open) => !open)}
              onOpenLead={openChat} onOpenCanvas={setCanvasTarget}
              onResend={resendEvent} onDismiss={setDismissTarget} />
            <FlowDecisionsSection snapshot={snapshot} model={model} expandedId={expandedId}
              filter={filter} hideSkipped={hideSkipped} showAll={showAll}
              onToggleRow={toggleRow} onFilter={setFilter}
              onToggleHideSkipped={() => setHideSkipped((v) => !v)}
              onShowAll={() => setShowAll(true)}
              onOpenChat={openChat} onOpenLead={openChat} onOpenCanvas={setCanvasTarget} />
          </div>
        )}
      </div>

      {dismissTarget && (
        <Frame
          open
          onClose={() => { if (!busy) setDismissTarget(null); }}
          title="Dismiss pending event?"
          description={`Remove "${dismissTarget.title}" from Pending events without recording a Lead decision. Recent dismissed events remain available under Completed exits to re-send later.`}
          testid="flow-dismiss-dialog"
        >
          <div className="flex flex-wrap justify-end gap-2">
            <Button type="button" variant="outline" disabled={busy} onClick={() => setDismissTarget(null)}>Cancel</Button>
            <Button type="button" disabled={busy} onClick={() => {
              const key = dismissTarget.eventKey;
              setDismissTarget(null);
              void dismissEvent(key);
            }}>Dismiss event</Button>
          </div>
        </Frame>
      )}
    </main>
  );
}
