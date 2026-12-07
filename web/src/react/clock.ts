// One shared 1 s clock: a single interval that runs only while a component listens.
import { useSyncExternalStore } from "react";

const listeners = new Set<() => void>();
let timer: ReturnType<typeof setInterval> | undefined;
/** The time in ms, rounded down to the second. */
const second = () => Math.floor(Date.now() / 1000) * 1000;
let now = second();

export const clock = {
  subscribe: (listener: () => void) => {
    listeners.add(listener);
    if (listeners.size === 1) {
      now = second();
      timer = setInterval(() => {
        now = second();
        for (const l of [...listeners]) l();
      }, 1000);
    }
    return () => {
      listeners.delete(listener);
      if (!listeners.size) clearInterval(timer);
    };
  },
  // With no listener the interval is off, so the first render reads the time itself.
  now: () => (listeners.size ? now : (now = second())),
};

/** The time in ms, rounded down to the second; it changes once a second. */
export const useSecond = () => useSyncExternalStore(clock.subscribe, clock.now);
