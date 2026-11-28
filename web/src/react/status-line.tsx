import { useContext, useEffect, useEffectEvent, useState } from "react";
import { Button } from "../components/ui/button";
import type { App, Composer } from "../core/app";
import { inputTarget } from "../core/composer";
import { waitText } from "../core/settings";
import { Glyph } from "./glyph";
import { Offline } from "./status";

const SHOW_AFTER_MS = 200;
const HOLD_MS = 400;

type Work = { shownAt: number; label: string; clock: string | null };

function clockSince(startS: number | undefined, serverS: number | undefined, sampleAt: number): string | null {
  if (typeof startS !== "number" || !Number.isSafeInteger(startS) || startS <= 0) return null;
  if (typeof serverS !== "number" || !Number.isSafeInteger(serverS) || serverS < startS) return null;
  const elapsed = serverS - startS + Math.floor((performance.now() - sampleAt) / 1000);
  return waitText(elapsed * 1000);
}

export function StatusLine({ app, composer }: { app: App; composer: Composer }) {
  const { id, agent, state, workLabel = "Working" } = composer;
  const offline = useContext(Offline);
  const limit = offline ? undefined : agent.usageLimit;
  const running = agent.running && !agent.waiting && !agent.unreachable && !limit;
  const [work, setWork] = useState<Work | null>(null);
  const shownAt = work?.shownAt ?? null;
  const { turnStartTimeS, turnClockTimeS } = agent;
  const sampleAt = app.snapshotReceivedAt;

  const sample = useEffectEvent(() => ({ label: workLabel, clock: clockSince(turnStartTimeS, turnClockTimeS, sampleAt) }));
  const reveal = useEffectEvent(() => setWork({ ...sample(), shownAt: performance.now() }));
  const refresh = useEffectEvent(() => {
    const next = sample();
    setWork((previous) => previous ? { ...next, shownAt: previous.shownAt } : null);
  });

  useEffect(() => {
    if (running && shownAt === null) {
      const timer = window.setTimeout(reveal, SHOW_AFTER_MS);
      return () => window.clearTimeout(timer);
    }
    if (running) {
      if (offline) return;
      const timer = window.setInterval(refresh, 1_000);
      return () => window.clearInterval(timer);
    }
    if (shownAt === null) return;
    const timer = window.setTimeout(() => setWork(null), Math.max(0, HOLD_MS - (performance.now() - shownAt)));
    return () => window.clearTimeout(timer);
  }, [running, shownAt, offline]);
  useEffect(() => {
    if (running && !offline && shownAt !== null) refresh();
  }, [running, shownAt, offline, workLabel, turnStartTimeS, turnClockTimeS, sampleAt]);

  if (agent.unreachable) return null;
  if (limit) return (
    <div data-testid="chat-status-line" className="flex h-7 min-w-0 items-center gap-2 text-sm text-muted-foreground max-[359px]:gap-0.5">
      <span className="mx-0.5 size-2 shrink-0 rounded-full bg-waiting" aria-hidden />
      <span role="status" className="min-w-0 flex-1 truncate">Waiting for the limit{limit.reset_label && ` · resets ${limit.reset_label}`}</span>
      <button type="button" className="t-link underline h-6 min-w-[104px] shrink-0 justify-center rounded-md focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-foreground" onClick={() => app.life.openSwitchModel(id, "account")}>Switch account</button>
      <button type="button" className="t-link underline h-6 min-w-[96px] shrink-0 justify-center rounded-md focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-foreground" onClick={() => app.life.openSwitchModel(id, "model")}>Switch model</button>
    </div>
  );
  if (!agent.waiting && !work) return <div className="h-7" aria-hidden />;
  const label = agent.waiting ? "Waiting for your answer" : running ? workLabel : work?.label;
  const clock = agent.waiting ? null : work?.clock;
  const target = inputTarget(agent);
  return (
    <div data-testid="chat-status-line" className="flex h-7 items-center gap-2 text-sm text-muted-foreground">
      {agent.waiting && !offline ? <span className="mx-0.5 size-2 shrink-0 rounded-full bg-waiting" aria-hidden /> : <Glyph form={offline ? "unlit" : "working"} size={12} className="shrink-0" aria-hidden />}
      <span role="status" className="min-w-0 truncate">{label}</span>
      {clock && <>
        <span className="sr-only">{offline ? "Last seen turn elapsed" : "Turn elapsed"}: {clock}</span>
        <span aria-hidden className="shrink-0 font-mono tabular-nums">· {offline ? "last seen " : ""}{clock}</span>
      </>}
      <span className="flex-1" />
      {(running || agent.waiting) && (
        <Button type="button" variant="outline" size="sm" className="h-6 px-2" data-testid="stop" aria-label={`Stop ${target}`} title={agent.who ? `Stop ${target}` : `Stop ${target} (⌘.)`} disabled={state.stopping} onClick={() => void app.interrupt(id)}>
          Stop
        </Button>
      )}
    </div>
  );
}
