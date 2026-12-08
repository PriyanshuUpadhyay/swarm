// One server read of a workspace panel tab (Pull request, To do). It keeps the last answer on
// screen while it reads again, and it drops a reply that a newer read or a change of workspace
// made old.
import { message } from "./app-types";
import type { Load } from "./changes-types";

export class TabRead<T> {
  state: Load<T> = { state: "idle" };
  private seq = 0;

  constructor(
    private readonly get: (workspace: string) => Promise<T>,
    private readonly notify: () => void,
  ) {}

  /** Forget the answer; a reply that is still on its way is dropped. */
  reset() {
    this.seq++;
    this.state = { state: "idle" };
  }

  /** Read for `workspace`; `current` names the workspace on screen when the reply comes. */
  async load(workspace: string, current: () => string | null) {
    const seq = ++this.seq;
    if (this.state.state !== "ready") this.state = { state: "loading" };
    this.notify();
    let next: Load<T>;
    try {
      next = { state: "ready", data: await this.get(workspace) };
    } catch (err) {
      next = { state: "error", error: message(err) };
    }
    if (seq !== this.seq || workspace !== current()) return;
    this.state = next;
    this.notify();
  }
}
