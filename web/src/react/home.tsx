// Home (HomeView), the workspace landing (SessionsWindow.workspaceLanding), and the one name dialog.

import { CircleCheckIcon, CircleIcon } from "lucide-react";
import { useEffect, useState, useSyncExternalStore } from "react";
import type { App } from "../core/app";
import type { Load } from "../core/changes";
import { recentWork, workspaceRow } from "../core/nav";
import { hudCard } from "../core/settings";
import { USAGE_PROVIDERS, type Usage } from "../core/settings-types";
import { Button } from "../components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "../components/ui/dialog";
import type { Ask } from "../core/app-types";
import { useDialog } from "./lifecycle-shared";
import { Input } from "../components/ui/input";
import { StatusGlyph } from "./status";
import { NoticesCard } from "./notices";
import { ComposerPage } from "./composer-new";
import { composerInPage } from "../core/new-chat-places";

export function Home({ app }: { app: App }) {
  const view = useSyncExternalStore(app.subscribe, () => app.state);
  const recent = recentWork(view.tree, app.state.snapshot, 8);
  const hasProject = (view.tree?.sections.length ?? 0) > 0;
  const hasChat = recent.length > 0;
  const doctor = useSyncExternalStore(app.settings.subscribe, () => app.settings.state.doctor);
  const setupDone = doctor.state === "ready" && doctor.data.items.every((item) => item.state === "ok");
  useEffect(() => { void app.settings.loadSetup(); }, [app]);
  const hasAccount = useSyncExternalStore(app.settings.subscribe, () => signedIn(app.settings.state.usage));
  const hud = useSyncExternalStore(app.settings.subscribe, () => app.settings.state.hud);
  const hudPending = useSyncExternalStore(app.settings.subscribe, () => app.settings.state.hudPending);
  // Fire-and-forget is safe: loadHud catches its own errors into the hud state.
  useEffect(() => void app.settings.loadHud(), [app]);
  // loadUsage keeps its errors in state.usage, so nothing waits for it.
  useEffect(() => {
    if (app.settings.state.usage.state === "idle") void app.settings.loadUsage();
  }, [app]);
  const card = hudCard(hud, view.tree !== null, view.tree?.prefs.usageHUDAsked);
  const answer = (add: boolean) => {
    if (hudPending) return;
    // Fire-and-forget is safe: choose shows a refused write as a notice, and setHud posts its own.
    void app.settings.setPref("usageHUDAsked", true);
    if (add) void app.settings.setHud(true);
  };
  return (
    <div className="min-h-0 flex-1 overflow-y-auto" data-testid="home">
      <div className="flex justify-center pt-8">
        <ComposerPage app={app} />
      </div>
      {(view.tree !== null || view.error) && (
      <div className="mx-auto grid max-w-[760px] gap-8 px-8 py-8">
        <div className="flex gap-2">
          <Button variant="outline" size="sm" onClick={() => app.life.openProject("import")}>
            Import Project…
          </Button>
          <Button variant="outline" size="sm" onClick={() => app.life.openProject("create")}>
            Create Project…
          </Button>
        </div>
        <NoticesCard app={app} />
        {card !== "none" && (
          <section
            className={`grid gap-2 rounded-md border border-border px-4 py-3${card === "hold" ? " invisible" : ""}`}
            aria-label="Usage HUD"
            aria-hidden={card === "hold" || undefined}
            data-testid={card === "show" ? "hud-card" : undefined}
          >
            <h2 className="font-semibold">Add the usage HUD?</h2>
            <p className="text-sm text-muted-foreground">See Claude and Codex limits at the notch. It starts at login; you can turn it off in Settings › Accounts.</p>
            <div className="flex gap-2">
              {/* aria-disabled, not disabled: a disabled button drops keyboard focus to the page body. */}
              <Button size="sm" data-testid="hud-add" aria-disabled={hudPending || undefined} onClick={() => answer(true)}>
                {hudPending ? "Adding…" : "Add"}
              </Button>
              <Button size="sm" variant="ghost" data-testid="hud-skip" aria-disabled={hudPending || undefined} onClick={() => answer(false)}>
                Not now
              </Button>
            </div>
            <p role="status" className="sr-only">
              {hudPending ? "Adding the usage HUD…" : ""}
            </p>
          </section>
        )}
        {view.error && <p className="text-sm text-failed select-text">Chats unavailable: {view.error}</p>}
        {(!hasProject || !hasChat || !setupDone) && (
          <section className="grid gap-3" aria-label="Get started">
            <h2 className="text-lg font-semibold">Get started</h2>
            <Step done={setupDone} title="Set up this Mac" run={() => app.settings.show("setup")} />
            {doctor.state === "error" && <p className="text-sm text-failed">Could not check setup. Open Setup &amp; doctor to try again.</p>}
            <Step done={hasProject} title="Import a project" run={() => app.life.openProject("import")} />
            <Step done={hasAccount} title="Sign in to an account" run={() => app.settings.show("accounts")} />
            <Step done={hasChat} title="Start a chat" run={hasProject ? () => app.newChat.open() : undefined} />
          </section>
        )}
        <section className="grid gap-1" aria-label="Recent work">
          <h1 className="mb-2 text-lg font-semibold">Recent work</h1>
          {recent.length === 0 && <p className="text-muted-foreground">Your recent chats appear here.</p>}
          {recent.map((r) => (
            <button
              key={r.session}
              data-testid="recent-chat"
              title={r.workspacePath}
              onClick={() => app.navigation.openChat(r.session)}
              className="flex min-h-9 items-center gap-3 border-b border-border px-1 py-1.5 text-left hover:bg-hover"
            >
              <span className="grid w-4 place-items-center">{r.status && <StatusGlyph status={r.status} />}</span>
              <span className="grid min-w-0 flex-1">
                <span className="truncate font-medium">{r.title}</span>
                <span className="truncate text-xs text-muted-foreground">{r.project && r.project !== r.workspace ? `${r.project} · ${r.workspace}` : r.workspace}</span>
              </span>
              <span className="text-xs text-muted-foreground tabular-nums">{r.age}</span>
            </button>
          ))}
        </section>
      </div>
      )}
    </div>
  );
}

/** A first-run step: its action, or the phase that brings it. */
/** A Claude or Codex account with a sign-in, from the cached meters the sidebar footer reads. */
function signedIn(usage: Load<Usage>): boolean {
  return usage.state === "ready" && usage.data.meters.some((m) => USAGE_PROVIDERS.includes(m.provider) && m.state !== "no_source" && m.reason_code !== "no_credentials");
}

function Step({ done, title, run }: { done: boolean; title: string; run?: () => void }) {
  return (
    <div className="flex items-center gap-3">
      {done ? <CircleCheckIcon className="size-4 text-done" aria-label="Done" /> : <CircleIcon className="size-4 text-muted-foreground" aria-label="To do" />}
      <Button variant="ghost" size="sm" disabled={!run} onClick={run}>
        {title}
      </Button>
    </div>
  );
}

/** A selected workspace with no chat open. */
export function WorkspaceLanding({ app }: { app: App }) {
  const view = useSyncExternalStore(app.subscribe, () => app.state);
  const row = workspaceRow(view.tree, view.workspace);
  const chats = recentWork(view.tree, app.state.snapshot, Infinity).filter((chat) => chat.workspacePath === view.workspace);
  return (
    <div className="flex flex-1 flex-col items-center justify-center-safe gap-4 overflow-y-auto py-6" data-testid="workspace-landing">
      <h2 className="text-lg font-semibold">{row?.title ?? view.workspace?.split("/").pop()}</h2>
      {composerInPage(view) && <ComposerPage app={app} />}
      <p className="text-muted-foreground">{view.tabs?.tabs.some((tab) => tab.pending === null) ? "Pick a tab, or start a new chat." : "This workspace has no open chats."}</p>
      {chats.length > 0 && <div className="grid w-full max-w-lg gap-1 px-4" aria-label="Workspace chats">
        {chats.map((chat) => <button key={chat.session} data-testid="workspace-chat" onClick={() => app.navigation.openChat(chat.session)}
          className="flex items-center gap-3 rounded px-2 py-2 text-left hover:bg-hover">
          {chat.status && <StatusGlyph status={chat.status} />}<span className="min-w-0 flex-1 truncate">{chat.title}</span>
          <span className="text-xs text-muted-foreground">{chat.age}</span>
        </button>)}
      </div>}
      <p className="text-xs text-muted-foreground">⌘T starts a chat here with no prompt. Reopen the last closed tab with ⇧⌘T.</p>
      {row && !row.newChatEnabled && <p className="text-sm text-muted-foreground">{row.archived ? "This workspace is archived." : "This workspace is read-only."}</p>}
    </div>
  );
}

/** The app's one name dialog. */
export function AskDialog({ app }: { app: App }) {
  const ask = useDialog(app, "rename");
  return (
    <Dialog open={ask !== null} onOpenChange={(o) => !o && app.life.close("rename")}>
      {ask && (
        <DialogContent className="w-[min(400px,calc(100vw-32px))] p-4" aria-describedby={undefined}>
          <AskBody app={app} ask={ask} key={ask.title + ask.value} />
        </DialogContent>
      )}
    </Dialog>
  );
}

function AskBody({ app, ask }: { app: App; ask: Ask }) {
  const [name, setName] = useState(ask.value);
  // An empty rename clears the saved name.
  const save = () => {
    app.life.close("rename");
    if (name.trim() !== ask.value.trim()) ask.save(name.trim());
  };
  return (
    <form
      className="grid gap-3"
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
    >
      <DialogTitle>{ask.title}</DialogTitle>
      <Input
        autoFocus
        aria-label="Name"
        data-testid="ask-name"
        value={name}
        onChange={(e) => setName(e.target.value)}
        onFocus={(e) => e.target.select()}
      />
      <div className="flex justify-end gap-2">
        <Button type="button" variant="ghost" size="sm" onClick={() => app.life.close("rename")}>
          Cancel
        </Button>
        <Button type="submit" size="sm" data-testid="ask-save">
          Save
        </Button>
      </div>
    </form>
  );
}
