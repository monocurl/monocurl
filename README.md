# Monocurl

![Monocurl Editor](.github/assets/monocurl-editor.webp)

Monocurl is a programming language and desktop application for creating mathematical animations interactively. It is capable of generating slideshows, videos, and images.

[Website and Download](https://monocurl.com) [Discord](https://discord.gg/7g94JR3SAD)

## What It Does

- Write scenes in the Monocurl language, a small language designed around meshes, animation state, and mathematical construction.
- Preview animations live in the desktop editor while editing source code.
- Export scenes as still images or videos from the same executable.
- Present scenes as slideshows with interactive parameters.
- Use built-in geometry, graphing, text, LaTeX, animation, and camera utilities.
- Work from any editor or AI agent: the running app shares its errors, `print` output and preview with other programs (see below).

## Gallery

Every scene below runs live in the editor while you type. Sources are in the [gallery](https://monocurl.com/gallery/) and ship as example scenes in the app.

| | | |
|:-:|:-:|:-:|
| [![Pythagorean theorem](.github/assets/gallery/pythagorean-theorem.gif)](https://monocurl.com/gallery/#04-pythagorean-theorem) | [![Riemann rectangles](.github/assets/gallery/riemann-rectangles.gif)](https://monocurl.com/gallery/#01-riemann-rectangles-full) | [![Breather surface](.github/assets/gallery/breather-surface.png)](https://monocurl.com/gallery/#08-breather-surface) |
| the Pythagorean theorem, cut and rearranged | Riemann sums building up an integral | a breather surface in 3D |
| [![Tree fractal](.github/assets/gallery/tree-fractal.png)](https://monocurl.com/gallery/#09-tree-fractal) | [![Shader](.github/assets/gallery/shader.png)](https://monocurl.com/gallery/#13-shader) | [![Lorenz attractor](.github/assets/gallery/lorenz-attractor.gif)](https://monocurl.com/gallery/#16-lorenz-attractor) |
| a tree built from one recursive rule | a deep zoom into the Mandelbrot set | the Lorenz attractor traced in 3D |

## Minimal Example

```monocurl
import std.scene
import std.mesh
import std.color
import std.anim

slide "hello"
    mesh title = center{0u} Text("Monocurl", 2.4)
    play Write(1.2)
    play Wait(0.4)
    title = []
    play Fade(0.8)
```

## Editors, Agents and Scripts

The desktop app does not have to be where you type. While it runs it listens on a local socket
(the *live bridge*), so other programs can show its compile and runtime errors and `print`
output, push unsaved text to the live preview, seek, and capture frames.

- **AI agents**: the MCP server gives Claude Code, Codex, Cursor and others the docs plus tools
  to check and render scenes: `claude mcp add monocurl -- npx -y @enigmurl/monocurl-mcp`.
  See [packages/monocurl-mcp](packages/monocurl-mcp/README.md).
- **Editors and language servers**: subscribe to diagnostics over the
  [live bridge protocol](docs/live-protocol.md) (newline-delimited JSON-RPC, LSP-style ranges).
- **Shell**: `monocurl live diagnostics scene.mcs --end` prints `file:line:col: message`
  errors; `monocurl live watch` streams every change as JSON; `monocurl help live` for more.

## Building

Monocurl is a Rust workspace. The GUI currently targets macOS, Windows, and Linux.
See [BUILDING.md](BUILDING.md) for macOS, Linux, and Windows dependencies,
`pkg-config` setup, and the recommended `.cargo/config.toml` environment.

```sh
cargo run --package monocurl
```

The same binary also exposes CLI commands for exporting and for talking to a running app.

```sh
monocurl image scene.mcs
monocurl video scene.mcs
monocurl transcript scene.mcs
monocurl live status
```

## Discord
Talk with us on the [Monocurl Discord](https://discord.gg/7g94JR3SAD) for showcasing your work, help, and discussion.
