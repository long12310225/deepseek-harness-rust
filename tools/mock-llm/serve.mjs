#!/usr/bin/env node
// Serves the pinned oracle mock LLM on the port the recorded app cases use.
// The recordings were made against `@deepseek-ai/dsh-llm-mock-server`
// 0.2.3-alpha.3 with `--success-text "Hello from mock."`; this runner starts
// the same package with the same script so `rust-anything app replay` sees the
// wire behavior the cases recorded.
import { startMockLlmServer } from "@deepseek-ai/dsh-llm-mock-server";

const port = Number(process.env.DSH_MOCK_LLM_PORT ?? 8000);
const successText = process.env.DSH_MOCK_LLM_SUCCESS_TEXT ?? "Hello from mock.";

const server = await startMockLlmServer({
  host: "127.0.0.1",
  port,
  sequence: ["success"],
  repeatLast: true,
  successText,
  chunkSize: 8,
  chunkDelayMs: 0,
});

console.error(`mock llm listening on ${server.baseURL}`);

const shutdown = async () => {
  await server.close();
  process.exit(0);
};
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
