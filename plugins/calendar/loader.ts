// The backend serves one request per mailbox at a time, so fast paging must not queue a FindItem
// per week: a range is asked once it has stayed for `wait` ms. An answer counts only for the range
// asked last; one for an older range is dropped, even when it comes later.
// `saved` reads the answer kept from an earlier ask, null when there is none: it is shown at once
// for a new range, until the range changes or the servers' answer is shown.
export function latest<T>(ask: (from: number, to: number) => Promise<T>, show: (answer: T, wasSaved: boolean) => void, fail: (e: unknown) => void, saved?: (from: number, to: number) => Promise<T | null>, wait = 200) {
  let asked = 0;
  // Grows with each range and each servers' answer shown: a saved answer read before either is stale.
  let moved = 0;
  let stopped = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let current: [number, number] | null = null;

  async function send(n: number, from: number, to: number) {
    try {
      const answer = await ask(from, to);
      if (n === asked && !stopped) {
        moved++;
        show(answer, false);
      }
    } catch (e) {
      if (n === asked && !stopped) fail(e);
    }
  }

  async function keep(read: NonNullable<typeof saved>, n: number, from: number, to: number) {
    // A failed read shows nothing and calls no `fail`: the servers' ask follows and reports its own failure.
    const answer = await read(from, to).catch(() => null);
    if (answer !== null && n === moved && !stopped) show(answer, true);
  }

  function schedule(delay: number) {
    clearTimeout(timer);
    const n = ++asked;
    const range = current;
    if (range && !stopped) timer = setTimeout(() => void send(n, ...range), delay);
  }

  return {
    // Unix seconds, `to` exclusive.
    range(from: number, to: number) {
      current = [from, to];
      schedule(wait);
      if (saved && !stopped) void keep(saved, ++moved, from, to);
    },
    again() {
      schedule(0);
    },
    // A burst of these asks once, `wait` ms after the last.
    soon() {
      schedule(wait);
    },
    stop() {
      stopped = true;
      clearTimeout(timer);
    },
  };
}
