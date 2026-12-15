import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { Button } from "../components/ui/button";
import type { App } from "../core/app";
import {
  bridgeBoxProps,
  chatsBoxProps,
  eventStatusMeta,
  queueBoxProps,
  setupBoxProps,
  setupSummary,
  sourceLabel,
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
  PreRuleExitRowItem,
  StageTrackHeader,
} from "./flow-state-machine";
import { Frame } from "./lifecycle-shared";
import { PRESSED_PILL } from "./run-picker";
import { StatusGlyph } from "./status";
import { useFlow } from "./use-flow";

const COMPLETED_EVENTS_ID = "flow-completed-events";
const INITIAL_VISIBLE_ROWS = 12;
const FILTER_PILL = cn(PRESSED_PILL, "h-6 py-0 font-medium text-muted-foreground", focusRing);

function FlowStatusGrid({
  snapshot,
  summary,
  setupLockedOpen,
  setupVisible,
  onToggleSetup,
}: {
  snapshot: FlowSnapshot;
  summary: SetupSummary;
  setupLockedOpen: boolean;
  setupVisible: boolean;
  onToggleSetup: () => void;
}) {
  const setupBox = setupBoxProps(summary, setupVisible);
  const bridgeBox = bridgeBoxProps(snapshot);
  const queueBox = queueBoxProps(snapshot);
  const chatsBox = chatsBoxProps(snapshot.items, snapshot.waiting_total, snapshot.now_unix_secs);

  return (
    <section aria-label="Flow status summary" className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
      <StatusBox label="Setup" {...setupBox} expanded={setupVisible} controls={FLOW_SETUP_PANEL_ID}
        onClick={setupLockedOpen ? undefined : onToggleSetup} />
      <StatusBox label="Bridge" {...bridgeBox} />
      <StatusBox label="Dispatch queue" {...queueBox} />
      <StatusBox label="Triggered chats" {...chatsBox} />
    </section>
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
  onOpenCanvas,
  onDismiss,
}: {
  snapshot: FlowSnapshot;
  model: FlowMachineModel;
  expandedId: string | null;
  busy: boolean;
  showCompleted: boolean;
  onToggleRow: (id: string) => void;
  onToggleCompleted: () => void;
  onOpenCanvas: (target: CanvasTarget) => void;
  onDismiss: (row: PendingMachineRow) => void;
}) {
  return (
    <section className={cn(panel, "@container")} aria-labelledby="flow-events-title">
      <div className={sectionHead}>
        <h2 className="text-md font-semibold" id="flow-events-title">Dispatch queue</h2>
        <Count value={model.pendingCount} />
        {model.pendingCount === 0 && model.legacyRequests.length === 0 && (
          <span className="font-mono text-xs text-muted-foreground">Queue clear</span>
        )}
        <div className="ml-auto flex flex-wrap items-center gap-1.5">
          {model.preRuleExits.length > 0 && (
            <Button type="button" size="sm" variant="ghost"
              aria-expanded={showCompleted} aria-controls={showCompleted ? COMPLETED_EVENTS_ID : undefined}
              onClick={onToggleCompleted}>
              {showCompleted ? `Hide exits (${model.preRuleExits.length})` : `Show exits (${model.preRuleExits.length})`}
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
          <ul className={rowList} aria-label="Pending Flow events">
            {model.pendingRows.map((row) => (
              <PendingMachineRowItem key={row.id} row={row} now={snapshot.now_unix_secs}
                expanded={expandedId === row.id} busy={busy}
                onToggle={onToggleRow} onOpenCanvas={onOpenCanvas} onDismiss={onDismiss} />
            ))}
          </ul>
        </>
      )}

      {model.pendingCount > snapshot.pending_events.length && (
        <SectionNote>Showing {snapshot.pending_events.length} of {model.pendingCount} pending events. Events that need confirmation appear first.</SectionNote>
      )}

      {model.legacyRequests.length > 0 && (
        <div className="border-t border-border">
          <div className="bg-selected/30 px-3 py-1.5 text-xs font-medium text-muted-foreground">
            Legacy requests · Read-only
          </div>

          <ul className={rowList} aria-label="Legacy requests">
            {model.legacyRequests.map((event) => {
              const meta = eventStatusMeta(event.disposition);

              return (
                <li key={event.event_key} className="flex flex-wrap items-center gap-2 px-3 py-2 text-xs">
                  <StatusGlyph status={meta.status} label={meta.label} />
                  <span>{sourceLabel(event.source)}</span>
                  <span className="min-w-0 flex-1 truncate">{event.title || event.item_key || event.event_key}</span>
                  <span className="text-muted-foreground">{meta.label}</span>
                </li>
              );
            })}
          </ul>
        </div>
      )}

      {showCompleted && model.preRuleExits.length > 0 && (
        <div id={COMPLETED_EVENTS_ID} className="border-t border-border">
          <div className="flex items-center gap-2 bg-selected/30 px-3 py-1.5 text-xs text-muted-foreground">
            <span className="font-medium">Queue &amp; intake exits</span>
            <Count value={model.preRuleExits.length} />
          </div>
          <ul className={rowList} aria-label="Queue and intake exits">
            {model.preRuleExits.map((row) => (
              <PreRuleExitRowItem key={row.id} row={row} now={snapshot.now_unix_secs} />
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
    <div className="ml-auto flex flex-wrap items-center gap-1" role="group" aria-label="Filter triggered chats and rule outcomes">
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
  onOpenCanvas: (target: CanvasTarget) => void;
}) {
  const filtered = filterDecisionRows(model.decisionRows, filter, hideSkipped);
  const visible = showAll ? filtered : filtered.slice(0, INITIAL_VISIBLE_ROWS);
  const hiddenCount = filtered.length - visible.length;
  const hasAnyEvents = model.pendingRows.length > 0 || model.preRuleExits.length > 0 || model.eventsLoaded > 0;

  return (
    <section className={cn(panel, "@container")} aria-labelledby="flow-items-title">
      <div className={sectionHead}>
        <h2 className="text-md font-semibold" id="flow-items-title">Triggered chats &amp; rule outcomes</h2>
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
          <ul className={rowList} aria-label="Triggered Swarm chats and rule outcomes">
            {visible.map((row) => (
              <DecisionMachineRowItem key={row.id} row={row} now={snapshot.now_unix_secs}
                expanded={expandedId === row.id}
                onToggle={onToggleRow} onOpenChat={onOpenChat} onOpenCanvas={onOpenCanvas} />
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
  onTogglePaused,
}: {
  snapshot: FlowSnapshot | null;
  model: FlowMachineModel | null;
  busy: boolean;
  onOpenCanvas: (target: CanvasTarget) => void;
  onTogglePaused: (paused: boolean) => Promise<void>;
}) {
  const config = snapshot?.config ?? null;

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

function dismissDescription(row: PendingMachineRow): string {
  if (row.status === "uncertain") {
    return `"${row.title}" may already have started or resumed a chat, or sent a message. ${row.detail}`;
  }
  return `Remove "${row.title}" from the dispatch queue? The event remains logged under Queue & intake exits.`;
}

type DismissTarget = { eventKey: string; uncertain: boolean };

function FlowDismissDialog({ target, model, busy, onClose, onConfirm }: {
  target: DismissTarget;
  model: FlowMachineModel | null;
  busy: boolean;
  onClose: () => void;
  onConfirm: (eventKey: string, confirmUncertain: boolean) => Promise<void>;
}) {
  const current = model?.pendingRows.find((row) => row.eventKey === target.eventKey);

  // A poll must not upgrade the original confirmation into consent to release a hold.
  const canConfirm = current?.canDismiss && (current.status === "uncertain") === target.uncertain;
  const title = canConfirm ? "Dismiss queued event?" : "The queue changed";
  const description = current?.canDismiss ? dismissDescription(current) : "This event can no longer be dismissed.";

  return (
    <Frame
      open
      onClose={() => { if (!busy) onClose(); }}
      title={title}
      description={description}
      testid="flow-dismiss-dialog"
    >
      <p role="status" className="sr-only">{canConfirm ? "" : `${title}. ${description}`}</p>

      <div className="flex flex-wrap justify-end gap-2">
        <Button type="button" variant="outline" disabled={busy} onClick={onClose}>
          {canConfirm ? "Cancel" : "Back to queue"}
        </Button>
        {canConfirm && (
          <Button type="button" disabled={busy} onClick={() => {
            onClose();
            // The dialog can close now: useFlow.runWrite catches errors and shows a toast.
            void onConfirm(target.eventKey, target.uncertain);
          }}>Dismiss event</Button>
        )}
      </div>
    </Frame>
  );
}

export function Flow({ app }: { app: App }) {
  const { snapshot, readError, busy, togglePaused, dismissEvent } = useFlow(app.flow);
  const swarmSnapshot = useSyncExternalStore(app.subscribe, () => app.state.snapshot);
  const [setupBusy, setSetupBusy] = useState(false);
  const [setupOpen, setSetupOpen] = useState(false);
  const [showCompleted, setShowCompleted] = useState(false);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [filter, setFilter] = useState<DecisionFilter>("all");
  const [hideSkipped, setHideSkipped] = useState(false);
  const [showAll, setShowAll] = useState(false);
  const [canvasTarget, setCanvasTarget] = useState<CanvasTarget | null>(null);
  const [dismissTarget, setDismissTarget] = useState<DismissTarget | null>(null);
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

  // Pin the first attached session even when the row and layout keys stay the same.
  useEffect(() => {
    if (canvasTarget?.kind === "item" && resolvedTarget?.kind === "item"
      && (canvasTarget.rowId !== resolvedTarget.rowId || canvasTarget.sessionId !== resolvedTarget.sessionId)) {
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
        onOpenCanvas={setCanvasTarget} onTogglePaused={togglePaused} />

      <div className="mx-auto grid max-w-[1360px] gap-4 px-4 py-4 sm:px-6">
        <FlowAlerts snapshot={snapshot} readError={readError} />

        {snapshot && summary && model && (
          <div className="grid gap-4">
            <FlowStatusGrid snapshot={snapshot} summary={summary}
              setupLockedOpen={setupLockedOpen} setupVisible={setupVisible}
              onToggleSetup={() => setSetupOpen((open) => !open)} />
            <FlowSetupPanel setup={setup} summary={summary} visible={setupVisible}
              listenUrl={snapshot.bridge.listen_url}
              onHide={setupLockedOpen ? undefined : () => setSetupOpen(false)} />
            <FlowPendingSection snapshot={snapshot} model={model} expandedId={expandedId}
              busy={busy || setupBusy} showCompleted={showCompleted} onToggleRow={toggleRow}
              onToggleCompleted={() => setShowCompleted((open) => !open)}
              onOpenCanvas={setCanvasTarget}
              onDismiss={(row) => setDismissTarget({ eventKey: row.eventKey, uncertain: row.status === "uncertain" })} />
            <FlowDecisionsSection snapshot={snapshot} model={model} expandedId={expandedId}
              filter={filter} hideSkipped={hideSkipped} showAll={showAll}
              onToggleRow={toggleRow} onFilter={setFilter}
              onToggleHideSkipped={() => setHideSkipped((v) => !v)}
              onShowAll={() => setShowAll(true)}
              onOpenChat={openChat} onOpenCanvas={setCanvasTarget} />
          </div>
        )}
      </div>

      {dismissTarget && (
        <FlowDismissDialog target={dismissTarget} model={model} busy={busy}
          onClose={() => setDismissTarget(null)} onConfirm={dismissEvent} />
      )}
    </main>
  );
}
