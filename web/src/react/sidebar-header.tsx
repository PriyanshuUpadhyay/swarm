import { PlusIcon, SearchIcon, SettingsIcon, WorkflowIcon } from "lucide-react";
import { type MouseEvent, useSyncExternalStore } from "react";
import { type App } from "../core/app";
import { flowCount } from "../core/flow";
import { FLOW_PATH } from "../core/route";
import { Button } from "../components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "../components/ui/dropdown-menu";
import { Kbd } from "../components/ui/kbd";
import { Tooltip, TooltipContent, TooltipTrigger } from "../components/ui/tooltip";
import { Glyph } from "./glyph";

export function SidebarHeader({ app, needsCount }: { app: App; needsCount: number | null }) {
  return (
    <div className="flex shrink-0 flex-col gap-3 px-3 pt-[9px] pb-3" data-testid="sidebar-head">
      <div className="flex items-center gap-0.5">
        <Tooltip>
          <TooltipTrigger asChild>
            <Button variant="ghost" size="sm" className="text-md font-semibold" data-testid="home-button" onClick={() => app.navigation.showHome()}>
              <Glyph aria-hidden />
              Swarm
            </Button>
          </TooltipTrigger>
          <TooltipContent>Home</TooltipContent>
        </Tooltip>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button variant="ghost" size="icon-sm" className="ml-auto text-muted-foreground" aria-label="Add project">
              <PlusIcon />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start">
            <DropdownMenuItem onSelect={() => app.life.openProject("create")}>Create Project…</DropdownMenuItem>
            <DropdownMenuItem onSelect={() => app.life.openProject("import")}>Import Project…</DropdownMenuItem>
            <DropdownMenuItem onSelect={() => app.life.openImports()}>Import chats…</DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
        <Tooltip>
          <TooltipTrigger asChild>
            <Button variant="ghost" size="icon-sm" className="text-muted-foreground" aria-label="Settings" data-testid="settings-button" onClick={() => app.settings.show()}>
              <SettingsIcon />
            </Button>
          </TooltipTrigger>
          <TooltipContent>Settings (⌘,)</TooltipContent>
        </Tooltip>
      </div>
      <Button type="button" onClick={() => app.newChat.open()}>New chat</Button>
      <button type="button" className="search-box" aria-label="Search" onClick={() => app.actions.setPalette(true)}>
        <SearchIcon />
        <span className="flex-1 text-left">Search…</span>
        <Kbd>⌘K</Kbd>
      </button>
      <Button asChild variant="ghost" size="sm" className="justify-start aria-[current=page]:bg-selected">
        <FlowLink app={app} count={needsCount} />
      </Button>
    </div>
  );
}

export function FlowLink({ app, count, iconOnly = false, ...props }: React.ComponentProps<"a"> & { app: App; count: number | null; iconOnly?: boolean }) {
  const active = useSyncExternalStore(app.subscribe, () => app.state.surface === "flow");
  const open = (event: MouseEvent<HTMLAnchorElement>) => {
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    app.navigation.showFlow();
  };

  return (
    <a {...props} href={FLOW_PATH} aria-label="Flow" aria-current={active ? "page" : undefined}
      aria-description={count === null ? undefined : `${flowCount(count)} need you`} title={iconOnly ? "Flow" : undefined} onClick={open}>
      <WorkflowIcon aria-hidden />
      {!iconOnly && "Flow"}
      {count !== null && count > 0 && <span aria-hidden className={iconOnly
        ? "max-w-full [overflow-wrap:anywhere] text-xs leading-none tabular-nums text-waiting"
        : "sidebar-count ml-auto"}>{flowCount(count)}</span>}
    </a>
  );
}
