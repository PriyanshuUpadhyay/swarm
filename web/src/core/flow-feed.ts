import type { Api } from "./api";
import { isOpenNeed, type FlowControl, type FlowSnapshot, type HandledRequest, type SetupStep } from "./flow";

const OPEN_POLL_MS = 5_000;
const CLOSED_POLL_MS = 30_000;
const MAX_BACKOFF_MS = 60_000;
const READ_TIMEOUT_MS = 5_000;
// The server can wait ten seconds for the needs-you lock.
const WRITE_TIMEOUT_MS = 15_000;
// Stop-run can wait on two locks and then on process settlement.
const CONTROL_TIMEOUT_MS = 40_000;
export const STOP_TIMEOUT_MS = 60_000;
// The server reads Paperclip for the setup rows within 5 s.
const SETUP_READ_TIMEOUT_MS = 10_000;
// Make keys signs in to Paperclip twice and may wait out its sign-in rate limit.
const KEYS_TIMEOUT_MS = 90_000;
// Three 10 s edge probes, or the tunnel start.
const PROBE_TIMEOUT_MS = 40_000;

type Update = "read" | "write" | "failure";

/** `signal`, also aborted after `ms`. */
const within = (signal: AbortSignal, ms: number) => AbortSignal.any([signal, AbortSignal.timeout(ms)]);

/** One feed for the App's sidebar badge and the Flow page. */
export class FlowFeed {
  snapshot: FlowSnapshot | null = null;
  readError = false;
  private open = false;
  private lifetime?: AbortSignal;
  private timer?: ReturnType<typeof setTimeout>;
  private failures = 0;
  private reading = false;
  private refreshing = false;
  private writing = false;
  private writeSeq = 0;
  private listeners = new Set<(update: Update) => void>();

  constructor(private readonly api: Api) {}

  count = () => this.snapshot?.needs?.filter(isOpenNeed).length ?? null;

  subscribe = (listener: (update: Update) => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  start(lifetime: AbortSignal, open: boolean) {
    this.lifetime = lifetime;
    this.open = open;
    lifetime.addEventListener("abort", () => clearTimeout(this.timer), { once: true });
    void this.read(lifetime);
  }

  setOpen(open: boolean) {
    if (open === this.open) return;
    this.open = open;
    const lifetime = this.lifetime;
    if (!lifetime || lifetime.aborted || this.reading) return;
    if (open && !this.writing) {
      clearTimeout(this.timer);
      // read reports request failures to subscribers and schedules the next poll.
      void this.read(lifetime);
    } else this.schedule(lifetime);
  }

  setHandled(body: HandledRequest, signal: AbortSignal) {
    return this.write((deadline) => this.api.setFlowHandled(body, deadline), signal, WRITE_TIMEOUT_MS);
  }

  control(action: FlowControl, signal: AbortSignal) {
    return this.write((deadline) => this.api.flowControl(action, deadline), signal, action.kind === "stop" ? STOP_TIMEOUT_MS : CONTROL_TIMEOUT_MS);
  }

  refresh() {
    const lifetime = this.lifetime;
    if (!lifetime || lifetime.aborted || this.writing) return;
    if (this.reading) {
      this.refreshing = true;
      return;
    }
    clearTimeout(this.timer);
    // read reports request failures to subscribers and schedules the next poll.
    void this.read(lifetime);
  }

  readSetup(signal: AbortSignal) {
    return this.api.flowSetup(within(signal, SETUP_READ_TIMEOUT_MS));
  }

  /** A setup step, outside the write slot: a step can take 90 s, and Stop everything and the
   * Needs-you answers must not wait for it. The server runs one setup step at a time. */
  async setupStep(body: SetupStep, signal: AbortSignal) {
    const timeout = body.step === "keys" ? KEYS_TIMEOUT_MS
      : body.step === "edge" || body.step === "tunnel" ? PROBE_TIMEOUT_MS : WRITE_TIMEOUT_MS;
    const next = await this.api.flowSetupStep(body, within(signal, timeout));
    this.refresh();
    return next;
  }

  resolveOffer(id: string, signal: AbortSignal) {
    return this.api.resolveOffer(id, within(signal, READ_TIMEOUT_MS));
  }

  private async write<T extends FlowSnapshot>(call: (signal: AbortSignal) => Promise<T>, signal: AbortSignal, timeout: number) {
    const lifetime = this.lifetime;
    if (this.writing || !lifetime || lifetime.aborted || signal.aborted) return;
    this.writing = true;
    this.writeSeq++;

    try {
      const deadline = AbortSignal.any([lifetime, signal, AbortSignal.timeout(timeout)]);
      const next = await call(deadline);
      if (deadline.aborted) throw deadline.reason;
      this.publish(next, "write");
      return next;
    } finally {
      this.writing = false;
    }
  }

  private publish(next: FlowSnapshot, update: "read" | "write") {
    this.snapshot = next;
    this.readError = false;
    for (const listener of this.listeners) listener(update);
  }

  private schedule(lifetime: AbortSignal) {
    clearTimeout(this.timer);
    if (lifetime.aborted) return;
    const interval = this.open ? OPEN_POLL_MS : CLOSED_POLL_MS;
    const delay = this.failures ? Math.min(MAX_BACKOFF_MS, interval * 2 ** (this.failures - 1) * (1 + Math.random() / 4)) : interval;
    this.timer = setTimeout(() => void this.read(lifetime), delay);
  }

  private async read(lifetime: AbortSignal) {
    if (this.writing) return this.schedule(lifetime);
    const seq = this.writeSeq;
    this.reading = true;
    const current = () => !lifetime.aborted && seq === this.writeSeq;

    try {
      const signal = AbortSignal.any([lifetime, AbortSignal.timeout(READ_TIMEOUT_MS)]);
      const next = await this.api.flow(signal);
      if (!current()) return;

      this.failures = 0;
      this.publish(next, "read");
    } catch {
      if (current()) {
        this.failures = Math.min(5, this.failures + 1);
        this.readError = true;
        for (const listener of this.listeners) listener("failure");
      }

    } finally {
      this.reading = false;
      if (this.lifetime === lifetime) {
        if (this.refreshing && !lifetime.aborted) {
          this.refreshing = false;
          // The next read reports request failures to subscribers and schedules its poll.
          void this.read(lifetime);
        } else this.schedule(lifetime);
      }
    }
  }
}
