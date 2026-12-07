export function createStore<S>(state: S) {
  const listeners = new Set<() => void>();
  const set = (next: S) => {
    state = next;
    for (const fn of listeners) fn();
  };
  return {
    get state() { return state; },
    set,
    patch: (change: Partial<S>) => set({ ...state, ...change }),
    subscribe: (fn: () => void) => {
      listeners.add(fn);
      return () => { listeners.delete(fn); };
    },
  };
}
