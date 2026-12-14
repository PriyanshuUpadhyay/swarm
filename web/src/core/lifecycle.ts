// Workspace and chat lifecycle (S3): projects, the
// composer's place lists, switch model, archive, delete, prune and Archived chats, on the P3a, P3b
// and S2 routes. Framework-free; the dialogs read `state`, which is a new object after each change.

import { createStore } from "./store";
import { ApiError, hasLinkedHistory, sleep, type Snapshot } from "./api";
import type { App } from "./app";
import { RunCatalog } from "./run-catalog";
import { chooseModel, handoffCarry, runActive, savedCarry, switchOutcome, type Carry, type Run, type SwitchCarry } from "./composer";
import {
  type NewOptions,
  type Issue,
  type Confirm, type Dialog, isDialog, liveAgents,
  type ClosedChat,
  type ImportableChat,
  type LifeState,
  type LimitPicker,
  type Handoff,
  isSettled,
  endConfirm,
} from "./lifecycle-state";
import { message } from "./app-types";
import type { Profile } from "./settings-types";


export class Lifecycle {
  private readonly store = createStore<LifeState>({ dialog: null, switchModel: null, handoffs: {} });
  get state() { return this.store.state; }
  subscribe = this.store.subscribe;
  /** The CLIs, models and accounts that the run chip and Switch model offer. */
  readonly runs: RunCatalog;
  private roles: Promise<Profile[]> | null = null;

  constructor(private readonly app: App) {
    this.runs = new RunCatalog(() => app.api);
  }

  private setHandoff(h: Handoff, change: Partial<LifeState> = {}) {
    this.set({ ...change, handoffs: { ...this.state.handoffs, [h.old]: h } });
  }

  private set(change: Partial<LifeState>) {
    const next = { ...this.state, ...change };
    if (!next.switchModel) next.limitPicker = null;
    this.store.set(next);
  }

  private get api() {
    return this.app.api;
  }

  /** A `handoff` stream frame. */
  onHandoff(data: Record<string, unknown>) {
    const old = String(data.old_session);
    if (typeof data.fallback === "string") {
      const next = data.session;
      this.app.notice(data.fallback, !next);
      if (typeof next === "string" && next !== old && this.app.draft.openId === old) {
        void this.app.navigation.refreshSnapshot().then(() => {
          if (this.app.draft.openId === old) this.app.navigation.openChat(next, undefined, { keepSurface: true });
        }).catch((err: unknown) => this.app.notice(String(err), true));
      }
      return;
    }

    const h = this.state.handoffs[old];
    if (h && data.attempt === h.attempt && !isSettled(h.phase)) {
      const phase = String(data.phase);
      const carry = data.carry === "file" ? "file" : h.carry;
      // A resume closes the chair's pane from `starting` on; its popover goes with the composer
      // now, so the ended-chat dialog does not open for it.
      const gone = carry === "resume" && phase === "starting" && this.state.switchModel === h.old;
      this.setHandoff({ ...h, phase, carry, canCancel: data.canCancel === true, error: data.error ? String(data.error) : null }, gone ? { switchModel: null } : {});
    }
  }

  dialog<K extends Dialog["kind"]>(kind: K) {
    const { dialog } = this.state;
    return isDialog(dialog, kind) ? dialog : null;
  }

  openDialog(dialog: Dialog | null) {
    this.dialog("confirm")?.done();
    this.set({ dialog });
  }

  close(kind: Dialog["kind"] | "switchModel") {
    if (kind === "switchModel") this.set({ switchModel: null });
    else if (this.dialog(kind)) this.openDialog(null);
  }

  // ---- projects ----

  openProject(mode: "create" | "import", path = "") {
    this.openDialog({ kind: "project", mode, path, importChoice: null, existing: null });
  }

  private updateProject(change: { existing?: string | null; importChoice?: string }) {
    const dialog = this.dialog("project");
    if (dialog) this.set({ dialog: { ...dialog, ...change } });
  }

  /** Create (a full destination path and a name) or Import (a path, and later Git or plain folder). */
  async saveProject(mode: "create" | "import", path: string, name: string, as?: "git" | "folder"): Promise<string | null> {
    this.updateProject({ existing: null });
    try {
      if (mode === "create") {
        const made = await this.api.post<{ notice?: string | null }>("/api/project/create", { path, name });
        if (made.notice) this.app.notice(made.notice);
      } else {
        const done = await this.api.post<{ needsChoice?: boolean }>("/api/project/import", as ? { path, as } : { path });
        if (done.needsChoice) {
          this.updateProject({ importChoice: path });
          return null;
        }
      }
      this.close("project");
      await this.app.navigation.refreshSnapshot();
      return null;
    } catch (err) {
      if (mode === "create" && err instanceof ApiError && err.status === 409) this.updateProject({ existing: path });
      return message(err);
    }
  }

  removeProject(path: string, title: string) {
    void this.ask({
      title: "Remove project?",
      body: `Hide ${title} from the sidebar? Its folder and chats stay on disk.`,
      action: "Remove Project",
      run: () => this.api.post("/api/project/remove", { project: path }),
    });
  }

  editSetupScript(project: string, title: string) {
    this.openDialog({ kind: "setupScript", project, title });
  }

  async saveSetupScript(project: string, script: string): Promise<boolean> {
    const saved = await this.app.navigation.choose({ op: "setup_script", project, setup_script: script });
    if (saved && this.dialog("setupScript")?.project === project) this.close("setupScript");
    return saved;
  }

  // ---- the composer's place lists ----

  options(project: string): Promise<NewOptions> {
    return this.api.get("/api/workspace/new-options", { project });
  }

  /** `git fetch --prune origin`, so the next options read lists the branches origin has now. */
  fetchOrigin(project: string): Promise<unknown> {
    return this.api.post("/api/workspace/fetch", { project });
  }

  async issues(project: string): Promise<Issue[]> {
    return (await this.api.get<{ issues: Issue[] }>("/api/issues", { project })).issues;
  }

  // ---- chats ----

  /** After a profile write in Settings, so the next menu reads the new list. */
  forgetProfiles() {
    this.roles = null;
  }

  /** The profiles for the new-chat menu, read once. */
  profiles(): Promise<Profile[]> {
    this.roles ??= this.api.get<{ profiles: Profile[] }>("/api/roles").then(
      (r) => r.profiles,
      (err) => {
        this.roles = null;
        throw err;
      },
    );
    return this.roles;
  }

  /** End chat… and Archive chat. Live agents ask first (SwarmSessionCloser); Archive then moves the
   *  chat to Archived chats. */
  endChat(session: string, archive: boolean) {
    return this.endChats([session], archive);
  }

  /** End or Archive for the sidebar's selected chats, with one confirm for all of them. */
  async endChats(sessions: string[], archive: boolean): Promise<void> {
    const live = sessions.map((session) => ({ session, agents: liveAgents(this.app, session) }));
    const agents = live.reduce((n, l) => n + l.agents.length, 0);

    const run = async () => {
      for (const { session, agents } of live) {
        this.clearRunPick("pendingSwitch", session);
        this.clearRunPick("endedRun", session);
        for (const agent of agents) await this.api.action("/api/agent/close", { session, agent });
      }
      if (archive) {
        await this.api.action("/api/sessions/archive", { ids: sessions });
        this.app.navigation.rememberArchived(sessions);
        for (const session of sessions) this.app.navigation.leaveChat(session);
      }
    };

    const many = sessions.length > 1;
    if (!agents && !archive) return this.app.notice(many ? "These chats have already ended." : "This chat has already ended.");
    if (!agents) return this.runAction(run);
    // An agent whose turn is over still has an open pane; only a working or blocked one is "running".
    const busy = sessions.flatMap((s) => this.app.agentsOf(s).agents).filter((a) => a.alive && (a.state === "working" || a.state === "blocked")).length;
    return this.ask({ ...endConfirm(sessions.length, this.app.navigation.chatTitle(sessions[0]), archive, agents, busy), run });
  }

  openSwitchModel(session: string, limitPicker?: LimitPicker) {
    // The run chip's popover lives in the open chat's composer.
    if (this.app.draft.openId !== session) this.app.navigation.openChat(session);
    // A settled switch's result stays only until its chat's popover opens again.
    const { [session]: h, ...rest } = this.state.handoffs;
    this.set({ switchModel: session, limitPicker, handoffs: h && !isSettled(h.phase) ? this.state.handoffs : rest });
  }

  private isCurrentSource(session: string, snapshot = this.app.draft.snapshot) {
    return snapshot?.sessions.some((s) => s.id === session) && !snapshot.sessions.some((s) => s.continuation_of === session);
  }

  reconcileRunPicks(snapshot: Snapshot) {
    for (const id of Object.keys(this.state.pendingSwitch ?? {})) {
      if (!this.isCurrentSource(id, snapshot) || this.app.composing.chair(id).unreachable) this.clearRunPick("pendingSwitch", id);
    }
    for (const id of Object.keys(this.state.endedRun ?? {})) {
      if (!this.isCurrentSource(id, snapshot) || !this.app.composing.chair(id).unreachable) this.clearRunPick("endedRun", id);
    }
  }

  private clearRunPick(field: "pendingSwitch" | "endedRun", session: string) {
    const picks = this.state[field];
    if (!picks?.[session]) return;
    const { [session]: _, ...rest } = picks;
    this.set({ [field]: rest });
  }

  runBusy(session: string, limit = false) {
    const chair = this.app.composing.chair(session);
    return (limit ? !chair.usageLimit : runActive(chair)) || (!chair.unreachable && !!chair.disabled) || this.app.composing.input(session).stopping;
  }

  pickRun(session: string, run: Run, limit = false) {
    const chair = this.app.composing.chair(session);
    if (!chair.provider || !run.model || !this.isCurrentSource(session) || this.state.resuming?.[session]) return;
    if (chair.unreachable) {
      if (limit) return;
      this.set({ endedRun: { ...this.state.endedRun, [session]: run } });
      return;
    }

    const current = { provider: chair.provider, model: chair.model, effort: chair.effort, account: chair.account };
    const outcome = switchOutcome(current, run);
    if (outcome === "none") return this.clearRunPick("pendingSwitch", session);
    if (this.runBusy(session, limit)) {
      if (limit) return;
      this.set({ pendingSwitch: { ...this.state.pendingSwitch, [session]: run } });
      return;
    }
    this.clearRunPick("pendingSwitch", session);
    const carry = outcome === "resume" ? "resume" : handoffCarry(chair, savedCarry(this.app.draft.tree?.prefs), limit);
    // switchModel records the failure on the handoff or posts a notice.
    void this.switchModel(session, run.provider, run.model, run.account, run.effort, carry);
  }

  dismissSwitch(session: string) {
    this.clearRunPick("pendingSwitch", session);
  }

  confirmSwitch(session: string) {
    const run = this.state.pendingSwitch?.[session];
    if (!run || this.app.draft.openId !== session || !this.isCurrentSource(session) || this.app.composing.chair(session).unreachable) {
      this.clearRunPick("pendingSwitch", session);
      return;
    }
    if (!this.runBusy(session)) this.pickRun(session, run);
  }

  async nextFavorite(session: string) {
    const chair = this.app.composing.chair(session);
    const { provider, model, effort, account } = chair;
    if (!provider || chair.unreachable) return;
    const favorites = (this.app.draft.tree?.prefs?.favoriteModels ?? []).filter((m) => m.provider === provider);
    if (!favorites.length) return;

    try {
      const [{ providers }, { models }] = await Promise.all([this.runs.providers(), this.runs.models(provider)]);
      if (this.app.draft.openId !== session || this.app.composing.chair(session).model !== model) return;
      const cli = providers.find((p) => p.id === provider);
      const usable = favorites.flatMap((m) => models.filter((listed) => listed.id === m.model));
      const index = usable.findIndex((m) => m.id === model);
      const next = usable[(index + 1) % usable.length];
      if (!cli || !next || next.id === model || !this.isCurrentSource(session)) return;
      const current = { provider, model, effort, account };
      const favoritePick = { session, label: next.label };
      this.set({ favoritePick });
      setTimeout(() => { if (this.state.favoritePick === favoritePick) this.set({ favoritePick: undefined }); }, 1800);
      this.pickRun(session, chooseModel(current, current, cli, next));
    } catch {
      // A failed catalog read cannot prove that a favourite is available.
    }
  }

  /** Native resume or linked handoff; the server owns progress and cancel. */
  async switchModel(old: string, provider: string, model: string | null, account: string | null, effort: string | null = null, carry: SwitchCarry = "file") {
    const running = this.state.handoffs[old];
    if (running && !isSettled(running.phase)) return;

    // A terminal frame can let the owner retry before the previous POST returns.
    const attempt = crypto.randomUUID();
    const current = (): Handoff | undefined => this.state.handoffs[old];
    this.setHandoff({ old, attempt, phase: "preparing", canCancel: true, error: null, carry });

    try {
      const done = await this.api.post<{ session: string }>("/api/chat/continue", {
        old_session: old,
        attempt,
        provider,
        ...(model === null ? {} : { model }),
        carry,
        ...(account ? { account } : {}),
        ...(effort ? { effort } : {}),
      });

      if (current()?.attempt !== attempt) return false;
      await this.app.navigation.refreshSnapshot();
      if (current()?.attempt !== attempt) return false;

      const { [old]: _, ...rest } = this.state.handoffs;
      this.set({ handoffs: rest, ...(this.state.switchModel === old ? { switchModel: null } : {}) });
      // The owner may have left the chat during the handoff or the refresh.
      if (this.state.switchModel === null && this.app.draft.openId === old) {
        this.app.navigation.openChat(done.session, undefined, { keepSurface: true });
      }
      return true;
    } catch (err) {
      const handoff = current();
      if (handoff?.attempt !== attempt) return false;
      const failure = err instanceof ApiError ? err : null;
      const cancelled = failure?.message === "model switch cancelled";
      // Only this chat's open popover shows the error; anywhere else it is a notice.
      if (this.state.switchModel !== old) this.app.notice(cancelled ? "Model switch cancelled." : message(err), !cancelled);

      // The POST error can arrive before the first progress frame.
      const effectiveCarry = failure?.carry ?? handoff.carry ?? carry;
      this.setHandoff({ old, attempt, phase: cancelled ? "cancelled" : "failed", canCancel: false, error: cancelled ? null : message(err), carry: effectiveCarry });
      return false;
    }
  }

  endedRunCarry(session: string, provider: string | null): Carry {
    const chair = this.app.composing.chair(session);
    if (provider === chair.provider) return "clean";
    if (!this.app.panes.chairHasLog(session) && !hasLinkedHistory(this.app.draft.snapshot, session)) return "clean";
    return handoffCarry(chair, savedCarry(this.app.draft.tree?.prefs));
  }

  /** An ended chat starts only on Resume, never while picking its next run. */
  async resumeChat(session: string) {
    if (this.state.resuming?.[session] || !this.isCurrentSource(session)) return;
    const chair = this.app.composing.chair(session);
    if (!chair.unreachable) return;
    const run = this.state.endedRun?.[session];
    const provider = run?.provider ?? chair.provider;
    if (!provider) return;
    const foreign = provider !== chair.provider;

    this.set({ resuming: { ...this.state.resuming, [session]: true }, switchModel: null });
    try {
      if (foreign || !chair.resumable || !this.app.panes.chairHasLog(session)) {
        const carry = this.endedRunCarry(session, provider);
        const next = run ?? chair;
        if (!await this.switchModel(session, provider, next.model, next.account, next.effort, carry)) return;
      } else {
        await this.api.post("/api/chat/resume", {
          session,
          ...(run?.model ? { model: run.model } : {}),
          ...(run?.effort ? { effort: run.effort } : {}),
          ...(run?.account ? { account: run.account } : {}),
        });

        await this.app.navigation.refreshSnapshot();
      }

      this.clearRunPick("endedRun", session);
    } catch (err) {
      this.app.notice(message(err), true);
    } finally {
      const { [session]: _, ...remaining } = this.state.resuming ?? {};
      this.set({ resuming: remaining });
    }
  }

  async cancelSwitch(old: string) {
    const h = this.state.handoffs[old];
    if (!h?.canCancel) return;
    try {
      await this.api.post("/api/chat/continue/cancel", { old_session: h.old, attempt: h.attempt });
    } catch (err) {
      this.app.notice(message(err), true);
    }
  }

  restoreWorkspace(workspace: string) {
    void this.runAction(() => this.api.post("/api/workspace/restore", { workspace }));
  }

  openClosed() {
    this.openDialog({ kind: "closed" });
  }

  async closedChats(): Promise<ClosedChat[]> {
    const { sessions } = await this.api.get<{ sessions: ClosedChat[] }>("/api/sessions/archived");
    return sessions.sort((a, b) => b.archivedAt - a.archivedAt);
  }

  async reopen(session: string) {
    await this.api.action("/api/sessions/unarchive", { ids: [session] });
    this.close("closed");
    // The server's tree shows the chat again about a second later. A chat from another adapter
    // loses its import when archived (ADR 0085), so import it again.
    for (let i = 0; i < 20; i++) {
      await this.app.navigation.refreshSnapshot();
      if (this.app.listsChat(session)) break;
      const imported = (await this.importableChats()).find((c) => c.id === session);
      if (imported) return this.importChat(imported);
      await sleep(250);
    }
    this.app.navigation.openChat(session);
  }

  // ---- Import chats ----

  openImports() {
    this.openDialog({ kind: "imports" });
  }

  async importableChats(): Promise<ImportableChat[]> {
    return (await this.api.get<{ chats: ImportableChat[] }>("/api/chats/importable")).chats;
  }

  /** Lists a chat from another adapter in the sidebar, then opens it. A refused write shows its
   *  notice and keeps the dialog. */
  async importChat(chat: ImportableChat) {
    if (!(await this.app.navigation.choose({ op: "import_chat", workspace: chat.workspace, chat: chat.id }))) return;
    this.close("imports");
    await this.app.navigation.refreshSnapshot();
    this.app.navigation.openChat(chat.id);
  }

  // ---- confirm ----

  ask(confirm: Confirm): Promise<void> {
    return new Promise((done) => this.openDialog({ ...confirm, kind: "confirm", done }));
  }

  /** The confirm dialog's action. A failure keeps the dialog and shows the server's text. */
  async confirmed(): Promise<string | null> {
    const c = this.state.dialog;
    if (c?.kind !== "confirm" && c?.kind !== "settingsConfirm") return null;
    if (c.kind === "settingsConfirm") this.close(c.kind);
    try {
      await c.run();
    } catch (err) {
      return message(err);
    }
    if (c.kind === "confirm") {
      if (this.state.dialog === c) this.set({ dialog: null });
      await this.app.navigation.refreshSnapshot();
      c.done();
    }
    return null;
  }

  /** Runs an action with no dialog; a failure shows the server's text. */
  async runAction(run: () => Promise<unknown>, leaveWorkspace?: string) {
    try {
      await run();
    } catch (err) {
      return this.app.notice(message(err), true);
    }
    if (leaveWorkspace) this.app.navigation.leaveWorkspace(leaveWorkspace);
    await this.app.navigation.refreshSnapshot();
  }
}
