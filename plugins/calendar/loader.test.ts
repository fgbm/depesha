import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { latest } from "./loader";

// An ask whose answers the test hands out by hand, in any order.
function asks() {
  const pending: { from: number; to: number; answer: (v: string) => void; refuse: (e: Error) => void }[] = [];
  const ask = vi.fn(
    (from: number, to: number) =>
      new Promise<string>((answer, refuse) => {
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
    expect(show.mock.calls).toEqual([["newer"]]);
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
