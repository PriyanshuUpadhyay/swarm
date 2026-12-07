import { message } from "../core/app-types";
import type { ClipboardEvent, DragEvent } from "react";
import type { App } from "../core/app";
import { insertPendingImage, finishPendingImage, type Draft } from "../core/images";

export type { Draft } from "../core/images";

/** The types the server stores (`IMAGE_TYPES` in src/serve/images.rs). */
const STORED = ["image/png", "image/jpeg", "image/gif", "image/webp"];

const REFUSAL = "Only PNG, JPEG, GIF and WebP images can be attached";

/** The storable images in a drop or paste, in order, or why it is refused. */
export function pickImage(files: ArrayLike<File>): { images: File[] } | { refusal: string } {
  const images = Array.from(files).filter((f) => STORED.includes(f.type));
  return images.length ? { images } : { refusal: REFUSAL };
}

/** Keep one pending marker per image in the live draft while the server stores them. All markers
 *  go in at the selection, in order, and each one finishes on its own. */
function attach(images: File[], el: HTMLTextAreaElement, app: App, { read, change }: Draft) {
  const markers = images.map(() => `[[Uploading image ${crypto.randomUUID()}]]`);
  change(insertPendingImage(read(), el.selectionStart, el.selectionEnd, markers.join(" ")));
  images.forEach((image, i) => {
    const marker = markers[i];
    app.api.image(image).then(
      (path) => change(finishPendingImage(read(), marker, path)),
      (err: unknown) => {
        change(finishPendingImage(read(), marker, ""));
        app.notice(`Could not attach the image: ${message(err)}`, true);
      },
    );
  });
}

/** A paste of files with no storable image is refused, but the event goes on, so text still pastes. */
export function pasteImage(e: ClipboardEvent<HTMLTextAreaElement>, app: App, draft: Draft) {
  if (e.clipboardData.files.length === 0) return;
  const picked = pickImage(e.clipboardData.files);
  if ("refusal" in picked) return app.notice(picked.refusal, true);
  e.preventDefault();
  attach(picked.images, e.currentTarget, app, draft);
}

const hasFiles = (e: DragEvent) => e.dataTransfer.types.includes("Files");

/** The box's textarea, or null while it is locked (`lockDraft`), so a drop cannot change a held draft. */
const openInput = (box: HTMLElement) => {
  const input = box.querySelector("textarea");
  return input && !input.disabled ? input : null;
};

/** How long the drop cue stays after the last dragover: longer than the 350 ms ± 200 ms between
 *  dragover events of a still pointer (HTML Standard, drag-and-drop processing model). */
const DROP_CUE_MS = 600;
const cueTimers = new WeakMap<HTMLElement, ReturnType<typeof setTimeout>>();

/** The classes that show the drop cue on a box that spreads `dropFiles`. */
export const DROP_RING = "data-[drop]:ring-2 data-[drop]:ring-ring";

/** The drop target is the whole composer box. A dropped file is always taken here, also on a locked
 *  box, because left alone the webview navigates to it. While files are over an open box it has
 *  `data-drop`, which shows the focus ring. */
export function dropFiles(app: App, draft: Draft) {
  // dragover repeats while files are over the box. A drag that Escape cancels may send no usable
  // dragleave, so the cue also goes when the repeats stop.
  const over = (e: DragEvent<HTMLElement>) => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    const box = e.currentTarget;
    if (!openInput(box)) return;
    box.setAttribute("data-drop", "");
    clearTimeout(cueTimers.get(box));
    cueTimers.set(box, setTimeout(() => box.removeAttribute("data-drop"), DROP_CUE_MS));
  };

  // WebKit sends dragleave with a null relatedTarget, also when the drag moves onto a child, so the
  // pointer position decides whether the drag left the box.
  const leave = (e: DragEvent<HTMLElement>) => {
    const box = e.currentTarget.getBoundingClientRect();
    const inside = e.clientX > box.left && e.clientX < box.right && e.clientY > box.top && e.clientY < box.bottom;
    if (!inside) e.currentTarget.removeAttribute("data-drop");
  };

  const drop = (e: DragEvent<HTMLElement>) => {
    e.currentTarget.removeAttribute("data-drop");
    if (!hasFiles(e)) return;
    e.preventDefault();
    const input = openInput(e.currentTarget);
    if (!input) return;
    const picked = pickImage(e.dataTransfer.files);
    if ("refusal" in picked) app.notice(picked.refusal, true);
    else attach(picked.images, input, app, draft);
  };

  return { onDragEnter: over, onDragOver: over, onDragLeave: leave, onDrop: drop };
}
