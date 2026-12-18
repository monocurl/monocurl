import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { createServer, Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";

// point discovery at a private directory before the tools read it
const liveDir = mkdtempSync(join(tmpdir(), "monocurl-live-test-"));
process.env.MONOCURL_LIVE_DIR = liveDir;
const { callTool } = await import("./tools.js");

const SCENE = "/tmp/monocurl-mcp-test/scene.mcs";

type Request = { id: number; method: string; params: Record<string, unknown> };

/** a stand-in for the desktop app that answers like the live bridge */
async function fakeApp(token = "secret") {
  const requests: Request[] = [];
  let open = false;
  let slide = 0;
  const server = createServer((socket: Socket) => {
    let buffer = "";
    socket.setEncoding("utf8");
    socket.on("data", (chunk: string) => {
      buffer += chunk;
      let newline: number;
      while ((newline = buffer.indexOf("\n")) !== -1) {
        const request = JSON.parse(buffer.slice(0, newline)) as Request;
        buffer = buffer.slice(newline + 1);
        requests.push(request);
        const reply = (result: unknown) =>
          socket.write(`${JSON.stringify({ jsonrpc: "2.0", id: request.id, result })}\n`);
        const fail = (code: number, message: string) =>
          socket.write(`${JSON.stringify({ jsonrpc: "2.0", id: request.id, error: { code, message } })}\n`);
        switch (request.method) {
          case "initialize":
            if (request.params.token !== token) {
              fail(-32001, "wrong token");
            } else {
              reply({ protocolVersion: 1, appVersion: "9.9.9", pid: process.pid });
            }
            break;
          case "documents/list":
            reply({
              documents: open ? [{ path: SCENE, kind: "scene", active: false, dirty: false }] : [],
            });
            break;
          case "document/open":
            open = true;
            reply({ path: SCENE, kind: "scene", active: false, dirty: false });
            break;
          case "playback/seek":
            slide = request.params.slide as number;
            reply({});
            break;
          case "document/get":
            if (!open) {
              fail(-32002, "not open");
              break;
            }
            reply({
              document: { path: SCENE, kind: "scene", active: false, dirty: false },
              sync: { textVersion: 1, contentHash: "x", settled: true },
              diagnostics:
                slide === 2
                  ? [
                      {
                        severity: "error",
                        source: "runtime",
                        range: {
                          start: { line: 4, character: 2, offset: 40 },
                          end: { line: 4, character: 6, offset: 44 },
                        },
                        title: "Runtime Error",
                        message: "index 5 is out of bounds",
                        hint: "lists are indexed from 0",
                      },
                    ]
                  : [],
              transcript: [{ text: "\"hello\"", range: { start: { line: 1, character: 0, offset: 5 }, end: { line: 1, character: 5, offset: 10 } }, slide: 0 }],
              playback: {
                status: slide === 2 ? "runtimeError" : "paused",
                slide,
                time: null,
                slideCount: 2,
                slides: [
                  { index: 1, name: "intro", duration: 1 },
                  { index: 2, name: "proof" },
                ],
                loading: false,
              },
            });
            break;
          default:
            fail(-32601, "unknown");
        }
      }
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as { port: number }).port;
  writeFileSync(
    join(liveDir, `${process.pid}.json`),
    JSON.stringify({ protocolVersion: 1, pid: process.pid, port, token: "secret", appVersion: "9.9.9", startedAt: 1 }),
  );
  return { requests, close: () => server.close() };
}

test("check_scene opens the file, runs the whole scene and reports runtime errors", async () => {
  const app = await fakeApp();
  try {
    const result = await callTool("check_scene", { path: SCENE });
    const body = result.content.map((c) => (c.type === "text" ? c.text : "")).join("\n");
    assert.equal(result.isError, true);
    assert.match(body, /5:3 error \(runtime\): index 5 is out of bounds/);
    assert.match(body, /hint: lists are indexed from 0/);
    assert.match(body, /\[line 2\] "hello"/);
    assert.match(body, /1\. intro \(1s\), 2\. proof/);

    const methods = app.requests.map((r) => r.method);
    assert.deepEqual(methods, [
      "initialize",
      "documents/list",
      "document/open",
      "document/get",
      "playback/seek",
      "document/get",
    ]);
    assert.equal(app.requests[2].params.focus, false, "opens in the background");
    assert.equal(app.requests[3].params.wait, true);
    assert.equal(app.requests[3].params.matchDisk, true);
    assert.equal(app.requests[4].params.slide, 2, "seeks to the last slide");
  } finally {
    app.close();
  }
});

test("app_status lists the running app", async () => {
  const app = await fakeApp();
  try {
    const result = await callTool("app_status", {});
    const body = result.content.map((c) => (c.type === "text" ? c.text : "")).join("\n");
    assert.match(body, /Monocurl 9\.9\.9 is running/);
  } finally {
    app.close();
  }
});

test("the package, MCPB manifest and registry entry agree on the version", () => {
  const read = (file: string) => JSON.parse(readFileSync(file, "utf8"));
  const version = read("package.json").version;
  assert.equal(read("manifest.json").version, version);
  assert.equal(read("server.json").version, version);
  assert.equal(read("server.json").packages[0].version, version);
});
