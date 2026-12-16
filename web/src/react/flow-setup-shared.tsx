import { useId, type ReactNode, type Ref } from "react";
import { Button } from "../components/ui/button";
import { Input } from "../components/ui/input";
import type { FlowStepResult, SetupPrefill, SetupStep } from "../core/flow";
import { copyText } from "./copy";
import { dataText } from "./flow-rows";
import { ErrorLine, Frame, Label } from "./lifecycle-shared";
import { Toggle } from "./settings-shared";

export function splitCsv(raw: string): string[] {
  return raw.split(",").map((s) => s.trim()).filter(Boolean);
}

export type SubmitFn = (body: SetupStep) => Promise<{ error: string | null; result?: FlowStepResult }>;
export type StepProps = {
  prefill: SetupPrefill;
  listenUrl: string;
  busy: boolean;
  submit: SubmitFn;
  onClose: () => void;
  onCheck: () => void;
};

export function CopyLine({ text, what }: { text: string; what: string }) {
  return <div className="flex min-w-0 items-start gap-2">
    <code className={`min-w-0 grow rounded-sm bg-selected px-2 py-1 ${dataText}`}>{text}</code>
    <Button type="button" size="sm" variant="outline" onClick={() => {
      // copyText catches clipboard failures and reports them via toast.
      void copyText(text, what);
    }}>Copy</Button>
  </div>;
}

export function StepBox({ n, title, children }: { n: number; title: string; children: ReactNode }) {
  return <div className="grid gap-1.5 rounded-md border border-border px-3 py-2">
    <p className="text-xs font-medium text-foreground">{n}. {title}</p>
    {children}
  </div>;
}

export function Field({ label, value, placeholder, disabled, type, name, ref, error, onChange }: {
  label: string; value: string; placeholder?: string; disabled: boolean; type?: string;
  name?: string; ref?: Ref<HTMLInputElement>; error?: string;
  onChange: (next: string) => void;
}) {
  const errorId = useId();

  return <div className="grid content-start gap-1">
    <Label text={label}>
      <Input ref={ref} name={name} type={type} value={value} placeholder={placeholder} disabled={disabled}
        aria-invalid={error ? true : undefined} aria-describedby={error ? errorId : undefined}
        autoFocus={!!error} className="[@media(pointer:coarse)]:text-[16px]"
        autoComplete="off" spellCheck={false} onChange={(e) => onChange(e.target.value)} />
    </Label>
    {error && <p id={errorId} role="alert" className="text-xs text-failed">{error}</p>}
  </div>;
}

export function SwitchRow({ label, checked, disabled, testid, onChange }: {
  label: string; checked: boolean; disabled: boolean; testid: string; onChange: (next: boolean) => void;
}) {
  return <label className="flex items-center justify-between gap-3 py-0.5 text-sm text-foreground">
    <span>{label}</span>
    <Toggle label={label} checked={checked} disabled={disabled} testid={testid} onChange={onChange} />
  </label>;
}

export function SaveFooter({ busy, onClose, onSave }: {
  busy: boolean; onClose: () => void; onSave: () => Promise<void>;
}) {
  return <>
    <Button type="button" variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
    <Button type="button" disabled={busy} onClick={() => {
      // onSave handles errors into local failure state.
      void onSave();
    }}>{busy ? "Saving…" : "Save"}</Button>
  </>;
}

export function DialogShell({ title, description, busy, onClose, failure, info, footer, children }: {
  title: string; description: string; busy: boolean; onClose: () => void;
  failure?: string | null; info?: string | null; footer: ReactNode; children: ReactNode;
}) {
  return <Frame open onClose={() => { if (!busy) onClose(); }} title={title} description={description}
    testid="flow-setup-dialog" wide>
    {children}
    {info && <p role="status" className="text-xs text-muted-foreground [overflow-wrap:anywhere]">{info}</p>}
    <div className="flex flex-wrap justify-end gap-2">{footer}</div>
    <ErrorLine text={failure ?? null} />
  </Frame>;
}
