import { ChevronDownIcon, ChevronRightIcon } from "lucide-react";
import { useCallback, useState } from "react";
import { eventStatusMeta, sourceLabel, type FlowEvent } from "../core/flow";
import { cn } from "../lib/utils";
import { Count, focusRing, panel, rowList, sectionHead } from "./flow-rows";
import { StatusGlyph } from "./status";

const LEGACY_EVENTS_ID = "flow-legacy-events";
const LEGACY_OPEN_STORAGE_KEY = "swarm.flow.legacy-open.v1";

function readLegacyOpen(): boolean {
  try {
    return localStorage.getItem(LEGACY_OPEN_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

function writeLegacyOpen(open: boolean): void {
  try {
    localStorage.setItem(LEGACY_OPEN_STORAGE_KEY, open ? "1" : "0");
  } catch {
    // Ignore storage quota or private-mode failures.
  }
}

export function FlowLegacySection({ events }: { events: readonly FlowEvent[] }) {
  const [open, setOpen] = useState(readLegacyOpen);
  const toggle = useCallback(() => {
    setOpen((cur) => {
      const next = !cur;
      writeLegacyOpen(next);
      return next;
    });
  }, []);

  if (events.length === 0) return null;

  return (
    <section className={cn(panel, "@container")} aria-labelledby="flow-legacy-title" data-testid="flow-legacy-section">
      <h2 id="flow-legacy-title" className="text-md font-semibold">
        <button
          type="button"
          onClick={toggle}
          aria-expanded={open}
          aria-controls={open ? LEGACY_EVENTS_ID : undefined}
          className={cn(sectionHead, "w-full cursor-pointer text-left font-normal transition-colors hover:bg-hover", focusRing)}
        >
          {open
            ? <ChevronDownIcon aria-hidden className="size-3.5 text-muted-foreground" />
            : <ChevronRightIcon aria-hidden className="size-3.5 text-muted-foreground" />}
          <span className="font-semibold">Legacy requests</span>
          <Count value={events.length} />
          <span className="text-xs text-muted-foreground">Read-only</span>
          <span className="ml-auto text-xs text-muted-foreground">{open ? "Hide" : "Show"}</span>
        </button>
      </h2>

      {open && (
        <ul id={LEGACY_EVENTS_ID} className={rowList} aria-label="Legacy requests">
          {events.map((event) => {
            const meta = eventStatusMeta(event.disposition);

            return (
              <li key={event.event_key} className="flex flex-wrap items-center gap-2 px-3 py-2 text-xs">
                <StatusGlyph status={meta.status} label={meta.label} />
                <span>{sourceLabel(event.source)}</span>
                <span className="min-w-0 flex-1 truncate">{event.title || event.item_key || event.event_key}</span>
                <span className="text-muted-foreground">{meta.label}</span>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
