# The live bridge protocol

The Monocurl desktop app listens on a local socket while it runs. Other programs connect to it
to follow and drive the documents open in the app:

- **editors and language servers** show the app's compile and runtime errors and `print` output
  inline, and can push their unsaved buffer so the preview updates as you type;
- **agents** (through the MCP server or the CLI) edit a scene file, wait for the app to re-run
  it, read the errors, and look at a frame;
- **scripts** seek, play and capture frames.

The app does the parsing, compiling and running. A client never needs to understand the language
to get accurate errors; it only relays what the app already shows.

Version 1. Everything below is implemented in `crates/live_protocol` (types, discovery, a
blocking client) and `crates/monocurl/src/live` (the server). `monocurl live ...` is a
command-line client; `packages/monocurl-mcp` is a Node client.

## Finding a running app

At startup the app writes one discovery file per process:

| platform | directory |
| --- | --- |
| macOS | `~/Library/Application Support/Monocurl/live/` |
| Linux | `$XDG_DATA_HOME/Monocurl/live/` (usually `~/.local/share/Monocurl/live/`) |
| Windows | `%LOCALAPPDATA%\Monocurl\live\` |

The file is `<pid>.json`, readable only by the current user:

```json
{
  "protocolVersion": 1,
  "pid": 58208,
  "port": 64171,
  "token": "3f9c0a...",
  "appVersion": "0.5.0",
  "startedAt": 1766031508
}
```

The app removes its file when it quits. A crash can leave one behind, so a client should try to
connect and ignore (or delete) files whose port refuses. With several apps running, pick the
newest `startedAt`, or let the user choose by pid.

Environment variables (set before starting the app):

- `MONOCURL_LIVE=0` turns the bridge off.
- `MONOCURL_LIVE_PORT=<n>` listens on a fixed port instead of a random one.
- `MONOCURL_LIVE_DIR=<dir>` puts discovery files in `<dir>` (clients must use the same value).

## Transport

TCP on `127.0.0.1:<port>`. Each message is one JSON-RPC 2.0 object on one line, ending in `\n`
(no `Content-Length` headers). Responses and notifications share the connection and may
interleave; match responses to requests by `id`.

The first request must be `initialize` with the token from the discovery file. Any other request
first gets error `-32001`; a wrong token gets `-32001` and the connection closes. The token keeps
web pages and other users from driving the app (they can reach localhost but cannot read the
file).

```text
→ {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"token":"3f9c0a...","client":{"name":"my-lsp","version":"0.1"}}}
← {"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"appVersion":"0.5.0","pid":58208}}
→ {"jsonrpc":"2.0","id":2,"method":"subscribe","params":{"topics":["diagnostics","transcript"]}}
← {"jsonrpc":"2.0","id":2,"result":{}}
← {"jsonrpc":"2.0","method":"diagnostics/changed","params":{"path":"/home/me/scene.mcs","sync":{...},"diagnostics":[...]}}
```

## Shared types

**Position**: `{ "line", "character", "offset" }`. `line` is zero-based; `character` counts
UTF-16 code units from the start of the line (the LSP default, so it can be passed straight to an
editor); `offset` is the UTF-8 byte offset from the start of the document.

**Range**: `{ "start": Position, "end": Position }`.

**Paths** are absolute. The app matches request paths after resolving symlinks, so any spelling
of the same file works.

**DocumentSummary**: one open tab.

```json
{ "path": "/home/me/scene.mcs", "kind": "scene", "active": true, "dirty": false }
```

`kind` is `scene` (`.mcs`) or `library` (`.mcl`). `active` is the tab shown in the window.
`dirty` means the app's buffer differs from the file.

**Diagnostic**

```json
{
  "severity": "error",
  "source": "runtime",
  "range": { "start": {...}, "end": {...} },
  "title": "Runtime Error",
  "message": "index 5 is out of bounds for a list of length 2\n\nstack trace ...",
  "hint": "lists are indexed from 0, so valid indices are 0 to 1"
}
```

`severity` is `error` or `warning`. `source` is `compile` (parse and compile errors, produced on
every edit) or `runtime` (errors raised while running the scene). `hint` is optional.

Runtime errors exist only for code the app has run, which is the code up to its playhead. Seek
to the end of the scene (`playback/seek` with `slide` = `slideCount`) to run all of it.

**TranscriptEntry**: one line of `print` output.

```json
{ "text": "\"hello\"", "range": {...}, "slide": 1 }
```

`range` is the `print` call when it is in this document. `slide` is the slide it ran in. Both are
absent for prints inside imported libraries.

**Playback**

```json
{
  "status": "paused",
  "slide": 2,
  "time": 0.5,
  "slideCount": 4,
  "slides": [{ "index": 1, "name": "Area", "duration": 1.7 }, ...],
  "loading": false
}
```

Slide numbers: `0` is the code before the first `slide`; the user's slides are `1` to
`slideCount`. (The `monocurl image` / `transcript` commands count slides from 0 instead.) `time`
is seconds into `slide`; `null` means its end. `status` is `playing`, `paused`, `runtimeError` or
`compileError`. A slide's `duration` is absent until the app has run it to the end. `loading` is
true while the app catches up with a seek or an edit.

**SyncState**: how far the app has got with its current buffer.

```json
{ "textVersion": 7, "contentHash": "e27feb0e...", "settled": true }
```

- `textVersion` increments on every change to the app's buffer.
- `contentHash` is the SHA-256 (lowercase hex) of the buffer's UTF-8 bytes. Compare it with the
  hash of your file or editor buffer to know whether the app is looking at the same text.
- `settled` means the diagnostics and transcript belong to `textVersion` and the executor has
  finished (reached its target, or stopped at an error).

**DocumentSnapshot**: `{ document, sync, diagnostics, transcript, playback, text? }`.

## Requests

| method | params | result |
| --- | --- | --- |
| `initialize` | `{ token, client: { name, version? } }` | `{ protocolVersion, appVersion, pid }` |
| `subscribe` | `{ topics?, paths? }` | `{}` |
| `documents/list` | `{}` | `{ documents: DocumentSummary[] }` |
| `document/get` | `{ path, includeText?, wait?, matchDisk?, timeoutMs? }` | `DocumentSnapshot` |
| `document/open` | `{ path, focus? }` | `DocumentSummary` |
| `document/close` | `{ path }` | `{}` |
| `document/setText` | `{ path, text }` | `{}` |
| `playback/seek` | `{ path, slide, time? }` | `{}` |
| `playback/play` | `{ path }` | `{}` |
| `playback/pause` | `{ path }` | `{}` |
| `viewport/capture` | `{ path, slide?, time?, width?, height?, output? }` | `{ output, width, height, transcript }` |

**subscribe** sets which notifications the connection receives. `topics` is any of `documents`,
`diagnostics`, `transcript`, `playback` (default: all). `paths` limits document topics to those
files (default: every open document). Calling it again replaces the previous subscription.
Right after the response the app sends the current state of everything subscribed, so a client
never misses state that existed before it subscribed.

**document/get** returns one document's snapshot. With `wait: true` it first waits until
`sync.settled`, and (unless `matchDisk: false`) until the buffer's hash equals the file on disk,
so after writing a file you get the results for what you wrote. It times out after `timeoutMs`
(default 15000, at most 300000) with error `-32003`. `includeText` adds the buffer.

**document/open** opens a file in a tab and switches to it; `focus: false` opens it in the
background. Opening an open file just returns it. Only open documents are compiled and run, so
open a file before asking about it.

**document/setText** replaces the app's buffer, the way an editor's `didChange` would. The app
compiles and runs it immediately but does not save it: while the buffer equals the last pushed
text, the client's editor owns the file. Once the file on disk matches (the user saved), the
document is clean again. Edits made in the app after a push are saved as usual.

**playback/seek** moves the playhead. Omit `time` (or pass `null`) for the end of the slide.
`playback/play` and `playback/pause` are idempotent.

**viewport/capture** renders a PNG of the live buffer (including unsaved changes and other open
tabs it imports) at the given point, by default the app's playhead. If only `time` is given the
current slide is used. `width`×`height` defaults to 1280×720. `output` defaults to a file in the
system temp directory. The result's `transcript` is the `print` output up to that point.

Commands that change state (`setText`, `seek`, `play`, `pause`) publish the document's new state
before they reply, so a `document/get` with `wait` sent afterwards always sees the effect.

## Notifications (app → client)

| method | params |
| --- | --- |
| `documents/changed` | `{ documents: DocumentSummary[] }` |
| `diagnostics/changed` | `{ path, sync, diagnostics }` |
| `transcript/changed` | `{ path, sync, transcript }` |
| `playback/changed` | `{ path, playback }` |

Each carries the full current value, never a delta. `diagnostics/changed` and
`transcript/changed` also fire when only `sync` changed, so a client sees `settled` flip.
`playback/changed` fires on status, slide and loading changes immediately and on playhead time
at most five times a second while playing.

## Errors

| code | meaning |
| --- | --- |
| -32700 | the line was not JSON |
| -32601 | unknown method |
| -32602 | bad params |
| -32001 | not initialized, or wrong token |
| -32002 | the path is not open in the app (`document/open` it) |
| -32003 | a `wait` timed out |
| -32004 | the app could not do it (file missing, render failed, window closing) |

## Writing a client

A language server that wants the app's results:

1. Find the newest discovery file, connect, `initialize`.
2. `subscribe` to `diagnostics` (and `transcript` for inline prints).
3. On `diagnostics/changed`, publish them as LSP diagnostics for `path`. Ranges are already in
   LSP's UTF-16 positions. Drop them if `sync.contentHash` doesn't match the editor's buffer and
   you prefer not to show stale positions.
4. Optionally forward `didOpen` as `document/open` with `focus: false` and `didChange` as
   `document/setText` so the preview follows unsaved edits.
5. Reconnect when the socket closes (the app quit or restarted; read the discovery file again).

From a shell, `monocurl live watch` prints every notification as one JSON line, and
`monocurl live call <method> '<json>'` sends any request.

Compatibility: fields may be added within version 1, so ignore unknown fields. Breaking changes
bump `protocolVersion`.
