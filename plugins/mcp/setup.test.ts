import { describe, expect, it } from "vitest";
import { setups, tabFor } from "./setup";
import { say } from "./fixtures";

const URL = "http://127.0.0.1:25143/mcp";
const list = setups(URL, "dpsh_x", say.t);
const by = (id: string) => list.find((s) => s.id === id)!;

describe("the ways to connect", () => {
  it("lists the five programs in order", () => {
    expect(list.map((s) => s.title)).toEqual(["Claude Code", "Codex", "OpenCode", "Claude Desktop", "Другой"]);
  });

  it("gives Claude Code one command", () => {
    expect(by("claude").text).toBe(
      'claude mcp add --transport http --scope user depesha http://127.0.0.1:25143/mcp --header "Authorization: Bearer dpsh_x"',
    );
    expect(by("claude").note).toBeUndefined();
  });

  it("gives Codex a TOML block", () => {
    expect(by("codex").note).toBe("Добавьте в ~/.codex/config.toml.");
    expect(by("codex").text).toBe(
      '[mcp_servers.depesha]\nurl = "http://127.0.0.1:25143/mcp"\nhttp_headers = { Authorization = "Bearer dpsh_x" }',
    );
  });

  it("gives OpenCode and Claude Desktop JSON with two-space indents", () => {
    expect(by("opencode").note).toBe("Добавьте в opencode.json.");
    expect(JSON.parse(by("opencode").text)).toEqual({
      mcp: { depesha: { type: "remote", url: URL, headers: { Authorization: "Bearer dpsh_x" } } },
    });
    expect(by("opencode").text).toContain('\n  "mcp": {\n    "depesha"');
    expect(by("claude-desktop").note).toBe("Добавьте в claude_desktop_config.json. Нужен Node.js.");
    const desktop = JSON.parse(by("claude-desktop").text).mcpServers.depesha;
    expect(desktop).toEqual({
      command: "npx",
      args: ["-y", "mcp-remote", URL, "--header", "Authorization:${DEPESHA_AUTH}"],
      env: { DEPESHA_AUTH: "Bearer dpsh_x" },
    });
  });

  it("gives the address and the header for any other program", () => {
    expect(by("other").text).toBe(`Адрес: ${URL}\nЗаголовок: Authorization: Bearer dpsh_x`);
  });
});

describe("the tab an agent's name opens", () => {
  it("knows three names, in any case", () => {
    expect(tabFor("codex")).toBe("codex");
    expect(tabFor(" OpenCode ")).toBe("opencode");
    expect(tabFor("Claude DESKTOP")).toBe("claude-desktop");
  });

  it("opens Claude Code for the rest", () => {
    expect(tabFor("Claude Code")).toBe("claude");
    expect(tabFor("Мой агент")).toBe("claude");
  });
});
