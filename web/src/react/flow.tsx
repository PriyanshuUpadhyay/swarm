import { useState } from "react";
import { Button } from "../components/ui/button";
import type { App } from "../core/app";
import { waitingItems } from "../core/flow";
import { Banner, Count, Events, ItemRow, SectionNote, dataText, focusRing, panel, rowList, sectionHead } from "./flow-rows";
import { FlowSetup } from "./flow-setup";
import { useFlow } from "./use-flow";

export function Flow({ app }: { app: App }) {
  const { snapshot, readError, busy, togglePaused } = useFlow(app.flow);
  const [setupBusy, setSetupBusy] = useState(false);

  const openChat = (sessionId: string) => app.navigation.openChat(sessionId);
  const waiting = waitingItems(snapshot);
  const items = snapshot?.items ?? [];
  const events = snapshot?.events ?? [];
  const config = snapshot?.config ?? null;
  const bridge = snapshot?.bridge ?? null;
  const leadSessionId = snapshot?.lead_session_id ?? null;

  return <main className="min-h-0 min-w-0 flex-1 overflow-auto">
    <header className="shrink-0 border-b border-border px-4 py-3 sm:px-6">
      <div className="mx-auto flex max-w-[1360px] flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="flex flex-wrap items-center gap-3">
          <h1 className="text-md font-semibold">Flow</h1>
          {config && <p className={`text-muted-foreground ${dataText}`}>{config.repo} · {config.base_branch}</p>}
          {bridge && <span className={`rounded-full border border-border px-2 py-0.5 text-xs ${bridge.running ? "text-muted-foreground" : "text-waiting"}`}>
            {snapshot?.paused ? "Paused" : bridge.running ? "Bridge running" : "Bridge stopped"}
          </span>}
        </div>
        {snapshot && <div className="flex flex-wrap items-center gap-2">
          {leadSessionId && <Button type="button" size="sm" variant="outline"
            onClick={() => openChat(leadSessionId)}>
            Open Lead chat
          </Button>}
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
        {waiting.length > 0 && <section className={panel} aria-labelledby="flow-waiting-title">
          <div className={sectionHead}>
            <h2 className="text-md font-semibold" id="flow-waiting-title">Needs your input</h2>
            <Count value={snapshot.waiting_total} />
          </div>
          <ul className={rowList} aria-label="Chats waiting for input">
            {waiting.map((item) => <ItemRow key={item.item_key} item={item} now={snapshot.now_unix_secs} openChat={openChat} />)}
          </ul>
        </section>}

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

        <div className={snapshot.configured ? undefined : "order-first"}>
          <FlowSetup feed={app.flow} notSetUp={!snapshot.configured}
            listenUrl={snapshot.bridge.listen_url} busy={setupBusy || busy} setBusy={setSetupBusy} />
        </div>

        <details className={panel}>
          <summary className={`cursor-pointer px-3 py-2 text-muted-foreground hover:text-foreground ${focusRing}`}>
            <span className="mr-2">Last 20 events</span><Count value={events.length} />
          </summary>
          {events.length === 0
            ? <SectionNote>No events recorded yet.</SectionNote>
            : <Events events={events} now={snapshot.now_unix_secs} />}
        </details>
      </div>}
    </div>
  </main>;
}
