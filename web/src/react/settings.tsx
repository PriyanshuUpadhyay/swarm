// Settings (⌘,) with six pages. Rows are plain elements with inline buttons; no row has its own
// menu, tooltip or hover card.

import { XIcon, TriangleAlertIcon } from "lucide-react";
import { useEffect, useRef, useSyncExternalStore } from "react";
import type { App } from "../core/app";
import { CARRY_OPTIONS, savedCarry } from "../core/composer";
import { resolveChatExpand, type Prefs, type Theme, type ToolExpandMode } from "../core/nav";
import { PAGES, type Page } from "../core/settings-types";
import { Button } from "../components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "../components/ui/dialog";
import { chooseTheme, fontMono, fontSans, useTheme } from "./appearance";
import { FontRow } from "./settings-fonts";
import { label, Row, Segmented, Toggle, useSettings } from "./settings-shared";
import { AccountsPage } from "./settings-accounts";
import { ProfilesPage } from "./settings-profiles";
import { useDialog } from "./lifecycle-shared";
import { NoticesStatus } from "./settings-notices";
import { updateStatus } from "./update";
import { SetupPage } from "./settings-setup";
import { KeysPage } from "./settings-keys";

// ---- dialog ----

export function SettingsDialog({ app }: { app: App }) {
  const open = useSettings(app, "open");
  const page = useSettings(app, "page");
  return (
    <Dialog open={open} onOpenChange={(o) => !o && app.settings.close()}>
      {open && (
        <DialogContent className="flex h-[min(600px,calc(100vh-104px))] w-[min(780px,calc(100vw-32px))] p-0" data-testid="settings" aria-describedby={undefined}
          onEscapeKeyDown={(event) => { if ((event.target as HTMLElement).closest("[data-settings-inline]")) event.preventDefault(); }}>
          <nav aria-label="Settings pages" className="flex w-44 shrink-0 flex-col gap-0.5 border-r border-border p-2">
            <div className="flex items-center justify-between">
              <DialogTitle className="px-2 pt-1 pb-2">Settings</DialogTitle>
              <Button size="icon-sm" variant="ghost" aria-label="Close Settings" onClick={() => app.settings.close()}><XIcon /></Button>
            </div>
            {PAGES.map(([id, title]) => (
              <button
                key={id}
                className={`rounded-md px-2 py-1.5 text-left text-sm ${page === id ? "bg-selected text-foreground" : "text-muted-foreground hover:bg-hover hover:text-foreground"}`}
                aria-current={page === id ? "page" : undefined}
                data-testid={`settings-page-${id}`}
                onClick={() => app.settings.show(id)}
              >
                {title}
              </button>
            ))}
          </nav>
          <div className="flex min-w-0 flex-1 flex-col" data-testid={`settings-${page}`}>
            <div className="shrink-0 px-5 pt-5"><Banner app={app} /></div>
            <div className="grid min-w-0 content-start gap-4 overflow-y-auto p-5">
              <h2 className="text-lg font-semibold">{PAGES.find(([id]) => id === page)![1]}</h2>
              <PageBody app={app} page={page} />
            </div>
          </div>
        </DialogContent>
      )}
    </Dialog>
  );
}

function PageBody({ app, page }: { app: App; page: Page }) {
  if (page === "appearance") return <AppearancePage app={app} />;
  if (page === "notifications") return <NotificationsPage app={app} />;
  if (page === "profiles") return <ProfilesPage app={app} />;
  if (page === "setup") return <SetupPage app={app} />;
  if (page === "keys") return <KeysPage app={app} />;
  return <AccountsPage app={app} />;
}

/** The refused write, the login note, or a destructive action waiting for its second press. */
function Banner({ app }: { app: App }) {
  const error = useSettings(app, "error");
  const login = useSettings(app, "login");
  const confirm = useDialog(app, "settingsConfirm");
  const banner = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (confirm) banner.current?.querySelector<HTMLButtonElement>("[data-safe]")?.focus();
    else if (error || login) banner.current?.focus();
  }, [confirm, error, login]);
  return (
    <div ref={banner} tabIndex={-1} className="grid gap-2 outline-none">
      {error && (
        <p role="alert" data-testid="settings-error" className="flex items-start gap-1.5 text-sm break-words text-failed select-text">
          <TriangleAlertIcon className="mt-0.5 size-3.5 shrink-0" />
          {error}
        </p>
      )}
      {login && (
        <p role="status" data-testid="login-note" className="rounded-md border border-border px-3 py-2 text-sm">
          Finish signing in to {label(login.provider)} as “{login.account}” in the login pane <code className="font-mono">{login.pane}</code>. Then press Refresh accounts.
        </p>
      )}
      {confirm && (
        <div role="alertdialog" aria-label={confirm.action} data-testid="settings-confirm" className="grid gap-2 rounded-md border border-border px-3 py-2 text-sm">
          <p>{confirm.body}</p>
          <div className="flex gap-2">
            <Button size="sm" variant="destructive" data-testid="settings-confirm-yes" onClick={() => void app.life.confirmed()}>
              {confirm.action}
            </Button>
            <Button size="sm" variant="outline" data-safe onClick={() => app.life.close("settingsConfirm")}>
              Cancel
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}

/** The owner's prefs from the last tree; a write shows once the tree after it arrives. */
function usePrefs(app: App): Prefs {
  return useSyncExternalStore(app.subscribe, () => app.state.tree?.prefs ?? NO_PREFS);
}
const NO_PREFS: Prefs = {};

const TOOL_EXPAND_OPTIONS: [ToolExpandMode, string][] = [
  ["collapsed", "Collapsed"],
  ["preview", "Preview"],
  ["expanded", "Expanded"],
];

const CHAT_TOOL_ROWS: ["commands" | "edits" | "otherTools", string, string, string][] = [
  ["commands", "Commands (Bash)", "Shell and Bash calls. Preview shows the last 5 output lines.", "pref-expand-commands"],
  ["edits", "File edits", "File edits and writes. Preview shows the first 5 lines.", "pref-expand-edits"],
  ["otherTools", "Other tools", "Read, search, and other tools. Preview shows the first 5 lines.", "pref-expand-other-tools"],
];

function ChatDetailSection({ app, prefs }: { app: App; prefs: Prefs }) {
  const expand = resolveChatExpand(prefs);
  return (
    <>
      <div className="mt-2 grid gap-1" data-testid="chat-detail-section">
        <h3 className="text-sm font-semibold">Chat detail</h3>
        <p className="text-xs text-muted-foreground">Default state for each element in chat. Failed tools still open, and clicking any row overrides its default.</p>
      </div>
      <Row title="Thinking" detail="Start thinking blocks expanded.">
        <Toggle label="Thinking" testid="pref-expand-thinking" checked={expand.thinking} onChange={(on) => void app.settings.setPref("chatExpand.thinking", on)} />
      </Row>
      <Row title="Tool groups" detail="Start grouped read and search calls expanded.">
        <Toggle label="Tool groups" testid="pref-expand-tool-groups" checked={expand.toolGroups} onChange={(on) => void app.settings.setPref("chatExpand.toolGroups", on)} />
      </Row>
      {CHAT_TOOL_ROWS.map(([key, title, detail, testid]) => (
        <Row key={key} title={title} detail={detail}>
          <Segmented<ToolExpandMode>
            label={title}
            testid={testid}
            value={expand[key]}
            options={TOOL_EXPAND_OPTIONS}
            onChange={(v) => void app.settings.setPref(`chatExpand.${key}`, v)}
          />
        </Row>
      ))}
    </>
  );
}

function AppearancePage({ app }: { app: App }) {
  const theme = useTheme();
  const sans = fontSans.useChoice();
  const mono = fontMono.useChoice();
  const prefs = usePrefs(app);
  return (
    <div className="grid gap-4">
      <UpdateRow app={app} />
      <Row title="Theme">
        <Segmented<Theme>
          label="Theme"
          testid="pref-theme"
          value={theme}
          options={[
            ["system", "System"],
            ["light", "Light"],
            ["dark", "Dark"],
          ]}
          onChange={(t) => chooseTheme(app, t)}
        />
      </Row>
      <FontRow
        app={app}
        title="UI font"
        kind="sans"
        testid="pref-font-sans"
        value={sans}
        presets={[
          ["swarm", "Swarm (DM Sans)"],
          ["system", "System"],
          ["helvetica", "Helvetica"],
          ["avenir", "Avenir"],
        ]}
        onChange={(f) => fontSans.choose(app, f)}
      />
      <FontRow
        app={app}
        title="Code font"
        kind="mono"
        testid="pref-font-mono"
        value={mono}
        presets={[
          ["swarm", "Swarm (JetBrains Mono)"],
          ["system", "System"],
          ["menlo", "Menlo"],
          ["monaco", "Monaco"],
        ]}
        onChange={(f) => fontMono.choose(app, f)}
      />
      {/* Swarm.app owns zoom in its View menu, so the page has no zoom control of its own. */}
      <div data-testid="zoom-hint">
        <div className="text-sm">Zoom</div>
        <div className="text-xs text-muted-foreground">In Swarm.app, use View › Zoom In, Zoom Out or Actual Size (⌘+, ⌘−, ⌘0). In a browser, use the browser's zoom.</div>
      </div>
      <ChatDetailSection app={app} prefs={prefs} />
      <Row title="Send with" detail="The other key adds a new line in the chat box.">
        <Segmented
          label="Send with"
          testid="pref-send-key"
          value={prefs.sendKey === "return" ? "return" : "commandReturn"}
          options={[
            ["return", "Return"],
            ["commandReturn", "⌘Return"],
          ]}
          onChange={(v) => void app.settings.setPref("sendKey", v)}
        />
      </Row>
      <Row title="Switch to another CLI" detail="What the next CLI gets when this chat switches.">
        <Segmented
          label="Switch to another CLI"
          testid="pref-switch-carry"
          value={savedCarry(prefs)}
          options={CARRY_OPTIONS}
          onChange={(v) => void app.settings.setPref("switchCarry", v)}
        />
      </Row>
      <TerminalHostRow app={app} prefs={prefs} />
    </div>
  );
}

/** Where a new chat runs (ADR 0131). PTY needs nothing else, so tmux is offered only when it is installed. */
function TerminalHostRow({ app, prefs }: { app: App; prefs: Prefs }) {
  const tmux = useSyncExternalStore(app.subscribe, () => app.state.tree?.tmuxAvailable === true);
  if (!tmux) return null;
  return (
    <Row title="Terminal host" detail="Where a new chat runs. A running chat stays where it started.">
      <Segmented
        label="Terminal host"
        testid="pref-terminal-host"
        value={prefs.terminalHost === "tmux" ? "tmux" : "pty"}
        options={[
          ["pty", "PTY"],
          ["tmux", "tmux"],
        ]}
        // Fire-and-forget is safe: choose never rejects, and it shows its own error notice.
        onChange={(v) => void app.settings.setPref("terminalHost", v)}
      />
    </Row>
  );
}

const NOTICES: [keyof NonNullable<Prefs["notices"]> & string, string, string][] = [
  ["post", "Post notices", "A chat that waits for you posts a notice."],
  ["sound", "Play a sound", ""],
  ["done", "Notify when a chat is done", ""],
  ["badge", "Badge the Dock", "The Dock shows the number of chats that need input."],
];

function NotificationsPage({ app }: { app: App }) {
  const prefs = usePrefs(app);
  const tree = useSyncExternalStore(app.subscribe, () => app.state.tree);
  const notices = prefs.notices ?? {};
  const muted = notices.mutedProjects ?? [];
  const projects = tree?.projects ?? [];
  return (
    <div className="grid gap-4">
      <NoticesStatus app={app} />
      {NOTICES.map(([key, title, detail]) => (
        <Row key={key} title={title} detail={detail || undefined}>
          <Toggle label={title} testid={`notice-${key}`} checked={notices[key] !== false} onChange={(on) => void app.settings.setPref(`notices.${key}`, on)} />
        </Row>
      ))}
      <h3 className="mt-2 text-sm font-semibold">Mute projects</h3>
      {projects.length === 0 && <p className="text-sm text-muted-foreground">Import a project to set its mute choice.</p>}
      {projects.map((p) => (
        <Row key={p.path} title={p.title} detail={p.path}>
          <Toggle label={`Mute ${p.title}`} testid="mute-project" checked={muted.includes(p.path)} onChange={(on) => void app.settings.mute(p.path, on)} />
        </Row>
      ))}
    </div>
  );
}

function UpdateRow({ app }: { app: App }) {
  const pending = useSyncExternalStore(updateStatus.subscribe, updateStatus.get);
  return <Row title="Swarm updates" detail={pending ? `Swarm ${pending.version} is installed. Restart the server to use it.` : "Check for a newer version."}>
    <Button size="sm" variant="outline" onClick={() => updateStatus.show(app)}>{pending ? "Restart server…" : "Check for updates"}</Button>
  </Row>;
}
