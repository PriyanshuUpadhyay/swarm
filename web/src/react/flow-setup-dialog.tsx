import { useState, type ReactNode } from "react";
import { Button } from "../components/ui/button";
import { Input } from "../components/ui/input";
import type { SetupStep } from "../core/flow";
import { copyText } from "./copy";
import { dataText } from "./flow-rows";
import { ErrorLine, Frame, Label } from "./lifecycle-shared";

/** `number`: a whole number, sent only when the field is not empty. */
type Field = { name: string; label: string; initial?: string; secret?: boolean; list?: boolean; number?: boolean; hint?: string };

const SLACK_MANIFEST = JSON.stringify({
  display_information: { name: "Flow" },
  features: { bot_user: { display_name: "Flow", always_online: false } },
  oauth_config: { scopes: { bot: ["channels:history"] } },
  settings: { event_subscriptions: { bot_events: ["message.channels"] }, socket_mode_enabled: true },
}, null, 2);

/** The fields and the text of each step's dialog. A secret field goes only to Keychain. */
const STEPS: Partial<Record<string, { title: string; text: string; fields: Field[]; submit?: string }>> = {
  paperclip: { title: "Paperclip address", text: "The loopback address where Paperclip answers on this Mac.", fields: [
    { name: "api_url", label: "API address", initial: "http://127.0.0.1:3100" },
    { name: "web_url", label: "Web address (optional; the API address when empty)" },
  ] },
  company: { title: "Create the Flow company", text: "This makes a Paperclip company and project that only Flow uses. The trusted clone is a full git clone with a remote origin; each run copies it.", fields: [
    { name: "name", label: "Company name", initial: "Flow" },
    { name: "clone", label: "Trusted clone folder", hint: "/Users/you/code/repo" },
    { name: "base_branch", label: "Base branch", initial: "main" },
  ] },
  routine: { title: "Create the agent and routine", text: "This makes the Flow agent (it runs flow-wrap with /usr/bin/true), a routine that queues each wake, and its webhook trigger. The trigger bearer goes into Keychain and never shows here. flow-receiver restarts.", fields: [] },
  proxy: { title: "flow-proxy address", text: "The loopback address where flow-proxy listens. It is the only Paperclip address that an agent can reach.", fields: [
    { name: "agent_api_url", label: "flow-proxy address", initial: "http://127.0.0.1:39020" },
  ] },
  limits: { title: "Change limits", text: "flow-wrap stops a task tree that grows past the task limit, and flow-watchdog declines an ask-first request that waits longer than the wait. An empty field keeps the saved value.", fields: [
    // The server names each limit's range when it refuses a value; the row shows the saved ones.
    { name: "tree_task_limit", label: "Tasks in one tree", number: true },
    { name: "ask_first_deadline_secs", label: "Ask-first wait in seconds", number: true },
  ] },
  keys: { title: "Make Paperclip keys", text: "In local_trusted mode this stores a one-time bridge key. Then switch Paperclip to authenticated and restart it (see paperclip-flow/state/proxy.md), and use Make keys again: it makes the board key and the read key and stores them in Keychain. This can take a minute.", fields: [], submit: "Make keys" },
  slack: { title: "Set up Slack", text: "Create the app from this manifest: Socket Mode on, bot scope channels:history only, event message.channels. Make an app-level token with connections:write only. Install the app in the pilot workspace and invite the bot to the channel. flow-receiver restarts after you save.", fields: [
    { name: "workspace_id", label: "Workspace ID" },
    { name: "channel_ids", label: "Channel IDs (comma between)", list: true },
    { name: "app_token", label: "App-level token (empty keeps the stored one)", secret: true },
  ] },
  linear: { title: "Set up Linear", text: "In Linear Settings → API → Webhooks, make one webhook for Issues of the approved team, at https://<host>/linear. Copy its signing secret and the IDs below. Then do the Cloudflare lines below once. flow-receiver restarts after you save.", fields: [
    { name: "organization_id", label: "Organization ID" },
    { name: "team_id", label: "Team ID" },
    { name: "trigger_label_id", label: "Trigger label ID" },
    { name: "closed_state_ids", label: "Closed state IDs (comma between)", list: true },
    { name: "canceled_state_ids", label: "Canceled state IDs (comma between)", list: true },
    { name: "public_host", label: "Public host", hint: "flow.example.com" },
    { name: "signing_secret", label: "Signing secret (empty keeps the stored one)", secret: true },
  ] },
  agent_user: { title: "Set up the agent user", text: "Each boxed agent step runs as the hidden user _flowagent. Run this once in Terminal.app from the swarm checkout: sudo asks for your admin password, which this page cannot take. It makes the user and its one sudoers rule. Then choose Check again.", fields: [] },
  jobs: { title: "Install the background jobs", text: "Run this once from the swarm checkout, after the Paperclip, company and flow-proxy rows pass. It installs the Flow binaries under ~/.swarm/flow-bin and loads flow-receiver, flow-watchdog and flow-proxy.", fields: [] },
};

function CopyLine({ text, what }: { text: string; what: string }) {
  return <div className="flex min-w-0 items-start gap-2">
    <code className={`min-w-0 grow rounded-sm bg-selected px-2 py-1 ${dataText}`}>{text}</code>
    <Button type="button" size="sm" variant="outline" onClick={() => void copyText(text, what)}>Copy</Button>
  </div>;
}

/** Steps with no POST: the dialog shows a command that the owner runs once. */
const GUIDES = new Set(["jobs", "agent_user"]);

/** The dialog of one setup step: its guide, its fields, and one button. */
export function SetupDialog({ step, label, detail, busy, submit, onClose, onCheck }: {
  step: string; label: string; detail: string; busy: boolean;
  submit: (body: SetupStep) => Promise<string | null>;
  onClose: () => void;
  /** Close and read the rows again, after a step outside swarm. */
  onCheck: () => void;
}) {
  const spec = STEPS[step] ?? { title: label, text: detail, fields: [] };
  // Secret values live only in this state, which goes when the dialog closes.
  const [values, setValues] = useState<Partial<Record<string, string>>>(
    () => Object.fromEntries(spec.fields.map((field) => [field.name, field.initial ?? ""])),
  );
  const [failure, setFailure] = useState<string | null>(null);
  const host = values.public_host?.trim() || "<host>";

  let guide: ReactNode = null;
  if (step === "slack") guide = <CopyLine text={SLACK_MANIFEST} what="Slack app manifest" />;
  if (step === "jobs") guide = <CopyLine text="paperclip-flow/scripts/launchd.sh install" what="install command" />;
  if (step === "agent_user") guide = <CopyLine text="sudo paperclip-flow/scripts/agent-user.sh install" what="setup command" />;
  if (step === "linear") guide = <div className="grid gap-2">
    <CopyLine text={`expose define flow-linear ${host} 39010 no`} what="tunnel command" />
    <CopyLine text={`${host} ^/linear$`} what="expose.paths line" />
    <p className="text-xs text-muted-foreground">Cloudflare WAF custom rule, action Block:</p>
    <CopyLine text={`(http.host eq "${host}" and (http.request.method ne "POST" or http.request.uri.path ne "/linear"))`} what="WAF rule" />
  </div>;

  async function save() {
    if (busy) return;
    setFailure(null);
    const body: SetupStep = { step };
    for (const field of spec.fields) {
      const value = values[field.name]?.trim() ?? "";
      if (field.list) body[field.name] = value.split(",").map((part) => part.trim()).filter(Boolean);
      // A number past 2^53 would lose digits, and past about 1e308 becomes null in JSON.
      else if (field.number && value && !(/^\d+$/.test(value) && Number.isSafeInteger(Number(value)))) {
        return setFailure(`${field.label}: type a whole number`);
      }
      else if (field.number) { if (value) body[field.name] = Number(value); }
      else if (!field.secret || value) body[field.name] = value;
    }
    const failed = await submit(body);
    if (failed) setFailure(failed);
    else onClose();
  }

  return <Frame open onClose={() => { if (!busy) onClose(); }} title={spec.title} description={spec.text}
    testid="flow-setup-dialog" wide>
    {guide}
    {spec.fields.map((field) => <Label key={field.name} text={field.label}>
      <Input value={values[field.name] ?? ""} placeholder={field.hint} disabled={busy} className="[@media(pointer:coarse)]:text-[16px]"
        type={field.secret ? "password" : "text"} inputMode={field.number ? "numeric" : undefined} autoComplete="off" spellCheck={false}
        onChange={(event) => setValues((old) => ({ ...old, [field.name]: event.target.value }))} />
    </Label>)}
    <div className="flex justify-end gap-2">
      <Button type="button" variant="outline" disabled={busy} onClick={onClose}>{GUIDES.has(step) ? "Close" : "Cancel"}</Button>
      {step === "agent_user" && <Button type="button" disabled={busy} onClick={onCheck}>Check again</Button>}
      {!GUIDES.has(step) && <Button type="button" disabled={busy} onClick={() => void save()}>
        {busy ? "Working…" : spec.submit ?? (spec.fields.length ? "Save" : label)}
      </Button>}
    </div>
    <ErrorLine text={failure} />
  </Frame>;
}
