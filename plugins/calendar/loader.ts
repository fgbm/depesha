// The backend serves one request per mailbox at a time, so fast paging must not queue a FindItem
// per week: a range is asked once it has stayed for `wait` ms. An answer counts only for the range
// asked last; one for an older range is dropped, even when it comes later.
export function latest<T>(ask: (from: number, to: number) => Promise<T>, show: (answer: T) => void, fail: (e: unknown) => void, wait = 200) {
  let asked = 0;
  let stopped = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let current: [number, number] | null = null;

  async function send(n: number, from: number, to: number) {
    try {
      const answer = await ask(from, to);
      if (n === asked && !stopped) show(answer);
    } catch (e) {
      if (n === asked && !stopped) fail(e);
    }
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
