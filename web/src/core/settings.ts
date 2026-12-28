// Usage meters and the minimal Settings view (S5, Scope v1 items 10 and 11). Theme, send key and the
// notice switches are owner choices under `prefs` in choices.json, the file `swarm notices --due`
// and `/api/badge` read (ADR 0077). Profiles and accounts go to `swarm roles` and `swarm accounts`
// with the revision this page read, so a stale page gets a 409 and reloads. Framework-free.

import { message } from "./app-types";
import { createStore } from "./store";
import { ApiError } from "./api";
import type { App } from "./app";
import type { Load } from "./changes";
import type { Command } from "./commands";

import type { Doctor, Hud, SetupPlan, Usage, Roles, ProviderInfo, AccountList, KeyList, Runner, ProfileOp, Page, DoctorItem, SystemFont } from "./settings-types";
import { PAGES, USAGE_PROVIDERS, REFRESH_SECONDS } from "./settings-types";

/** What Set up all runs: each item that needs setup and has no conflict, in row order. A conflict
 *  needs the owner, so its item is left out. */
export function setUpAll(doctor: Doctor, plan: SetupPlan): string[] {
  const conflicted = new Set(plan.conflicts.map((c) => c.group));
  const needed = doctor.items.flatMap((i) => (i.state === "setup" && i.group && !conflicted.has(i.group) ? [i.group] : []));
  return [...new Set(needed)];
}


export type SettingsState = {
  open: boolean;
  page: Page;
  usage: Load<Usage>;
  hud: Load<Hud>;
  /** A HUD install or removal in flight. */
  hudPending: boolean;
  /** When each provider may refresh again, in ms since 1970, from the server's `next_in_seconds`. */
  nextRefresh: Record<string, number>;
  refreshing: string | null;
  roles: Load<Roles>;
  profileDrafts: Record<string, Runner[]>;
  providers: ProviderInfo[];
  accounts: Record<string, Load<AccountList>>;
  /** A profile or account write in flight. */
  busy: boolean;
  /** The last refused write or failed read, shown on the page. */
  error: string | null;
  /** The pane a login opened in, where the owner finishes signing in. */
  login: { provider: string; account: string; pane: string } | null;
  doctor: Load<Doctor>;
  plan: Load<SetupPlan>;
  /** A Set up the owner pressed: the files its plan writes, shown until Apply or Cancel. */
  pending: { items: string[]; files: SetupPlan["files"]; commands: NonNullable<SetupPlan["commands"]>; digest: string } | null;
  keys: Load<KeyList>;
  fonts: Load<SystemFont[]>;
};

const CONFLICT = "changed elsewhere. The page was reloaded; try again.";

/** "2h 5m", "3d 4h", "4m": the time to a reset, for a meter row. */
export function untilText(seconds: number): string {
  const s = Math.max(0, Math.round(seconds));
  const d = Math.floor(s / 86400);
  const h = Math.floor((s % 86400) / 3600);
  const m = Math.ceil((s % 3600) / 60);
  if (d) return h ? `${d}d ${h}h` : `${d}d`;
  if (h) return m && m < 60 ? `${h}h ${m}m` : `${h}h`;
  return `${Math.max(1, m)}m`;
}

/** "4:05": the wait before the next refresh. */
export const waitText = (ms: number) => {
  const s = Math.ceil(ms / 1000);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
};

/**
 * The first-run card shows once the tree is loaded: the HUD app exists, is not installed, and the owner never answered.
 * While the HUD state is still unknown its space is held, so the sections below do not jump when it appears.
 */
export function hudCard(hud: Load<Hud>, treeLoaded: boolean, asked: boolean | undefined): "show" | "hold" | "none" {
  if (!treeLoaded || asked === true) return "none";
  if (hud.state === "idle" || hud.state === "loading") return "hold";
  return hud.state === "ready" && hud.data.app !== null && !hud.data.installed ? "show" : "none";
}

/** A Claude or Codex account, or that CLI's own login, is signed in, so a chat can start. */
export function signedIn(accounts: SettingsState["accounts"]): boolean {
  return Object.values(accounts).some((list) => list.state === "ready" && list.data.accounts.some((a) => a.auth_state === "signed_in"));
}

export class Settings {
  private readonly store = createStore<SettingsState>({
    open: false,
    page: "appearance",
    usage: { state: "idle" },
    hud: { state: "idle" },
    hudPending: false,
    nextRefresh: {},
    refreshing: null,
    roles: { state: "idle" },
    profileDrafts: {},
    providers: [],
    accounts: {},
    busy: false,
    error: null,
    login: null,
    doctor: { state: "idle" },
    plan: { state: "idle" },
    pending: null,
    keys: { state: "idle" },
    fonts: { state: "idle" },
  });
  get state() { return this.store.state; }
  subscribe = this.store.subscribe;
  /** Counts HUD writes, so a read that began before a write cannot overwrite its reply. */
  private hudWrites = 0;
  /** Counts setup reads, so an older doctor reply cannot overwrite a newer one. */
  private setupReads = 0;

  constructor(private readonly app: App) {}

  private set = this.store.patch;

  private get api() {
    return this.app.api;
  }

  show(page: Page = this.state.page) {
    this.app.life.close("settingsConfirm");
    this.set({ open: true, page, error: null, pending: null });
    if (page === "appearance") void this.loadFonts();
    if (page === "profiles") void this.loadRoles();
    // loadSetup keeps its errors in state.doctor and state.plan, so nothing waits for it.
    if (page === "setup") void this.loadSetup();
    if (page === "keys") void this.loadKeys();
    if (page === "accounts") {
      for (const p of USAGE_PROVIDERS) void this.loadAccounts(p);
      void this.loadUsage();
      // loadHud keeps its own error in state.hud, so nothing waits for it.
      void this.loadHud();
    }
  }

  close() {
    this.app.life.close("settingsConfirm");
    this.set({ open: false, login: null });
  }

  // ---- usage ----

  /** The meters as Orca last read them, with no refresh. */
  async loadUsage() {
    if (this.state.usage.state === "idle") this.set({ usage: { state: "loading" } });
    try {
      this.set({ usage: { state: "ready", data: await this.api.get<Usage>("/api/usage") } });
    } catch (err) {
      this.set({ usage: { state: "error", error: message(err) } });
    }
  }

  /** Asks the provider for new meters, once per 300 s. A press in the wait does nothing. */
  async refreshUsage(provider: string) {
    if (this.state.refreshing || Date.now() < (this.state.nextRefresh[provider] ?? 0)) return;
    this.set({ refreshing: provider });
    try {
      const r = await this.api.post<Usage & { refresh: { next_in_seconds: number } }>("/api/usage/refresh", { provider });
      // A refresh reply holds this provider's meters, a cooldown reply every provider's; only this
      // provider's are taken, so the others are not doubled.
      const others = this.state.usage.state === "ready" ? this.state.usage.data.meters.filter((m) => m.provider !== provider) : [];
      const mine = r.meters.filter((m) => m.provider === provider);
      this.set({ usage: { state: "ready", data: { meters: [...others, ...mine] } }, nextRefresh: { ...this.state.nextRefresh, [provider]: Date.now() + r.refresh.next_in_seconds * 1000 } });
    } catch (err) {
      // The server held the slot when it started the call, so the next one waits the full limit.
      this.set({ error: `Usage refresh failed: ${message(err)}`, nextRefresh: { ...this.state.nextRefresh, [provider]: Date.now() + REFRESH_SECONDS * 1000 } });
      this.app.notice(`Usage refresh failed: ${message(err)}`, true);
    } finally {
      this.set({ refreshing: null });
    }
  }

  // ---- usage HUD ----

  async loadHud() {
    const writes = this.hudWrites;
    try {
      const data = await this.api.get<Hud>("/api/hud");
      if (writes === this.hudWrites) this.set({ hud: { state: "ready", data } });
    } catch (err) {
      if (writes === this.hudWrites) this.set({ hud: { state: "error", error: message(err) } });
    }
  }

  /** Installs or removes the login item; the switch shows what the server reports. */
  async setHud(on: boolean) {
    this.hudWrites++;
    this.set({ hudPending: true });
    try {
      this.set({ hud: { state: "ready", data: await this.api.post<Hud>("/api/hud", { on }) } });
    } catch (err) {
      // The Home card asks once, so the notice names where to try again.
      this.app.notice(`Usage HUD failed: ${message(err)}. Try again in Settings › Accounts.`, true);
      await this.loadHud();
    } finally {
      // A read that started during the write may carry the state before it, so drop its reply too.
      this.hudWrites++;
      this.set({ hudPending: false });
    }
  }

  // ---- preferences ----

  private favoriteWrites = Promise.resolve();

  toggleFavorite(pair: import("./nav").ModelChoice) {
    // Capture the picker's action before a refresh or a queued click changes the list.
    const same = (item: typeof pair) => item.provider === pair.provider && item.model === pair.model;
    const add = !this.app.state.tree?.prefs.favoriteModels?.some(same);
    // Favorites queue outside writeChoice. A conflict also cancels toggles waiting here.
    const current = this.app.choiceGuard();
    this.favoriteWrites = this.favoriteWrites.then(async () => {
      if (!current()) return;
      // This preference replaces the entire list. Do not overwrite a newer saved toggle.
      if (this.app.draft.tree?.revision !== this.app.revision) await this.app.navigation.refreshSnapshot();
      if (!current()) return;
      const { tree, error } = this.app.draft;
      if (!tree || tree.revision !== this.app.revision) {
        this.app.notice(error ?? tree?.choicesError ?? "Favorites are reloading. Try again.", true);
        return;
      }

      const favorites = tree.prefs.favoriteModels ?? [];
      if (favorites.some(same) === add) return;
      await this.setPref("favoriteModels", add ? [...favorites, pair] : favorites.filter((item) => !same(item)));
    });
    return this.favoriteWrites;
  }

  async setPref(key: string, value: Extract<import("./nav").ChoiceOp, { op: "pref" }>["value"]): Promise<boolean> {
    const saved = await this.app.navigation.choose({ op: "pref", key, value });
    if (saved && (key === "favoriteModels" || key === "newChatModel" || key === "switchCarry")) await this.app.navigation.refreshSnapshot();
    return saved;
  }

  mute(project: string, muted: boolean): Promise<boolean> {
    return this.app.navigation.choose({ op: "mute_project", project, muted });
  }

  // ---- profiles ----

  setProfileDraft(name: string, runners: Runner[] | null) {
    const profileDrafts = { ...this.state.profileDrafts };
    if (runners) profileDrafts[name] = runners;
    else delete profileDrafts[name];
    this.set({ profileDrafts });
  }

  async loadRoles() {
    if (this.state.roles.state !== "ready") this.set({ roles: { state: "loading" } });
    try {
      const [roles, providers] = await Promise.all([
        this.api.get<Roles>("/api/roles"),
        this.state.providers.length ? null : this.api.get<{ providers: ProviderInfo[] }>("/api/providers").then((r) => r.providers),
      ]);
      this.set({ roles: { state: "ready", data: roles }, ...(providers ? { providers } : {}) });
    } catch (err) {
      this.set({ roles: { state: "error", error: message(err) } });
    }
  }

  /** One profile write on the revision this page read. True when it saved. */
  async profileOp(op: ProfileOp): Promise<boolean> {
    const roles = this.state.roles;
    if (roles.state !== "ready" || this.state.busy) return false;
    return this.write(
      () => this.api.post("/api/roles", { revision: roles.data.revision, ...op }),
      "Profiles",
      () => {
        this.app.life.forgetProfiles();
        return this.loadRoles();
      },
    );
  }

  // ---- accounts ----

  async loadAccounts(provider: string) {
    if (this.state.accounts[provider]?.state !== "ready") this.set({ accounts: { ...this.state.accounts, [provider]: { state: "loading" } } });
    let next: Load<AccountList>;
    try {
      next = { state: "ready", data: await this.api.get<AccountList>("/api/accounts", { provider }) };
    } catch (err) {
      next = { state: "error", error: message(err) };
    }
    this.set({ accounts: { ...this.state.accounts, [provider]: next } });
  }

  /** Opens the provider's own login in a pane that swarm starts; the browser never sees a
   *  credential. The account is registered first, so a failed pane still lists it. */
  async login(provider: string, name: string): Promise<boolean> {
    const list = this.state.accounts[provider];
    if (list?.state !== "ready" || this.state.busy) return false;
    let pane = "";
    const ok = await this.write(
      async () => {
        const r = await this.api.post<{ pane: string }>("/api/accounts/login", { provider, name, revision: list.data.revision, workspace: this.app.state.workspace ?? undefined });
        pane = r.pane;
      },
      "Accounts",
      () => this.reloadAccounts(),
    );
    if (ok) this.set({ login: { provider, account: name, pane } });
    return ok;
  }

  /** Clears swarm's account list. Provider homes, sign-ins and usage caches stay. */
  resetAccounts() {
    const list = USAGE_PROVIDERS.map((p) => this.state.accounts[p]).find((l) => l?.state === "ready");
    if (list?.state !== "ready") return;
    this.ask("Reset accounts to the provider defaults? Swarm forgets the accounts it added; their folders and sign-ins stay.", "Reset accounts", () =>
      this.write(() => this.api.post("/api/accounts/reset", { revision: list.data.revision }), "Accounts", () => this.reloadAccounts()),
    );
  }

  private reloadAccounts() {
    return Promise.all([...USAGE_PROVIDERS.map((p) => this.loadAccounts(p)), this.loadUsage()]);
  }

  // ---- setup & doctor ----

  async loadSetup() {
    const loading = { state: "loading" } as const;
    if (this.state.doctor.state !== "ready") this.set({ doctor: loading, plan: loading });
    const load = async <T>(path: string): Promise<Load<T>> => {
      try {
        return { state: "ready", data: await this.api.get<T>(path) };
      } catch (err) {
        return { state: "error", error: message(err) };
      }
    };
    const read = ++this.setupReads;
    const [doctor, plan] = await Promise.all([load<Doctor>("/api/doctor"), load<SetupPlan>("/api/setup/plan")]);
    if (read === this.setupReads) this.set({ doctor, plan });
  }

  /** Shows what a Set up of `items` writes and runs. Nothing is written until applySetUp. */
  async setUp(items: string[]) {
    // busy also blocks a second press, so an older plan reply cannot replace a newer preview.
    if (this.state.busy || items.length === 0) return;
    this.set({ busy: true, error: null, pending: null });
    try {
      const p = await this.api.get<SetupPlan>("/api/setup/plan", { only: items.join(",") });
      this.set({ pending: { items, files: p.files, commands: p.commands ?? [], digest: p.digest } });
    } catch (err) {
      this.set({ error: message(err) });
    } finally {
      this.set({ busy: false });
    }
  }

  cancelSetUp() {
    this.set({ pending: null });
  }

  /** Applies the shown plan with its digest, so a file that changed since the owner saw it is a
   *  409. */
  applySetUp(): Promise<boolean> {
    const pending = this.state.pending;
    if (this.state.busy || !pending) return Promise.resolve(false);
    this.set({ pending: null });
    return this.write(
      async () => {
        await this.api.post("/api/setup/apply", { only: pending.items.join(","), digest: pending.digest });
      },
      "Setup",
      // The Home card reads the HUD from its own state, so a HUD setup reloads that too.
      () => Promise.all([this.loadSetup(), pending.items.includes("hud") && this.loadHud()]),
    );
  }

  setUpItem(item: DoctorItem) {
    return item.group ? this.setUp([item.group]) : Promise.resolve();
  }

  // ---- API keys ----

  async loadKeys() {
    if (this.state.keys.state !== "ready") this.set({ keys: { state: "loading" } });
    try {
      this.set({ keys: { state: "ready", data: await this.api.get<KeyList>("/api/keys") } });
    } catch (err) {
      this.set({ keys: { state: "error", error: message(err) } });
    }
  }

  async loadFonts() {
    if (this.state.fonts.state === "ready" || this.state.fonts.state === "loading") return;
    this.set({ fonts: { state: "loading" } });
    try {
      const reply = await this.api.get<{ fonts?: SystemFont[] }>("/api/fonts");
      this.set({ fonts: { state: "ready", data: Array.isArray(reply.fonts) ? reply.fonts : [] } });
    } catch (err) {
      this.set({ fonts: { state: "error", error: message(err) } });
    }
  }

  /** Adds or replaces one key in the Keychain. The value is sent once and never kept in state. */
  saveKey(name: string, value: string): Promise<boolean> {
    if (this.state.busy) return Promise.resolve(false);
    return this.write(() => this.api.post("/api/keys", { name, value }), "Keys", () => this.loadKeys());
  }

  removeKey(name: string, label: string) {
    this.ask(`Remove the ${label} key from the Keychain? Tools that need it stop using it.`, "Remove key", () =>
      this.write(() => this.api.post("/api/keys", { name }), "Keys", () => this.loadKeys()),
    );
  }

  // ---- shared ----

  ask(body: string, action: string, run: () => Promise<unknown>) {
    this.app.life.openDialog({ kind: "settingsConfirm", body, action, run });
  }

  /** Runs one owner write. A stale revision reloads the page and says so; any other refusal shows
   *  its text. Nothing retries, so a write never lands on a state the owner did not see. */
  private async write(run: () => Promise<unknown>, what: string, reload: () => Promise<unknown>): Promise<boolean> {
    this.set({ busy: true, error: null, login: null });
    try {
      await run();
      await reload();
      return true;
    } catch (err) {
      const stale = err instanceof ApiError && err.status === 409;
      this.set({ error: stale ? `${what} ${CONFLICT}` : message(err) });
      await reload();
      return false;
    } finally {
      this.set({ busy: false });
    }
  }

  commands(): Command[] {
    return [
      { id: "settings", title: "Settings…", chord: "Meta+,", run: () => this.show() },
      ...PAGES.map(([page, title]) => ({ id: `settings.${page}`, title: `Settings: ${title}`, run: () => this.show(page) })),
      ...USAGE_PROVIDERS.map((p) => ({ id: `usage.refresh.${p}`, title: `Refresh ${p === "claude" ? "Claude" : "Codex"} Usage`, run: () => void this.refreshUsage(p) })),
    ];
  }
}
