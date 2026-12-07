import type { ComponentProps } from "react";
import type { App } from "../core/app";
import { imagePaths, type Draft } from "../core/images";
import { dragOverFiles, dropImage, pasteImage } from "./composer-image";
import { ImageThumbs } from "./images";
import type { useSlashMenu } from "./slash-menu-state";

type Slash = Pick<ReturnType<typeof useSlashMenu>, "open" | "listId" | "rows" | "current" | "setCaret" | "setFocused">;

export function PromptBox({ app, draft, slash, onKeyDown, ...props }: ComponentProps<"textarea"> & { app: App; draft: Draft; slash?: Slash }) {
  return <textarea {...props}
    aria-autocomplete={slash ? "list" : undefined}
    aria-controls={slash?.open ? slash.listId : undefined}
    aria-activedescendant={slash?.open && slash.rows.length ? `${slash.listId}-${slash.current}` : undefined}
    onSelect={slash && ((e) => slash.setCaret(e.currentTarget.selectionStart))}
    onFocus={slash && (() => slash.setFocused(true))}
    onBlur={slash && (() => slash.setFocused(false))}
    onKeyDown={(e) => { if (!slash || !e.nativeEvent.isComposing) onKeyDown?.(e); }}
    onPaste={(e) => pasteImage(e, app, draft)}
    onDragOver={dragOverFiles}
    onDrop={(e) => dropImage(e, app, draft)}
  />;
}

export function PromptImages({ app, text, change }: { app: App; text: string; change: Draft["change"] }) {
  return <ImageThumbs paths={imagePaths(text)} load={app.reading.imageUrl} remove={(path) => change(text.split(path).join("").replace(/  +/g, " "))} />;
}
