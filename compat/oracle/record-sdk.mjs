#!/usr/bin/env node
// Records a single interactive SDK transcript. rust-anything app record writes
// static stdin, which closes before async initialize/shutdown can settle, so
// SDK success paths need a paced driver. Error-path cases still go through
// app record.
import { spawn } from "node:child_process";
import { mkdir, mkdtemp, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "..", "..");
const outDir = join(repo, "compat", "fixtures", "sdk");
const oracle = join(here, "dsh-oracle");
const sessionId = "session-sdk-basic";
const cwd = "/tmp/dsh-sdk-cwd";
const home = await mkdtemp(join(tmpdir(), "dsh-oracle-sdk-"));
const baseURL = "http://127.0.0.1:8000/v1";
const apiKey = "mock-key";

await mkdir(outDir, { recursive: true });
await mkdir(cwd, { recursive: true });

const child = spawn(oracle, ["--profile", "sdk"], {
  cwd: repo,
  env: {
    ...process.env,
    DSH_HOME: home,
    DEEPSEEK_BASE_URL: baseURL,
    DEEPSEEK_API_KEY: apiKey,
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
const exitPromise = new Promise((resolve) =>
  child.once("exit", (code, signal) => resolve({ code, signal })),
);

child.stdout.setEncoding("utf8");
child.stdout.on("data", (chunk) => {
  buffer += chunk;
  let index = buffer.indexOf("\n");
  while (index >= 0) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    if (line !== "") {
      frames.push(line);
      try {
        const frame = JSON.parse(line);
        if (frame.id !== undefined && pending.has(frame.id)) {
          const resolve = pending.get(frame.id);
          pending.delete(frame.id);
          resolve(frame);
        }
      } catch {
        // Malformed output is still recorded; the test will catch it.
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
  const response = new Promise((resolve, reject) => {
    pending.set(id, resolve);
    setTimeout(() => {
      if (pending.delete(id)) reject(new Error(`timeout waiting for ${method}`));
    }, 30_000).unref();
  });
  child.stdin.write(`${JSON.stringify(frame)}\n`);
  return response;
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

const timeline = [];

try {
  const init = await request("initialize", {
    cwd,
    provider: "deepseek-official",
    model: "deepseek-v4-flash",
  });
  timeline.push({ step: "initialize", response: init });

  const prompt = await request("session/prompt", {
    sessionId,
    contentBlocks: [{ type: "text", text: "say hi" }],
  });
  timeline.push({ step: "session/prompt", response: prompt });

  const wait = await request("session/wait", { sessionId });
  timeline.push({ step: "session/wait", response: wait });

  const shutdown = await request("shutdown");
  timeline.push({ step: "shutdown", response: shutdown });

  await sleep(250);
  child.stdin.end();
  const result = await Promise.race([
    exitPromise,
    sleep(10_000).then(() => ({ code: null, signal: "timeout" })),
  ]);
  if (result.code === null) child.kill("SIGKILL");

  await writeFile(join(outDir, "initialize-prompt-wait.jsonl"), `${frames.join("\n")}\n`, "utf8");
  await writeFile(join(outDir, "initialize-prompt-wait.stderr.txt"), stderr.join(""), "utf8");
  await writeFile(
    join(outDir, "initialize-prompt-wait.meta.json"),
    `${JSON.stringify(
      {
        oracle: process.env.DSH_ORACLE_PACKAGE ?? "@deepseek-ai/dsh@0.2.3-alpha.3",
        profile: "sdk",
        provider: "deepseek-official",
        model: "deepseek-v4-flash",
        mock: { baseURL, apiKey, sequence: "success", successText: "Hello from mock." },
        sessionId,
        cwd,
        home,
        exit: result,
        timeline: timeline.map((entry) => ({ step: entry.step, response: entry.response })),
      },
      null,
      2,
    )}\n`,
    "utf8",
  );
  console.log(`recorded ${frames.length} frames, ${timeline.length} step responses, exit ${result.code}`);
} catch (error) {
  console.error("recording failed:", error);
  child.kill("SIGKILL");
  process.exitCode = 1;
}
