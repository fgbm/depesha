import { flushSync } from "svelte";
import { blankPerson, type Person } from "../../lib/people";
import { api } from "../../lib/testing";
import { peopleBook } from "../../lib/peopleBook.svelte";

export const irina: Person = {
  ...blankPerson("irina@example.com"),
  name: "Ирина Петрова",
  emails: [{ email: "irina@example.com", primary: true, uses: 20, name: "" }],
  uses: 20,
};
export const oleg: Person = { ...blankPerson("oleg@example.com"), name: "Олег", uses: 9 };

export function book() {
  api.people.mockResolvedValue([irina, oleg]);
  api.hints.mockResolvedValue([]);
  peopleBook.list = [irina, oleg];
  Element.prototype.scrollIntoView = () => {};
}

export const frame = async () => {
  await new Promise((r) => requestAnimationFrame(() => r(null)));
  flushSync();
};

/** A key as the focused control gets it. */
export function key(name: string, target: Element = document.activeElement!) {
  target.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }));
  flushSync();
}

export function type(input: HTMLInputElement, value: string) {
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
}

export function click(el: Element) {
  (el as HTMLElement).click();
  flushSync();
}
