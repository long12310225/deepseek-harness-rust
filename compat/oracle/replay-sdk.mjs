#!/usr/bin/env node
// Replays the paced SDK transcript against a build and compares the
// response/notification contract with the recorded rc.2 fixture.
import { spawn } from "node:child_process";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(join(here, "..", ".."));
const fixtureDir = join(repo, "compat", "fixtures", "sdk");
const build = process.env.DSH_CLI_BIN ?? resolve(join(repo, "target", "debug", "dsh"));
const sessionId = "session-sdk-basic";
const cwd = "/tmp/dsh-sdk-cwd";
const home = await mkdtemp(join(tmpdir(), "dsh-replay-sdk-"));
const fixture = (await readFile(join(fixtureDir, "initialize-prompt-wait.jsonl"), "utf8"))
  .trim()
  .split("\n")
  .map((line) => JSON.parse(line));
const meta = JSON.parse(await readFile(join(fixtureDir, "initialize-prompt-wait.meta.json"), "utf8"));

const child = spawn(build, ["--profile", "sdk"], {
  cwd: repo,
  env: {
    ...process.env,
    DSH_HOME: home,
    DEEPSEEK_BASE_URL: "http://127.0.0.1:8000/v1",
    DEEPSEEK_API_KEY: "mock-key",
    http_proxy: "",
    https_proxy: "",
    all_proxy: "",
    HTTP_PROXY: "",
    HTTPS_PROXY: "",
    ALL_PROXY: "",
  },
  stdio: ["pipe", "pipe", "pipe"],
});

const frames = [];
const stderr = [];
let buffer = "";
let nextId = 0;
const pending = new Map();
let resolveExit;
const exited = new Promise((resolveExitPromise) => {
  resolveExit = resolveExitPromise;
});
child.once("exit", (code, signal) => resolveExit({ code, signal }));
child.stdout.setEncoding("utf8");
child.stdout.on("data", (chunk) => {
  buffer += chunk;
  let index = buffer.indexOf("\n");
  while (index >= 0) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    if (line !== "") {
      const frame = JSON.parse(line);
      frames.push(frame);
      if (frame.id !== undefined && pending.has(frame.id)) {
        pending.get(frame.id)(frame);
        pending.delete(frame.id);
      }
    }
    index = buffer.indexOf("\n");
  }
});
child.stderr.setEncoding("utf8");
child.stderr.on("data", (chunk) => stderr.push(chunk));

function request(method, params) {
  const id = ++nextId;
  const frame = { jsonrpc: "2.0", id, method };
  if (params !== undefined) frame.params = params;
  const response = new Promise((resolveResponse, reject) => {
    pending.set(id, resolveResponse);
    setTimeout(() => {
      if (pending.delete(id)) reject(new Error(`timeout waiting for ${method}`));
    }, 30_000).unref();
  });
  child.stdin.write(`${JSON.stringify(frame)}\n`);
  return response;
}

const sleep = (ms) => new Promise((resolveSleep) => setTimeout(resolveSleep, ms));

let responses;
let exit;
try {
  const init = await request("initialize", {
    cwd,
    provider: "deepseek-official",
    model: "deepseek-v4-flash",
  });
  const prompt = await request("session/prompt", {
    sessionId,
    contentBlocks: [{ type: "text", text: "say hi" }],
  });
  const wait = await request("session/wait", { sessionId });
  const shutdown = await request("shutdown");
  await sleep(250);
  child.stdin.end();
  exit = await Promise.race([
    exited,
    sleep(10_000).then(() => ({ code: null, signal: "timeout" })),
  ]);
  if (exit.code === null) child.kill("SIGKILL");
  responses = [init, prompt, wait, shutdown];
} finally {
  await rm(home, { recursive: true, force: true });
}

const normalize = (value) => {
  if (Array.isArray(value)) return value.map(normalize);
  if (value !== null && typeof value === "object") {
    return Object.fromEntries(
      Object.entries(value)
        .filter(([key]) => !["time", "time0", "id", "messageId"].includes(key))
        .map(([key, entry]) => [key, normalize(entry)]),
    );
  }
  if (typeof value === "string") {
    return value
      .replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi, "<uuid>")
      .replace(/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}[+-]\d{2}:\d{2}\[[^\]]+\]/g, "<time>");
  }
  return value;
};

const expectedResponses = meta.timeline.map((entry) => entry.response);
const expectedEvents = fixture
  .filter((frame) => frame.method === "session.event")
  .map((frame) => frame.params.event.type);
const actualEvents = frames
  .filter((frame) => frame.method === "session.event")
  .map((frame) => frame.params.event.type);
const expectedStatuses = fixture
  .filter((frame) => frame.method === "session.status")
  .map((frame) => frame.params.status);
const actualStatuses = frames
  .filter((frame) => frame.method === "session.status")
  .map((frame) => frame.params.status);

const mismatches = [];
for (let index = 0; index < expectedResponses.length; index += 1) {
  const expected = normalize(expectedResponses[index]);
  const actual = normalize(responses?.[index]);
  if (JSON.stringify(expected) !== JSON.stringify(actual)) {
    mismatches.push(`response ${index + 1} (${meta.timeline[index].step})`);
  }
}
if (JSON.stringify(expectedEvents) !== JSON.stringify(actualEvents)) {
  mismatches.push("session.event type sequence");
}
if (JSON.stringify(expectedStatuses) !== JSON.stringify(actualStatuses)) {
  mismatches.push("session.status sequence");
}
if (JSON.stringify(meta.exit) !== JSON.stringify(exit)) {
  mismatches.push("exit status");
}

const report = {
  build,
  passed: mismatches.length === 0,
  responses: responses?.length ?? 0,
  events: actualEvents,
  statuses: actualStatuses,
  exit,
  stderr: stderr.join(""),
  mismatches,
};
process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
if (mismatches.length !== 0) process.exitCode = 1;
