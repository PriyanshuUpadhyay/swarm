import { ComposioCliDialog, ComposioProjectDialog, LinearDialog, MonitorDialog, SlackDialog } from "./flow-setup-composio";
import { BridgeDialog, PromptsDialog } from "./flow-setup-dialogs-ops";
import { GithubDialog, WorkspaceDialog } from "./flow-setup-repository";
import type { StepProps } from "./flow-setup-shared";

export function SetupDialog(props: StepProps & { step: string }) {
  switch (props.step) {
    case "composio_cli": return <ComposioCliDialog {...props} />;
    case "composio_project": return <ComposioProjectDialog {...props} />;
    case "workspace": return <WorkspaceDialog {...props} />;
    case "slack": return <SlackDialog {...props} />;
    case "github": return <GithubDialog {...props} />;
    case "linear": return <LinearDialog {...props} />;
    case "monitor": return <MonitorDialog {...props} />;
    case "prompts": return <PromptsDialog {...props} />;
    case "bridge_install": return <BridgeDialog {...props} />;
    default: return null;
  }
}
