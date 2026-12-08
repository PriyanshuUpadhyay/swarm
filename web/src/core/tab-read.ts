// One server read of a workspace panel tab (Pull request, To do). It keeps the last answer on
// screen while it reads again, and it drops a reply that a newer read or a change of workspace
// made old.
import { message } from "./app-types";
import type { Load } from "./changes-types";

export class TabRead<T> {
  state: Load<T> = { state: "idle" };
  private seq = 0;
  /** True while the newest read is in flight. The state alone cannot say this: a poll keeps an
   * answer or an error on screen while it reads. */
  private running = false;

  constructor(
    private readonly get: (workspace: string) => Promise<T>,
    private readonly notify: () => void,
  ) {}

  /** Forget the answer; a reply that is still on its way is dropped. */
  reset() {
    this.seq++;
    this.running = false;
    this.state = { state: "idle" };
  }

  /** True while a read runs, so a 5 s poll waits for a slow one instead of dropping it. */
  get busy() {
    return this.running;
  }

  /** Read for `workspace`. A change of workspace calls `reset`, which drops this reply. */
  async load(workspace: string) {
    const seq = ++this.seq;
    this.running = true;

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
    this.running = false;
    this.state = next;
    this.notify();
  }
}
