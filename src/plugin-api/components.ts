// The core's components a plugin may draw, each with the props it is promised. The props are
// written out here and not taken from the component: the component may grow props for the core's
// own use, a plugin sees and relies on these only. Assigning the component to its contract type is
// what makes the compiler check that the promise holds.

import type { Component, ComponentProps, Snippet } from "svelte";
import PopoverImpl from "../components/Popover.svelte";
import SelectImpl from "../components/Select.svelte";
import KeysImpl from "../components/Keys.svelte";
import LaterMenuImpl from "../components/LaterMenu.svelte";
import MeetingCardImpl from "../components/reader/MeetingCard.svelte";
import type { Preset } from "../lib/later";
import type { Notice } from "../lib/types";

export interface PopoverProps {
  /** Bind it: the menu closes itself on Escape and on a click outside. */
  open: boolean;
  /** The edge of the parent the menu lines up with; the parent is the element the menu sits in. */
  align?: "left" | "right";
  /** The menu is at least as wide as its parent. */
  matchWidth?: boolean;
  role?: "menu" | "listbox";
  children: Snippet;
}

export interface SelectProps<T> {
  /** Bind it, or follow `onchange`. */
  value: T;
  options: { value: T; label: string }[];
  onchange?: (value: T) => void;
  title?: string;
  /** Accessible name when no <label> wraps the list. */
  label?: string;
  disabled?: boolean;
  class?: string;
}

export interface KeysProps {
  /** A key as menus and the palette show it, `e у`: `Mod+k`, `Shift+r`, `h`. */
  key?: string;
  /** Or the key a command has as the user set it; nothing for a command without a key. */
  of?: string;
}

export interface LaterMenuProps {
  /** The heading shown above the moments. */
  title: string;
  presets: Preset[];
  /** The label of the button that takes the moment typed by hand. */
  action: string;
  /** The moment chosen, in unix seconds. */
  onPick: (at: number) => void;
}

export interface MeetingCardProps {
  notice: Notice;
  /** The letter the invitation came in: the answer given is kept under its Message-ID. */
  row: { account_id: string; message_id: string };
}

/** A menu that hangs under its parent and takes the focus. */
export const Popover: Component<PopoverProps, object, "open"> = PopoverImpl;

/**
 * A drop-down list drawn like the app's menus, in place of the system <select>. It is not generic
 * for a plugin: `value` and the `options` are `any`, so the compiler does not tie them together.
 */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export const Select: Component<SelectProps<any>, object, "value"> = SelectImpl;

/** A key with the Russian letter of the same key beside it. */
export const Keys: Component<KeysProps> = KeysImpl;

/** The content of a «later» menu: the moments to pick and a field for one's own. Goes in a `Popover`. */
export const LaterMenu: Component<LaterMenuProps> = LaterMenuImpl;

/** A meeting invitation as the reader draws it, with the answers the mailbox can send and no actions on a file. */
export const MeetingCard: Component<MeetingCardProps> = MeetingCardImpl;

// The other direction of the promise. Assigning a component to its contract type checks that it
// takes the props of the contract with the right types, but not that it still has all of them: a
// prop dropped from the component would only turn up in a plugin. Each key of a contract must be
// a prop of the component, or `Assert` below does not compile.
type Assert<T extends true> = T;
// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Kept<Props, Impl extends Component<any>> = keyof Props extends keyof ComponentProps<Impl> ? true : false;
export type PromisedProps = [
  Assert<Kept<PopoverProps, typeof PopoverImpl>>,
  Assert<Kept<SelectProps<unknown>, typeof SelectImpl>>,
  Assert<Kept<KeysProps, typeof KeysImpl>>,
  Assert<Kept<LaterMenuProps, typeof LaterMenuImpl>>,
  Assert<Kept<MeetingCardProps, typeof MeetingCardImpl>>,
];
