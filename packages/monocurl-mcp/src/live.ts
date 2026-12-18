// client for the desktop app's live bridge (docs/live-protocol.md in the monocurl repo):
// newline-delimited JSON-RPC over 127.0.0.1, authenticated with a token from a discovery file

import { readdirSync, readFileSync, unlinkSync } from "node:fs";
import { connect, Socket } from "node:net";
import { homedir } from "node:os";
import { join } from "node:path";

export type Instance = {
  protocolVersion: number;
  pid: number;
  port: number;
  token: string;
  appVersion: string;
  startedAt: number;
};

export type Position = { line: number; character: number; offset: number };
export type Range = { start: Position; end: Position };

export type Diagnostic = {
  severity: "error" | "warning";
  source: "compile" | "runtime";
  range: Range;
  title: string;
  message: string;
  hint?: string;
};

export type TranscriptEntry = { text: string; range?: Range; slide?: number };

export type Playback = {
  status: "playing" | "paused" | "runtimeError" | "compileError";
  slide: number;
  time: number | null;
  slideCount: number;
  slides: { index: number; name?: string; duration?: number }[];
  loading: boolean;
};

export type DocumentSummary = {
  path: string;
  kind: "scene" | "library";
  active: boolean;
  dirty: boolean;
};

export type DocumentSnapshot = {
  document: DocumentSummary;
  sync: { textVersion: number; contentHash: string; settled: boolean };
  diagnostics: Diagnostic[];
  transcript: TranscriptEntry[];
  playback: Playback;
  text?: string;
};

export class LiveError extends Error {
  constructor(
    message: string,
    readonly code?: number,
  ) {
    super(message);
  }
}

export const ERROR_NOT_OPEN = -32002;
export const ERROR_TIMEOUT = -32003;

export function liveDir(): string {
  const override = process.env.MONOCURL_LIVE_DIR;
  if (override) {
    return override;
  }
  switch (process.platform) {
    case "darwin":
      return join(homedir(), "Library", "Application Support", "Monocurl", "live");
    case "win32":
      return join(
        process.env.LOCALAPPDATA ?? join(homedir(), "AppData", "Local"),
        "Monocurl",
        "live",
      );
    default:
      return join(
        process.env.XDG_DATA_HOME ?? join(homedir(), ".local", "share"),
        "Monocurl",
        "live",
      );
  }
}

function readInstances(): Instance[] {
  let names: string[];
  try {
    names = readdirSync(liveDir());
  } catch {
    return [];
  }
  return names
    .filter((name) => name.endsWith(".json"))
    .flatMap((name) => {
      try {
        const instance = JSON.parse(readFileSync(join(liveDir(), name), "utf8")) as Instance;
        return typeof instance.port === "number" ? [instance] : [];
      } catch {
        return [];
      }
    })
    .sort((a, b) => b.startedAt - a.startedAt);
}

function isPidAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    // EPERM: alive but owned by someone else
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

/** running apps, newest first; files left by apps that are gone are removed */
export function runningInstances(): Instance[] {
  return readInstances().filter((instance) => {
    if (isPidAlive(instance.pid)) {
      return true;
    }
    try {
      unlinkSync(join(liveDir(), `${instance.pid}.json`));
    } catch {
      // someone else cleaned it up
    }
    return false;
  });
}

type Pending = {
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
  timer: NodeJS.Timeout;
};

export class LiveClient {
  private nextId = 1;
  private buffer = "";
  private pending = new Map<number, Pending>();
  private closed = false;

  private constructor(
    private readonly socket: Socket,
    readonly instance: Instance,
  ) {
    socket.setEncoding("utf8");
    socket.on("data", (chunk: string) => this.onData(chunk));
    const fail = (error: Error) => {
      this.closed = true;
      for (const pending of this.pending.values()) {
        clearTimeout(pending.timer);
        pending.reject(error);
      }
      this.pending.clear();
    };
    socket.on("error", fail);
    socket.on("close", () => fail(new LiveError("Monocurl closed the connection")));
  }

  /** connects to the newest running app (or the one with `pid`) and initializes */
  static async connect(pid?: number): Promise<LiveClient> {
    const instances = runningInstances();
    const instance = pid === undefined ? instances[0] : instances.find((i) => i.pid === pid);
    if (!instance) {
      throw new LiveError(
        pid === undefined
          ? "The Monocurl desktop app is not running."
          : `No running Monocurl app has pid ${pid}.`,
      );
    }
    const socket = await new Promise<Socket>((resolve, reject) => {
      const socket = connect({ host: "127.0.0.1", port: instance.port }, () => resolve(socket));
      socket.once("error", reject);
    });
    socket.setNoDelay(true);
    const client = new LiveClient(socket, instance);
    await client.call("initialize", {
      token: instance.token,
      client: { name: "monocurl-mcp" },
    });
    return client;
  }

  call<T = unknown>(method: string, params: unknown = {}, timeoutMs = 30_000): Promise<T> {
    if (this.closed) {
      return Promise.reject(new LiveError("connection closed"));
    }
    const id = this.nextId++;
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new LiveError(`${method} timed out`, ERROR_TIMEOUT));
      }, timeoutMs);
      this.pending.set(id, { resolve: resolve as (value: unknown) => void, reject, timer });
      this.socket.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    });
  }

  close(): void {
    this.closed = true;
    this.socket.destroy();
  }

  private onData(chunk: string): void {
    this.buffer += chunk;
    for (;;) {
      const newline = this.buffer.indexOf("\n");
      if (newline === -1) {
        return;
      }
      const line = this.buffer.slice(0, newline).trim();
      this.buffer = this.buffer.slice(newline + 1);
      if (!line) {
        continue;
      }
      let message: {
        id?: number;
        method?: string;
        result?: unknown;
        error?: { code: number; message: string };
      };
      try {
        message = JSON.parse(line);
      } catch {
        continue;
      }
      if (message.method !== undefined || typeof message.id !== "number") {
        continue; // notifications: this client never subscribes
      }
      const pending = this.pending.get(message.id);
      if (!pending) {
        continue;
      }
      this.pending.delete(message.id);
      clearTimeout(pending.timer);
      if (message.error) {
        pending.reject(new LiveError(message.error.message, message.error.code));
      } else {
        pending.resolve(message.result);
      }
    }
  }
}

/** runs `body` with a fresh connection, closing it afterwards */
export async function withLive<T>(body: (client: LiveClient) => Promise<T>): Promise<T> {
  const client = await LiveClient.connect();
  try {
    return await body(client);
  } finally {
    client.close();
  }
}
