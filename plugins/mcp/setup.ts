import type { Text } from "@depesha/plugin-api";
import { S } from "./strings";

export interface Setup {
  id: string;
  title: string;
  note?: string;
  text: string;
}

type Translate = (text: Text, params?: Record<string, string | number>) => string;

const json = (value: unknown) => JSON.stringify(value, null, 2);

/** The tab an agent named like a known program opens on; `claude` when the name says nothing. */
export function tabFor(name: string): string {
  const key = name.trim().toLowerCase();
  return ["codex", "opencode", "claude desktop"].includes(key) ? key.replace(" ", "-") : "claude";
}

/** What each program needs to reach the server: the token is part of the text, so it never leaves this call. */
export function setups(url: string, token: string, t: Translate): Setup[] {
  const bearer = `Bearer ${token}`;
  return [
    { id: "claude", title: "Claude Code", text: `claude mcp add --transport http --scope user depesha ${url} --header "Authorization: ${bearer}"` },
    {
      id: "codex",
      title: "Codex",
      note: t(S.noteCodex),
      text: `[mcp_servers.depesha]\nurl = "${url}"\nhttp_headers = { Authorization = "${bearer}" }`,
    },
    {
      id: "opencode",
      title: "OpenCode",
      note: t(S.noteOpenCode),
      text: json({ mcp: { depesha: { type: "remote", url, headers: { Authorization: bearer } } } }),
    },
    {
      id: "claude-desktop",
      title: "Claude Desktop",
      note: t(S.noteDesktop),
      text: json({
        mcpServers: {
          depesha: { command: "npx", args: ["-y", "mcp-remote", url, "--header", "Authorization:${DEPESHA_AUTH}"], env: { DEPESHA_AUTH: bearer } },
        },
      }),
    },
    { id: "other", title: t(S.tabOther), text: `${t(S.address, { url })}\n${t(S.header, { token })}` },
  ];
}
