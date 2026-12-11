import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { latest } from "./loader";

// An ask whose answers the test hands out by hand, in any order.
function asks<T = string>() {
  const pending: { from: number; to: number; answer: (v: T) => void; refuse: (e: Error) => void }[] = [];
  const ask = vi.fn(
    (from: number, to: number) =>
      new Promise<T>((answer, refuse) => {
        pending.push({ from, to, answer, refuse });
      }),
  );
  return { ask, pending };
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe("asking for the meetings of the range shown", () => {
  it("waits out fast paging and asks once, for the range shown last", async () => {
    const { ask } = asks();
    const loader = latest(ask, vi.fn(), vi.fn());
    loader.range(1, 2);
    await vi.advanceTimersByTimeAsync(150);
    loader.range(2, 3);
    await vi.advanceTimersByTimeAsync(150);
    loader.range(3, 4);
    expect(ask).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(200);
    expect(ask).toHaveBeenCalledTimes(1);
    expect(ask).toHaveBeenCalledWith(3, 4);
  });
});

describe("an answer to a range no longer shown", () => {
  it("is dropped when it comes after a newer range was asked", async () => {
    const { ask, pending } = asks();
    const show = vi.fn();
    const fail = vi.fn();
    const loader = latest(ask, show, fail);
    loader.range(1, 2);
    await vi.advanceTimersByTimeAsync(200);
    loader.range(2, 3);
    await vi.advanceTimersByTimeAsync(200);
    expect(pending.map((p) => p.from)).toEqual([1, 2]);
    pending[1].answer("newer");
    pending[0].answer("older");
    pending[0].refuse(new Error("late"));
    await vi.advanceTimersByTimeAsync(0);
    expect(show.mock.calls).toEqual([["newer", false]]);
    expect(fail).not.toHaveBeenCalled();
  });

  it("is dropped even while the newer range still waits to be asked", async () => {
    const { ask, pending } = asks();
    const show = vi.fn();
    const loader = latest(ask, show, vi.fn());
    loader.range(1, 2);
    await vi.advanceTimersByTimeAsync(200);
    loader.range(2, 3);
    pending[0].answer("older");
    await vi.advanceTimersByTimeAsync(0);
    expect(show).not.toHaveBeenCalled();
  });
});

describe("asking again and stopping", () => {
  it("asks the same range again at once, and stops for good", async () => {
    const { ask, pending } = asks();
    const show = vi.fn();
    const fail = vi.fn();
    const loader = latest(ask, show, fail);
    loader.range(5, 6);
    await vi.advanceTimersByTimeAsync(200);
    pending[0].refuse(new Error("нет связи"));
    await vi.advanceTimersByTimeAsync(0);
    expect(fail).toHaveBeenCalledTimes(1);
    loader.again();
    await vi.advanceTimersByTimeAsync(0);
    expect(ask).toHaveBeenLastCalledWith(5, 6);
    loader.stop();
    pending[1].answer("after the page closed");
    loader.range(7, 8);
    await vi.advanceTimersByTimeAsync(500);
    expect(show).not.toHaveBeenCalled();
    expect(ask).toHaveBeenCalledTimes(2);
  });
});

describe("asking again soon", () => {
  it("asks the same range once after a burst, the wait after the last", async () => {
    const { ask } = asks();
    const loader = latest(ask, vi.fn(), vi.fn());
    loader.range(5, 6);
    await vi.advanceTimersByTimeAsync(200);
    for (let i = 0; i < 3; i++) {
      loader.soon();
      await vi.advanceTimersByTimeAsync(150);
    }
    expect(ask).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(50);
    expect(ask).toHaveBeenCalledTimes(2);
    expect(ask).toHaveBeenLastCalledWith(5, 6);
  });
});

// The servers' asks and the reads of the meetings saved on disk, answered by hand.
function withSaved() {
  const servers = asks();
  const disk = asks<string | null>();
  const show = vi.fn();
  const fail = vi.fn();
  const loader = latest(servers.ask, show, fail, disk.ask);
  return { servers, disk, show, fail, loader };
}

describe("the meetings saved for the range shown", () => {
  it("are shown at once, before the servers are asked, and the servers' answer takes their place", async () => {
    const { servers, disk, show, loader } = withSaved();
    loader.range(1, 2);
    expect(disk.ask).toHaveBeenCalledWith(1, 2);
    disk.pending[0].answer("saved");
    await vi.advanceTimersByTimeAsync(0);
    expect([show.mock.calls, servers.ask.mock.calls]).toEqual([[["saved", true]], []]);
    await vi.advanceTimersByTimeAsync(200);
    servers.pending[0].answer("servers");
    await vi.advanceTimersByTimeAsync(0);
    expect(show.mock.calls).toEqual([["saved", true], ["servers", false]]);
  });

  it("are dropped when they come after the servers' answer", async () => {
    const { servers, disk, show, loader } = withSaved();
    loader.range(1, 2);
    await vi.advanceTimersByTimeAsync(200);
    servers.pending[0].answer("servers");
    await vi.advanceTimersByTimeAsync(0);
    disk.pending[0].answer("saved");
    await vi.advanceTimersByTimeAsync(0);
    expect(show.mock.calls).toEqual([["servers", false]]);
  });

  it("are dropped for a range no longer shown, even when they come last", async () => {
    const { disk, show, loader } = withSaved();
    loader.range(1, 2);
    loader.range(2, 3);
    disk.pending[1].answer("newer");
    disk.pending[0].answer("older");
    await vi.advanceTimersByTimeAsync(0);
    expect(show.mock.calls).toEqual([["newer", true]]);
  });

  it("are not made stale by a servers' answer to an older range, which is dropped", async () => {
    const { servers, disk, show, loader } = withSaved();
    loader.range(1, 2);
    await vi.advanceTimersByTimeAsync(200);
    loader.range(2, 3);
    servers.pending[0].answer("older");
    await vi.advanceTimersByTimeAsync(0);
    disk.pending[1].answer("saved");
    await vi.advanceTimersByTimeAsync(0);
    expect(show.mock.calls).toEqual([["saved", true]]);
  });

  it("show nothing when nothing is saved for the range, and the servers are asked as before", async () => {
    const { servers, disk, show, loader } = withSaved();
    loader.range(1, 2);
    disk.pending[0].answer(null);
    await vi.advanceTimersByTimeAsync(200);
    expect(show).not.toHaveBeenCalled();
    expect(servers.ask).toHaveBeenCalledWith(1, 2);
  });
});

describe("the meetings saved for the range: asking again, a failed read, stopping", () => {
  it("are not read again when the servers are asked again", async () => {
    const { servers, disk, loader } = withSaved();
    loader.range(1, 2);
    await vi.advanceTimersByTimeAsync(200);
    loader.again();
    await vi.advanceTimersByTimeAsync(0);
    loader.soon();
    await vi.advanceTimersByTimeAsync(200);
    expect([servers.ask.mock.calls.length, disk.ask.mock.calls.length]).toEqual([3, 1]);
  });

  it("show nothing and tell no failure when they cannot be read: the servers' answer still comes", async () => {
    const { servers, disk, show, fail, loader } = withSaved();
    loader.range(1, 2);
    disk.pending[0].refuse(new Error("диск"));
    await vi.advanceTimersByTimeAsync(200);
    expect([show.mock.calls, fail.mock.calls]).toEqual([[], []]);
    servers.pending[0].answer("servers");
    await vi.advanceTimersByTimeAsync(0);
    expect(show.mock.calls).toEqual([["servers", false]]);
  });

  it("are not shown once the loader stops", async () => {
    const { servers, disk, show, loader } = withSaved();
    loader.range(1, 2);
    loader.stop();
    disk.pending[0].answer("saved");
    await vi.advanceTimersByTimeAsync(500);
    expect([show.mock.calls, servers.ask.mock.calls]).toEqual([[], []]);
  });
});
