# Monocurl MCP server

Lets AI agents (Claude Code, Claude Desktop, Codex, Cursor, VS Code and other MCP clients) write
[Monocurl](https://www.monocurl.com) animations properly: read the language and standard library
docs, check a scene for errors after each edit, look at rendered frames, and drive the live
preview in the desktop app.

## Install

It runs with Node 20 or newer through `npx`, so there is nothing to install by hand.

**Claude Code**

```sh
claude mcp add monocurl -- npx -y @enigmurl/monocurl-mcp
```

**Codex**

```sh
codex mcp add monocurl -- npx -y @enigmurl/monocurl-mcp
```

**Claude Desktop**: download `monocurl-mcp.mcpb` from the
[latest MCP release](https://github.com/monocurl/monocurl/releases?q=mcp-v) and open it, or add
this to `claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "monocurl": {
      "command": "npx",
      "args": ["-y", "@enigmurl/monocurl-mcp"]
    }
  }
}
```

**Cursor** (`~/.cursor/mcp.json`) and **Windsurf** use the same `mcpServers` block as Claude
Desktop.

**VS Code** (`.vscode/mcp.json`):

```json
{
  "servers": {
    "monocurl": {
      "command": "npx",
      "args": ["-y", "@enigmurl/monocurl-mcp"]
    }
  }
}
```

It is also listed in the [MCP Registry](https://registry.modelcontextprotocol.io) as
`io.github.monocurl/monocurl-mcp`.

## What it provides

**Tools**

| tool | what it does | needs the app |
| --- | --- | --- |
| `app_status` | is the desktop app running, which files are open | no |
| `check_scene` | compile and run a scene; errors, warnings and `print` output | no |
| `render_frame` | a PNG of any slide and time | no |
| `open_scene` | open a file in the app so the user sees it | yes |
| `preview_text` | run source without saving it; the app shows it live | yes |
| `control_playback` | seek, play, pause | yes |

With the [desktop app](https://www.monocurl.com/download/) open, the tools go through its live
bridge: the agent sees exactly what the app shows, edits appear in the preview as they are
saved, and checks take a fraction of a second because the app already has the scene loaded.
Without the app, `check_scene` and `render_frame` run the `monocurl` binary headless (found on
`PATH`, in the standard install location, or at `MONOCURL_BIN`).

**Resources**: the language guide split by topic, a cheat sheet, the standard library sources,
CLI notes, an example scene, and the live bridge protocol. Agents should read
`monocurl://docs/language-semantics` first.

## Development

```sh
npm install
npm test               # type-check, bundle, run the tests
npm run sync:docs      # recreate the symlinks to the stdlib sources, protocol doc and icon
```

`src/live.ts` is the live bridge client (protocol: `docs/live-protocol.md` at the repo root),
`src/cli.ts` finds and runs the binary, `src/tools.ts` defines the tools, `src/resources.ts` the
docs.

To try a local build in a client, point it at
`node /absolute/path/to/packages/monocurl-mcp/dist/index.js`.

## Releasing

Bump `version` in `package.json`, `manifest.json` and `server.json` (a test checks they agree),
merge, then push a tag `mcp-v<version>`. `.github/workflows/mcp-release.yml` publishes to npm with
provenance, attaches the `.mcpb` to a GitHub release, and updates the MCP Registry.
