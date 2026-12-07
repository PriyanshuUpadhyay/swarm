import { GitBranchIcon } from "lucide-react";
import { useSyncExternalStore } from "react";
import type { App } from "../core/app";
import { workspaceRow } from "../core/nav";
import { BranchDiff, PrChip } from "./pr-chip";

export function BranchBar({ app, workspace }: { app: App; workspace: string }) {
  const facts = useSyncExternalStore(app.subscribe, () => workspaceRow(app.state.tree, workspace));
  if (!facts?.branch) return <div className="branch-bar" data-testid="branch-bar" aria-hidden />;
  return (
    <div className="branch-bar" data-testid="branch-bar">
      <span className="branch-name" title={facts.branch}>
        <GitBranchIcon aria-hidden />
        <span>{facts.branch}</span>
      </span>
      <PrChip pr={facts.pr} choices={facts.prChoices} branch={facts.branch} />
      <BranchDiff diff={facts.diff} />
    </div>
  );
}
