/** The app runs on macOS: its keys and its web view differ (Cmd for commands, no `window.print()` from a frame). */
export function isMac(): boolean {
  return typeof navigator !== "undefined" && /Mac/i.test(navigator.platform || navigator.userAgent);
}

/** The app runs on Linux: its web view is WebKitGTK, which binds no key to undo and redo (#207). */
export function isLinux(): boolean {
  return typeof navigator !== "undefined" && /Linux/i.test(navigator.platform || navigator.userAgent) && !/Android/i.test(navigator.userAgent);
}
