import { ApiError, type Api } from "./api";
import { waitingCount, type FlowResendTarget, type FlowSnapshot, type SetupStep } from "./flow";

const OPEN_POLL_MS = 5_000;
const CLOSED_POLL_MS = 30_000;
const MAX_BACKOFF_MS = 60_000;
const AGE_REFRESH_SECS = 30;
const READ_TIMEOUT_MS = 5_000;
const WRITE_TIMEOUT_MS = 15_000;
// Must stay above server RESEND_PR_TIMEOUT_SECS (18 s, src/serve/flow/setup/probe.rs) plus pump nudge; pinned in contract_tests.rs.
const RESEND_TIMEOUT_MS = 28_000;
const SETUP_READ_TIMEOUT_MS = 15_000;
const SETUP_STEP_TIMEOUT_MS = 35_000;

const within = (signal: AbortSignal, ms: number) => AbortSignal.any([signal, AbortSignal.timeout(ms)]);
const isHidden = () => typeof document !== "undefined" && document.hidden;

function snapshotContentKey(snap: FlowSnapshot): string {
  return JSON.stringify({ ...snap, now_unix_secs: 0 });
}

/** One feed for the sidebar waiting-count badge and the Flow page. */
export class FlowFeed {
  snapshot: FlowSnapshot | null = null;
  readError = false;
  private open = false;
  private lifetime?: AbortSignal;
  private timer?: ReturnType<typeof setTimeout>;
  private failures = 0;
  private writeSeq = 0;
  private reading = false;
  private writing = false;
  private pausing = false;
  private resumeAfterWrite = false;
  private lastKey = "";
  private listeners = new Set<() => void>();

  constructor(private readonly api: Api) {}

  count = () => waitingCount(this.snapshot);

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  start(lifetime: AbortSignal, open: boolean) {
    this.lifetime = lifetime;
    this.open = open;

    // Pause polling while the tab is hidden and refresh immediately when it returns.
    const onVisibility = () => {
      if (lifetime.aborted) return;
      if (isHidden()) {
        clearTimeout(this.timer);
      } else if (this.writing) {
        this.resumeAfterWrite = true;
      } else if (!this.reading) {
        clearTimeout(this.timer);
        // read catches rejections, updates readError, and schedules the next poll.
        void this.read(lifetime);
      }
    };

    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibility, { signal: lifetime });
    }
    lifetime.addEventListener("abort", () => clearTimeout(this.timer), { once: true });

    // read catches rejections, updates readError, and schedules the next poll.
    if (!isHidden()) void this.read(lifetime);
  }

  setOpen(open: boolean) {
    if (open === this.open) return;
    this.open = open;
    const lifetime = this.lifetime;
    if (!lifetime || lifetime.aborted || this.reading) return;

    if (open && !this.writing && !isHidden()) {
      clearTimeout(this.timer);
      // read catches rejections, updates readError, and schedules the next poll.
      void this.read(lifetime);
    } else {
      this.schedule(lifetime);
    }
  }

  pause(signal: AbortSignal) {
    return this.writePause((deadline) => this.api.flowPause(deadline), signal);
  }

  resume(signal: AbortSignal) {
    return this.writePause((deadline) => this.api.flowResume(deadline), signal);
  }

  async dismissEvent(eventKey: string, signal: AbortSignal, confirmUncertain: boolean) {
    // A poll can land between the last dialog render and the click.
    const current = this.snapshot?.pending_events.find((event) => event.event_key === eventKey);
    if (!current || current.status === "dispatching" || (current.status === "uncertain") !== confirmUncertain) return;
    return this.write((deadline) => this.api.flowDismissEvent(eventKey, deadline, confirmUncertain), signal);
  }

  resendEvent(target: FlowResendTarget, signal: AbortSignal) {
    return this.write((deadline) => this.api.flowResendEvent(target, deadline), signal, RESEND_TIMEOUT_MS);
  }

  readSetup(signal: AbortSignal) {
    return this.api.flowSetup(within(signal, SETUP_READ_TIMEOUT_MS));
  }

  async setupStep(body: SetupStep, signal: AbortSignal) {
    const next = await this.api.flowSetupStep(body, within(signal, SETUP_STEP_TIMEOUT_MS));
    this.writeSeq++;
    this.publish(next, true);
    return next;
  }

  // Keep the Pause/Resume kill switch usable even while a slow PR resend holds the write slot.
  private async writePause(
    call: (signal: AbortSignal) => Promise<FlowSnapshot>,
    signal: AbortSignal,
  ) {
    const lifetime = this.lifetime;
    if (this.pausing || !lifetime || lifetime.aborted || signal.aborted) return;

    this.pausing = true;
    try {
      const deadline = AbortSignal.any([lifetime, signal, AbortSignal.timeout(WRITE_TIMEOUT_MS)]);
      const next = await call(deadline);
      if (deadline.aborted) throw deadline.reason;
      this.writeSeq++;
      this.publish(next, true);
      return next;
    } finally {
      this.pausing = false;
      if (!this.writing) this.finishWrite(lifetime);
    }
  }

  private async write(
    call: (signal: AbortSignal) => Promise<FlowSnapshot>,
    signal: AbortSignal,
    timeoutMs: number = WRITE_TIMEOUT_MS,
  ) {
    const lifetime = this.lifetime;
    if (this.writing || !lifetime || lifetime.aborted || signal.aborted) return;

    this.writing = true;
    try {
      const deadline = AbortSignal.any([lifetime, signal, AbortSignal.timeout(timeoutMs)]);
      const next = await call(deadline);
      if (deadline.aborted) throw deadline.reason;
      this.writeSeq++;
      this.publish(next, true);
      return next;
    } catch (error) {
      if (error instanceof ApiError && error.status === 409) this.resumeAfterWrite = true;
      throw error;
    } finally {
      this.writing = false;
      if (!this.pausing) this.finishWrite(lifetime);
    }
  }

  private finishWrite(lifetime: AbortSignal) {
    const resume = this.resumeAfterWrite;
    this.resumeAfterWrite = false;
    if (lifetime.aborted || this.reading || isHidden()) return;
    if (resume) {
      // read catches rejections, updates readError, and schedules the next poll.
      void this.read(lifetime);
    } else {
      this.schedule(lifetime);
    }
  }

  private async read(lifetime: AbortSignal) {
    if (this.reading || lifetime.aborted || isHidden()) return;
    this.reading = true;
    const seq = this.writeSeq;
    const active = () => !lifetime.aborted;

    try {
      const next = await this.api.flow(within(lifetime, READ_TIMEOUT_MS));
      if (!active() || seq !== this.writeSeq) return;
      this.failures = 0;
      this.publish(next, false);
    } catch {
      if (!active()) return;
      this.failures++;
      this.readError = true;
      this.emit();
    } finally {
      this.reading = false;
      if (active() && !isHidden()) this.schedule(lifetime);
    }
  }

  private publish(next: FlowSnapshot, force: boolean) {
    const prev = this.snapshot;
    const nextKey = snapshotContentKey(next);
    const sameContent = !force && !this.readError && prev !== null && nextKey === this.lastKey;

    // Skip redundant React renders on idle 5s polls until content changes or relative ages need a 30s tick.
    if (sameContent && next.now_unix_secs - prev.now_unix_secs < AGE_REFRESH_SECS) return;

    this.lastKey = nextKey;
    this.snapshot = next;
    this.readError = false;
    this.emit();
  }

  private emit() {
    for (const listener of this.listeners) listener();
  }

  private schedule(lifetime: AbortSignal) {
    clearTimeout(this.timer);
    if (isHidden()) return;
    const base = this.open ? OPEN_POLL_MS : CLOSED_POLL_MS;
    const wait = this.failures === 0 ? base : Math.min(MAX_BACKOFF_MS, base * 2 ** Math.min(this.failures, 4));
    // read catches rejections, updates readError, and schedules the next poll.
    this.timer = setTimeout(() => void this.read(lifetime), wait);
  }
}
