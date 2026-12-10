// The agent server (crates/depesha-mcp) reads the built-in plugins from builtin.json: it cannot import BUILTIN.
import { describe, expect, it } from "vitest";
import builtin from "./builtin.json";
import { BUILTIN } from "./index";

describe("builtin.json", () => {
  it("lists every built-in plugin in the order of BUILTIN, with defaultOff as the manifest has it", () => {
    const listed = builtin.map((p: { id: string; defaultOff?: boolean }) => ({ id: p.id, defaultOff: p.defaultOff === true }));
    expect(listed).toEqual(BUILTIN.map((p) => ({ id: p.manifest.id, defaultOff: p.manifest.defaultOff === true })));
  });
});
