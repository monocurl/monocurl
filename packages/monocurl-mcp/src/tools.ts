// tools that check, preview and drive scenes, through the running desktop app when there is
// one (live bridge) and the headless `monocurl` binary otherwise

import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join, resolve } from "node:path";

import { findMonocurlBinary, runCli } from "./cli.js";
import {
  Diagnostic,
  DocumentSnapshot,
  DocumentSummary,
  ERROR_TIMEOUT,
  LiveClient,
  LiveError,
  runningInstances,
  TranscriptEntry,
  withLive,
} from "./live.js";

type Content =
  | { type: "text"; text: string }
  | { type: "image"; data: string; mimeType: string };

export type ToolResult = { content: Content[]; isError?: boolean };

type Args = Record<string, unknown>;

type ToolDefinition = {
  name: string;
  title: string;
  description: string;
  inputSchema: Record<string, unknown>;
  annotations?: Record<string, boolean>;
  run: (args: Args) => Promise<ToolResult>;
};

const pathProperty = {
  type: "string",
  description: "Absolute path to a .mcs scene (or .mcl library) file.",
};

const slideProperty = {
  type: "integer",
  minimum: 0,
  description:
    "Slide number: 0 is the code before the first `slide`, 1 is the first slide, up to the slide count.",
};

const timeProperty = {
  type: "number",
  minimum: 0,
  description: "Seconds into the slide. Omit for the end of the slide.",
};

function text(value: string, isError = false): ToolResult {
  return { content: [{ type: "text", text: value }], ...(isError ? { isError } : {}) };
}

function argPath(args: Args): string {
  const raw = args.path;
  if (typeof raw !== "string" || raw.length === 0) {
    throw new Error("`path` is required");
  }
  return isAbsolute(raw) ? raw : resolve(raw);
}

function optionalNumber(args: Args, key: string): number | undefined {
  const value = args[key];
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function formatDiagnostic(diagnostic: Diagnostic): string {
  const where = `${diagnostic.range.start.line + 1}:${diagnostic.range.start.character + 1}`;
  const lines = [`${where} ${diagnostic.severity} (${diagnostic.source}): ${diagnostic.message}`];
  if (diagnostic.hint) {
    lines.push(`hint: ${diagnostic.hint}`);
  }
  return lines.join("\n");
}

function formatTranscript(entries: TranscriptEntry[]): string {
  return entries
    .map((entry) => {
      const where = entry.range ? `line ${entry.range.start.line + 1}` : "library";
      return `[${where}] ${entry.text}`;
    })
    .join("\n");
}

function formatSnapshot(snapshot: DocumentSnapshot): string {
  const { playback, diagnostics, transcript } = snapshot;
  const errors = diagnostics.filter((d) => d.severity === "error").length;
  const warnings = diagnostics.length - errors;
  const position =
    playback.status === "runtimeError"
      ? "stopped at the first runtime error"
      : playback.time === null
        ? `playhead at the end of slide ${playback.slide}`
        : `playhead at slide ${playback.slide}, ${playback.time.toFixed(2)}s`;
  const slides = playback.slides
    .map((slide) => {
      const duration =
        slide.duration === undefined ? "" : ` (${Math.round(slide.duration * 100) / 100}s)`;
      return `${slide.index}. ${slide.name ?? "untitled"}${duration}`;
    })
    .join(", ");

  const parts = [
    `${snapshot.document.path}: ${errors} error(s), ${warnings} warning(s); ${position}.`,
    `Slides (${playback.slideCount}): ${slides || "none"}`,
  ];
  if (!snapshot.sync.settled) {
    parts.push("Note: the app had not finished running this version yet; results may be partial.");
  }
  if (diagnostics.length > 0) {
    parts.push(`Diagnostics:\n${diagnostics.map(formatDiagnostic).join("\n\n")}`);
  }
  if (transcript.length > 0) {
    parts.push(`print output:\n${formatTranscript(transcript)}`);
  }
  return parts.join("\n\n");
}

async function ensureOpen(client: LiveClient, path: string, focus = false): Promise<void> {
  const { documents } = await client.call<{ documents: DocumentSummary[] }>("documents/list");
  const wanted = resolve(path);
  if (!documents.some((doc) => resolve(doc.path) === wanted)) {
    await client.call("document/open", { path, focus });
  }
}

async function settledSnapshot(
  client: LiveClient,
  path: string,
  matchDisk: boolean,
): Promise<DocumentSnapshot> {
  try {
    return await client.call<DocumentSnapshot>(
      "document/get",
      { path, wait: true, matchDisk, timeoutMs: 60_000 },
      65_000,
    );
  } catch (error) {
    if (error instanceof LiveError && error.code === ERROR_TIMEOUT) {
      return client.call<DocumentSnapshot>("document/get", { path });
    }
    throw error;
  }
}

function appRunning(): boolean {
  return runningInstances().length > 0;
}

async function headlessCheck(path: string): Promise<ToolResult> {
  const result = await runCli(["transcript", path]);
  const body = [
    "The Monocurl desktop app is not running, so this ran the scene headless with `monocurl transcript` (whole scene).",
    result.code === 0 ? "No errors." : "The scene failed:",
    result.stderr,
    result.stdout ? `print output:\n${result.stdout}` : "",
  ]
    .filter(Boolean)
    .join("\n\n");
  return text(body, result.code !== 0);
}

const TOOLS: ToolDefinition[] = [
  {
    name: "app_status",
    title: "Monocurl app status",
    description:
      "Whether the Monocurl desktop app is running, which files it has open, and whether the headless monocurl binary is installed. Call this first to know which tools will use the live app.",
    inputSchema: { type: "object", properties: {} },
    annotations: { readOnlyHint: true },
    run: async () => {
      const binary = findMonocurlBinary();
      const lines: string[] = [];
      const instances = runningInstances();
      if (instances.length === 0) {
        lines.push(
          "The desktop app is not running. check_scene and render_frame fall back to the headless binary; open_scene, preview_text and control_playback need the app.",
        );
      }
      for (const instance of instances) {
        lines.push(`Monocurl ${instance.appVersion} is running (pid ${instance.pid}).`);
        try {
          const client = await LiveClient.connect(instance.pid);
          try {
            const { documents } = await client.call<{ documents: DocumentSummary[] }>(
              "documents/list",
            );
            lines.push(
              documents.length === 0
                ? "No open files."
                : `Open files:\n${documents
                    .map(
                      (doc) =>
                        `- ${doc.path}${doc.active ? " (shown)" : ""}${doc.dirty ? " (unsaved changes)" : ""}`,
                    )
                    .join("\n")}`,
            );
          } finally {
            client.close();
          }
        } catch (error) {
          lines.push(`Could not connect: ${(error as Error).message}`);
        }
      }
      lines.push(binary ? `Headless binary: ${binary}` : "Headless binary: not found.");
      return text(lines.join("\n"));
    },
  },
  {
    name: "check_scene",
    title: "Check a scene",
    description:
      "Compile and run a scene file and report its errors, warnings and `print` output. Call after every edit to a scene. With the desktop app running it opens the file there (in a background tab), waits until the app has picked up the file on disk and finished running it, and by default runs the whole scene so runtime errors in every slide show up. Without the app it runs the binary headless.",
    inputSchema: {
      type: "object",
      properties: {
        path: pathProperty,
        at: {
          type: "string",
          enum: ["end", "playhead"],
          description:
            "`end` (default) runs the whole scene; `playhead` keeps the app's current position, which only reports runtime errors up to there.",
        },
      },
      required: ["path"],
    },
    annotations: { readOnlyHint: false, idempotentHint: true },
    run: async (args) => {
      const path = argPath(args);
      if (!appRunning()) {
        return headlessCheck(path);
      }
      return withLive(async (client) => {
        await ensureOpen(client, path);
        let snapshot = await settledSnapshot(client, path, true);
        if (args.at !== "playhead") {
          await client.call("playback/seek", { path, slide: snapshot.playback.slideCount });
          snapshot = await settledSnapshot(client, path, true);
        }
        const hasErrors = snapshot.diagnostics.some((d) => d.severity === "error");
        return text(formatSnapshot(snapshot), hasErrors);
      });
    },
  },
  {
    name: "render_frame",
    title: "Render a frame",
    description:
      "Render one frame of a scene as a PNG image so you can see what it looks like. With the desktop app running it renders the app's buffer (after picking up the file on disk) at the given slide and time, defaulting to the app's playhead. Without the app it renders headless, defaulting to the final frame.",
    inputSchema: {
      type: "object",
      properties: {
        path: pathProperty,
        slide: slideProperty,
        time: timeProperty,
        width: { type: "integer", minimum: 16, maximum: 3840, description: "Default 1280." },
        height: { type: "integer", minimum: 16, maximum: 2160, description: "Default 720." },
      },
      required: ["path"],
    },
    annotations: { readOnlyHint: true },
    run: async (args) => {
      const path = argPath(args);
      const slide = optionalNumber(args, "slide");
      const time = optionalNumber(args, "time");
      const output = join(mkdtempSync(join(tmpdir(), "monocurl-mcp-")), "frame.png");

      let note: string;
      if (appRunning()) {
        await withLive(async (client) => {
          await ensureOpen(client, path);
          await settledSnapshot(client, path, true);
          await client.call(
            "viewport/capture",
            {
              path,
              slide,
              time,
              width: optionalNumber(args, "width"),
              height: optionalNumber(args, "height"),
              output,
            },
            300_000,
          );
        });
        note = "Rendered by the running Monocurl app.";
      } else {
        const cliArgs = ["image", path, "-o", output, "-r", "small"];
        // the image command counts slides from 0 for the first slide
        if (slide !== undefined || time !== undefined) {
          cliArgs.push("--slide", String(Math.max((slide ?? 1) - 1, 0)));
          cliArgs.push("--time", String(time ?? 1e9));
        }
        const result = await runCli(cliArgs);
        if (result.code !== 0) {
          return text(`Render failed:\n${result.stderr || result.stdout}`, true);
        }
        note = "Rendered headless by the monocurl binary (the desktop app is not running).";
      }
      return {
        content: [
          { type: "image", data: readFileSync(output).toString("base64"), mimeType: "image/png" },
          { type: "text", text: `${note} Saved at ${output}.` },
        ],
      };
    },
  },
  {
    name: "open_scene",
    title: "Open a scene in the app",
    description:
      "Open a file in the Monocurl desktop app so the user sees its live preview. Needs the app running.",
    inputSchema: {
      type: "object",
      properties: {
        path: pathProperty,
        focus: {
          type: "boolean",
          description: "Switch the window to this tab (default true).",
        },
      },
      required: ["path"],
    },
    run: async (args) => {
      const path = argPath(args);
      const focus = args.focus !== false;
      await withLive((client) => client.call("document/open", { path, focus }));
      return text(`Opened ${path}${focus ? "" : " in a background tab"}.`);
    },
  },
  {
    name: "preview_text",
    title: "Preview unsaved scene text",
    description:
      "Try scene source without writing it to disk: the app shows it in the file's tab, runs it, and this returns its errors and print output. The file on disk is not changed (the tab shows unsaved changes until the file is written or reloaded). Useful for quick experiments; to keep a change, edit the file and call check_scene. Needs the app running.",
    inputSchema: {
      type: "object",
      properties: {
        path: pathProperty,
        text: { type: "string", description: "The complete source to preview." },
      },
      required: ["path", "text"],
    },
    run: async (args) => {
      const path = argPath(args);
      if (typeof args.text !== "string") {
        throw new Error("`text` is required");
      }
      return withLive(async (client) => {
        await ensureOpen(client, path);
        await client.call("document/setText", { path, text: args.text });
        const snapshot = await settledSnapshot(client, path, false);
        const hasErrors = snapshot.diagnostics.some((d) => d.severity === "error");
        return text(formatSnapshot(snapshot), hasErrors);
      });
    },
  },
  {
    name: "control_playback",
    title: "Seek, play or pause",
    description:
      "Move the app's playhead or play/pause a scene, e.g. to show the user a particular slide. Needs the app running.",
    inputSchema: {
      type: "object",
      properties: {
        path: pathProperty,
        action: { type: "string", enum: ["seek", "play", "pause"] },
        slide: { ...slideProperty, description: `${slideProperty.description} Required for seek.` },
        time: timeProperty,
      },
      required: ["path", "action"],
    },
    run: async (args) => {
      const path = argPath(args);
      return withLive(async (client) => {
        await ensureOpen(client, path, true);
        switch (args.action) {
          case "seek": {
            const slide = optionalNumber(args, "slide");
            if (slide === undefined) {
              throw new Error("`slide` is required for seek");
            }
            await client.call("playback/seek", { path, slide, time: optionalNumber(args, "time") });
            break;
          }
          case "play":
            await client.call("playback/play", { path });
            break;
          case "pause":
            await client.call("playback/pause", { path });
            break;
          default:
            throw new Error("`action` must be seek, play or pause");
        }
        const { playback } =
          args.action === "seek"
            ? await settledSnapshot(client, path, false)
            : await client.call<DocumentSnapshot>("document/get", { path });
        return text(
          `Playback ${playback.status} at slide ${playback.slide}${playback.time === null ? " (end)" : ` ${playback.time.toFixed(2)}s`} of ${playback.slideCount}.`,
        );
      });
    },
  },
];

export function listTools() {
  return TOOLS.map(({ run: _run, ...definition }) => definition);
}

export async function callTool(name: string, args: Args = {}): Promise<ToolResult> {
  const tool = TOOLS.find((candidate) => candidate.name === name);
  if (!tool) {
    return text(`Unknown tool ${name}.`, true);
  }
  try {
    return await tool.run(args);
  } catch (error) {
    const message = (error as Error).message;
    const hint =
      error instanceof LiveError && !appRunning()
        ? " Start the Monocurl desktop app to use this tool."
        : "";
    return text(`${message}${hint}`, true);
  }
}
