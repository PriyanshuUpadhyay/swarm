// One server read of a workspace panel tab (Pull request, To do). It keeps the last answer on
// screen while it reads again, and it drops a reply that a newer read or a change of workspace
// made old.
import { message } from "./app-types";
import type { Load } from "./changes-types";

export class TabRead<T> {
  state: Load<T> = { state: "idle" };
  private seq = 0;
  /** The seq of the read in flight, or 0. The state alone cannot say this: a poll keeps an
   * answer or an error on screen while it reads. */
  private running = 0;

  constructor(
    private readonly get: (workspace: string) => Promise<T>,
    private readonly notify: () => void,
  ) {}

  /** Forget the answer; a reply that is still on its way is dropped. */
  reset() {
    this.seq++;
    this.running = 0;
    this.state = { state: "idle" };
  }

  /** True while a read runs, so a 5 s poll waits for a slow one instead of dropping it. */
  get busy() {
    return this.running !== 0;
  }

  /** Read for `workspace`. A change of workspace calls `reset`, which drops this reply. */
  async load(workspace: string) {
    const seq = ++this.seq;
    this.running = seq;

    // Only a first read shows "loading"; a poll keeps the answer or the error on screen, so an
    // error alert is not removed and added again every 5 s.
    if (this.state.state === "idle") this.state = { state: "loading" };
    this.notify();

    let next: Load<T>;
    try {
      next = { state: "ready", data: await this.get(workspace) };
    } catch (err) {
      next = { state: "error", error: message(err) };
    }

    if (seq !== this.seq) return;
    this.running = 0;
    this.state = next;
    this.notify();
  }
}
