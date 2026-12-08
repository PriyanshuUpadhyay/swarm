import { expect, it } from "vitest";
import { TabRead } from "./tab-read";

it("drops a reply that a newer read made old, and keeps the newer answer", async () => {
  const replies: ((value: string) => void)[] = [];
  const read = new TabRead<string>(() =>
    new Promise((resolve) => {
      replies.push(resolve);
    }), () => {});
  const first = read.load("w");
  const second = read.load("w");
  replies[1]("new");
  await second;
  replies[0]("old");
  await first;
  expect(read.state).toEqual({ state: "ready", data: "new" });
});

it("drops a reply after a reset, as when the workspace changes", async () => {
  let reply: (value: string) => void = () => {};
  const read = new TabRead<string>(() =>
    new Promise((resolve) => {
      reply = resolve;
    }), () => {});
  const pending = read.load("w");
  read.reset();
  reply("late");
  await pending;
  expect(read.state).toEqual({ state: "idle" });
});

it("keeps an error on screen while it reads again", async () => {
  let fail = true;
  const read = new TabRead<string>(
    () => (fail ? Promise.reject(new Error("tmp/todo.md line 3 is not an item line")) : Promise.resolve("ok")),
    () => {},
  );
  await read.load("w");
  const states: string[] = [];
  fail = false;
  const again = read.load("w");
  states.push(read.state.state);
  await again;
  expect(states).toEqual(["error"]);
  expect(read.state).toEqual({ state: "ready", data: "ok" });
});

it("stays busy while a read after an error runs, so a poll waits for it", async () => {
  const replies: ((value: string) => void)[] = [];
  let fail = true;
  const read = new TabRead<string>(
    () =>
      fail
        ? Promise.reject(new Error("gh failed"))
        : new Promise((resolve) => {
            replies.push(resolve);
          }),
    () => {},
  );
  await read.load("w");
  expect(read.busy).toBe(false);

  fail = false;
  const slow = read.load("w");
  expect(read.state.state).toBe("error");
  expect(read.busy).toBe(true);

  replies[0]("ok");
  await slow;
  expect(read.busy).toBe(false);
  expect(read.state).toEqual({ state: "ready", data: "ok" });
});
