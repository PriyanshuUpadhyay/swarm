import { ExternalLinkIcon, HomeIcon, RotateCwIcon } from "lucide-react";
import { useState } from "react";
import { Button } from "../components/ui/button";
import { paperclipTargetUrl, type FlowPaperclip } from "../core/flow";
import { SectionNote, dataText, panel, sectionHead } from "./flow-rows";

export function FlowPaperclipFrame({ baseUrl, targetUrl, state, onResetTarget, onOpenSetup }: {
  baseUrl: string | null;
  targetUrl: string | null;
  state: FlowPaperclip["state"];
  onResetTarget: () => void;
  onOpenSetup: () => void;
}) {
  const [reloadKey, setReloadKey] = useState(0);
  const [loadAnyway, setLoadAnyway] = useState(false);
  const url = paperclipTargetUrl(baseUrl, targetUrl);

  if (!url) {
    return <div className="mx-auto w-full max-w-[1360px] px-4 py-4 sm:px-6">
      <section className={panel} aria-labelledby="flow-paperclip-empty">
        <div className={sectionHead}>
          <h2 id="flow-paperclip-empty" className="text-md font-semibold">Paperclip</h2>
        </div>
        <SectionNote>Paperclip address is not set up yet. Save the Paperclip address in Overview → Setup.</SectionNote>
        <div className="border-t border-border px-3 py-2.5">
          <Button type="button" size="sm" variant="outline" onClick={onOpenSetup}>Go to Overview</Button>
        </div>
      </section>
    </div>;
  }

  const unavailable = (state === "down" || state === "misconfigured" || state === "not_set_up") && !loadAnyway;
  if (unavailable) {
    const detail = state === "misconfigured"
      ? `Paperclip setup needs attention at ${url}.`
      : `Paperclip does not answer at ${url}. Start Paperclip, then try again.`;
    return <div className="mx-auto w-full max-w-[1360px] px-4 py-4 sm:px-6">
      <section className={panel} aria-labelledby="flow-paperclip-down">
        <div className={sectionHead}>
          <h2 id="flow-paperclip-down" className="text-md font-semibold">Paperclip</h2>
        </div>
        <SectionNote>{detail}</SectionNote>
        <div className="flex flex-wrap items-center gap-2 border-t border-border px-3 py-2.5">
          <Button type="button" size="sm" variant="outline" onClick={() => setLoadAnyway(true)}>Load anyway</Button>
          <Button type="button" size="sm" variant="ghost" onClick={onOpenSetup}>Go to Overview</Button>
          <Button asChild size="sm" variant="ghost"><a href={url} target="_blank" rel="noopener noreferrer">
            <ExternalLinkIcon aria-hidden />Open in new tab
          </a></Button>
        </div>
      </section>
    </div>;
  }

  return <section className="flex min-h-0 flex-1 flex-col" aria-label="Paperclip">
    <div className="flex flex-wrap items-center gap-2 border-b border-border bg-panel px-4 py-2 sm:px-6">
      <span className={`min-w-0 truncate text-muted-foreground ${dataText}`}>{url}</span>
      {state === "refused" && <span className="text-xs text-muted-foreground">Sign in below if Paperclip asks, or run Keys in Setup.</span>}
      <div className="ml-auto flex flex-wrap items-center gap-2">
        {targetUrl && <Button type="button" size="sm" variant="ghost" onClick={onResetTarget}>
          <HomeIcon aria-hidden />Home
        </Button>}
        <Button type="button" size="sm" variant="ghost" onClick={() => setReloadKey((count) => count + 1)}>
          <RotateCwIcon aria-hidden />Reload
        </Button>
        <Button asChild size="sm" variant="ghost"><a href={url} target="_blank" rel="noopener noreferrer">
          <ExternalLinkIcon aria-hidden />Open in new tab
        </a></Button>
      </div>
    </div>
    <iframe
      key={`${url}:${reloadKey}`}
      title="Paperclip"
      src={url}
      referrerPolicy="no-referrer"
      className="min-h-0 w-full flex-1 border-0 bg-surface"
    />
  </section>;
}
