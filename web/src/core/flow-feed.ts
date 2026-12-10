import type { Api } from "./api";
import { waitingCount, type FlowSnapshot, type SetupStep } from "./flow";

const OPEN_POLL_MS = 5_000;
const CLOSED_POLL_MS = 30_000;
const MAX_BACKOFF_MS = 60_000;
const READ_TIMEOUT_MS = 5_000;
const WRITE_TIMEOUT_MS = 15_000;
const SETUP_READ_TIMEOUT_MS = 15_000;
const SETUP_STEP_TIMEOUT_MS = 35_000;

const within = (signal: AbortSignal, ms: number) => AbortSignal.any([signal, AbortSignal.timeout(ms)]);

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
    lifetime.addEventListener("abort", () => clearTimeout(this.timer), { once: true });
    // read catches rejections, updates readError, and schedules the next poll.
    void this.read(lifetime);
  }

  setOpen(open: boolean) {
    if (open === this.open) return;
    this.open = open;
    const lifetime = this.lifetime;
    if (!lifetime || lifetime.aborted || this.reading) return;

    if (open && !this.writing) {
      clearTimeout(this.timer);
      // read catches rejections, updates readError, and schedules the next poll.
      void this.read(lifetime);
    } else {
      this.schedule(lifetime);
    }
  }

  pause(signal: AbortSignal) {
    return this.write((deadline) => this.api.flowPause(deadline), signal);
  }

  resume(signal: AbortSignal) {
    return this.write((deadline) => this.api.flowResume(deadline), signal);
  }

  readSetup(signal: AbortSignal) {
    return this.api.flowSetup(within(signal, SETUP_READ_TIMEOUT_MS));
  }

  async setupStep(body: SetupStep, signal: AbortSignal) {
    const next = await this.api.flowSetupStep(body, within(signal, SETUP_STEP_TIMEOUT_MS));
    this.writeSeq++;
    this.publish(next);
    return next;
  }

  private async write(call: (signal: AbortSignal) => Promise<FlowSnapshot>, signal: AbortSignal) {
    const lifetime = this.lifetime;
    if (this.writing || !lifetime || lifetime.aborted || signal.aborted) return;

    this.writing = true;
    try {
      const deadline = AbortSignal.any([lifetime, signal, AbortSignal.timeout(WRITE_TIMEOUT_MS)]);
      const next = await call(deadline);
      if (deadline.aborted) throw deadline.reason;
      this.writeSeq++;
      this.publish(next);
      return next;
    } finally {
      this.writing = false;
    }
  }

  private async read(lifetime: AbortSignal) {
    if (this.reading || lifetime.aborted) return;
    this.reading = true;
    const seq = this.writeSeq;
    const active = () => !lifetime.aborted;

    try {
      const next = await this.api.flow(within(lifetime, READ_TIMEOUT_MS));
      if (!active() || seq !== this.writeSeq) return;
      this.failures = 0;
      this.publish(next);
    } catch {
      if (!active()) return;
      this.failures++;
      this.readError = true;
      this.emit();
    } finally {
      this.reading = false;
      if (active()) this.schedule(lifetime);
    }
  }

  private publish(next: FlowSnapshot) {
    this.snapshot = next;
    this.readError = false;
    this.emit();
  }

  private emit() {
    for (const listener of this.listeners) listener();
  }

  private schedule(lifetime: AbortSignal) {
    clearTimeout(this.timer);
    const base = this.open ? OPEN_POLL_MS : CLOSED_POLL_MS;
    const wait = this.failures === 0 ? base : Math.min(MAX_BACKOFF_MS, base * 2 ** Math.min(this.failures, 4));
    // read catches rejections, updates readError, and schedules the next poll.
    this.timer = setTimeout(() => void this.read(lifetime), wait);
  }
}
