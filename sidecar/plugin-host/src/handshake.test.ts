import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const entry = join(here, "index.js");

interface Frame {
  jsonrpc: "2.0";
  id?: string | number | null;
  result?: unknown;
  error?: { code: number; message: string };
}

function startHost(): {
  child: ReturnType<typeof spawn>;
  responses: Frame[];
  send: (value: unknown) => void;
  done: Promise<{ code: number | null; responses: Frame[] }>;
} {
  const child = spawn(process.execPath, [entry], {
    stdio: ["pipe", "pipe", "pipe"],
  });
  const responses: Frame[] = [];
  let buffer = "";
  child.stdout!.setEncoding("utf8");
  child.stdout!.on("data", (chunk: string) => {
    buffer += chunk;
    let index = buffer.indexOf("\n");
    while (index >= 0) {
      const line = buffer.slice(0, index).trim();
      buffer = buffer.slice(index + 1);
      if (line !== "") responses.push(JSON.parse(line) as Frame);
      index = buffer.indexOf("\n");
    }
  });
  const done = once(child, "exit").then(([code]) => ({
    code: code as number | null,
    responses,
  }));
  return {
    child,
    responses,
    send(value: unknown) {
      child.stdin!.write(`${JSON.stringify(value)}\n`);
    },
    done,
  };
}

test("newline-delimited JSON-RPC handshake", async () => {
  const host = startHost();
  host.send({ jsonrpc: "2.0", id: 1, method: "initialize", params: {} });
  host.send({ jsonrpc: "2.0", id: 2, method: "ping" });
  host.send({ jsonrpc: "2.0", id: 3, method: "status" });
  host.send({ jsonrpc: "2.0", id: 4, method: "missing/method" });
  host.send({ jsonrpc: "2.0", id: 5, method: "shutdown" });
  const { code, responses } = await host.done;
  assert.equal(code, 0);
  assert.equal(responses.length, 5);
  assert.equal((responses[0]!.result as { server: { name: string } }).server.name, "@dsh-rust/plugin-host");
  assert.equal(responses[1]!.result, "pong");
  assert.equal((responses[2]!.result as { roots: number }).roots, 1);
  assert.equal(responses[3]!.error?.code, -32601);
  assert.deepEqual(responses[4]!.result, { ok: true });
});
