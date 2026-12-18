// the `monocurl` binary, used headless when the desktop app is not running

import { execFile } from "node:child_process";
import { accessSync, constants } from "node:fs";
import { homedir } from "node:os";
import { delimiter, join } from "node:path";

function candidates(): string[] {
  const fromEnv = process.env.MONOCURL_BIN ? [process.env.MONOCURL_BIN] : [];
  const exe = process.platform === "win32" ? ".exe" : "";
  const onPath = (process.env.PATH ?? "")
    .split(delimiter)
    .filter(Boolean)
    .map((dir) => join(dir, `monocurl${exe}`));

  const installed =
    process.platform === "darwin"
      ? [
          "/Applications/Monocurl.app/Contents/MacOS/monocurl",
          join(homedir(), "Applications", "Monocurl.app", "Contents", "MacOS", "monocurl"),
        ]
      : process.platform === "win32"
        ? [
            join(process.env.LOCALAPPDATA ?? "", "Programs", "Monocurl", "monocurl.exe"),
            join(process.env.ProgramFiles ?? "C:\\Program Files", "Monocurl", "monocurl.exe"),
          ]
        : [join(homedir(), ".local", "bin", "monocurl"), "/usr/local/bin/monocurl"];

  return [...fromEnv, ...onPath, ...installed];
}

export function findMonocurlBinary(): string | undefined {
  return candidates().find((path) => {
    try {
      accessSync(path, constants.X_OK);
      return true;
    } catch {
      return false;
    }
  });
}

export type CliResult = { code: number; stdout: string; stderr: string };

/** progress bars redraw with carriage returns; keep only the final text of each line */
function cleanProgress(text: string): string {
  return text
    .split("\n")
    .map((line) => line.split("\r").pop() ?? "")
    .filter((line) => !/^\s*\[[#-]+\]/.test(line))
    .join("\n")
    .trim();
}

export function runCli(args: string[], timeoutMs = 300_000): Promise<CliResult> {
  const binary = findMonocurlBinary();
  if (!binary) {
    return Promise.reject(
      new Error(
        "Could not find the monocurl binary. Install Monocurl from https://www.monocurl.com/download/ or set MONOCURL_BIN.",
      ),
    );
  }
  return new Promise((resolve) => {
    execFile(
      binary,
      args,
      { timeout: timeoutMs, maxBuffer: 32 * 1024 * 1024 },
      (error, stdout, stderr) => {
        const code =
          error && typeof (error as NodeJS.ErrnoException).code === "number"
            ? ((error as NodeJS.ErrnoException).code as unknown as number)
            : error
              ? 1
              : 0;
        resolve({ code, stdout: cleanProgress(stdout), stderr: cleanProgress(stderr) });
      },
    );
  });
}
