#!/usr/bin/env node
// Scripted MCP stdio fixture for the Rust contract tests.
//
// Modes (MCP_FIXTURE_MODE): full (default), tools-only, resources-only, none,
// duplicate, pagination, crash-on-init. No network, no dependencies.

import { createInterface } from "node:readline";

const mode = process.env.MCP_FIXTURE_MODE ?? "full";
const instructions = process.env.MCP_FIXTURE_INSTRUCTIONS ?? "Fixture instructions.";

const respond = (id, result) =>
  process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", id, result })}\n`);
const respondError = (id, code, message) =>
  process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", id, error: { code, message } })}\n`);

const advertisesTools = ["full", "tools-only", "duplicate", "pagination"].includes(mode);
const advertisesResources = ["full", "resources-only"].includes(mode);

const baseTools = [
  {
    name: "add",
    description: "Adds two numbers.",
    inputSchema: {
      type: "object",
      properties: {
        a: { type: "number", description: "First number" },
        b: { type: "number", description: "Second number" },
      },
      required: ["a", "b"],
    },
  },
  {
    name: "greet",
    description: "Greets a person by name.",
    inputSchema: {
      type: "object",
      properties: { name: { type: "string", description: "Name to greet" } },
      required: ["name"],
    },
  },
  { name: "fail", description: "Always returns an error.", inputSchema: { type: "object" } },
  {
    name: "image",
    description: "Returns an image content block.",
    inputSchema: { type: "object" },
  },
  {
    name: "crash",
    description: "Replies, then exits the server process.",
    inputSchema: { type: "object" },
  },
  {
    name: "admin.reset",
    description: "Tool with a dotted name (normalization test).",
    inputSchema: { type: "object" },
  },
  {
    name: "raw",
    description: "Echoes the raw tool name it received.",
    inputSchema: { type: "object" },
  },
  { name: "rpc_fail", description: "Fails with a JSON-RPC error.", inputSchema: { type: "object" } },
  { name: "slow", description: "Replies after five seconds.", inputSchema: { type: "object" } },
  {
    name: "task_only",
    description: "Requires task-based execution.",
    inputSchema: { type: "object" },
    execution: { taskSupport: "required" },
  },
  {
    name: "env",
    description: "Returns FIXTURE_TOKEN from the child environment.",
    inputSchema: { type: "object" },
  },
  {
    name: "break_list",
    description: "Makes every later tools/list fail.",
    inputSchema: { type: "object" },
  },
  {
    name: "structured",
    description: "Returns structured content.",
    inputSchema: { type: "object" },
    outputSchema: {
      type: "object",
      additionalProperties: false,
      properties: { answer: { type: "integer" } },
      required: ["answer"],
    },
  },
  {
    name: "nodesc",
    inputSchema: { type: "object" },
  },
  {
    name: "invalid_result",
    description: "Returns a result outside the MCP result schema.",
    inputSchema: { type: "object" },
  },
];

let toolsBroken = false;

function toolList(id, params) {
  if (toolsBroken) {
    respondError(id, -32603, "listing is broken");
    return;
  }
  if (mode === "pagination") {
    if (params?.cursor === "page-2") {
      respond(id, { tools: baseTools.slice(2) });
    } else {
      respond(id, { tools: baseTools.slice(0, 2), nextCursor: "page-2" });
    }
    return;
  }
  if (mode === "duplicate") {
    respond(id, {
      tools: [
        { name: "dup", description: "First.", inputSchema: { type: "object" } },
        { name: "dup", description: "Second.", inputSchema: { type: "object" } },
      ],
    });
    return;
  }
  respond(id, { tools: baseTools });
}

function callTool(id, params) {
  const name = params?.name;
  const args = params?.arguments ?? {};
  switch (name) {
    case "add":
      respond(id, { content: [{ type: "text", text: String(args.a + args.b) }] });
      return;
    case "greet":
      respond(id, { content: [{ type: "text", text: `Hello, ${args.name}!` }] });
      return;
    case "fail":
      respond(id, {
        content: [{ type: "text", text: "Something went wrong" }],
        isError: true,
      });
      return;
    case "image":
      respond(id, {
        content: [
          { type: "text", text: "Here is an image:" },
          {
            type: "image",
            data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC",
            mimeType: "image/png",
          },
          { type: "text", text: "End of image." },
        ],
      });
      return;
    case "crash":
      respond(id, { content: [{ type: "text", text: "crashing" }] });
      setTimeout(() => process.exit(7), 25);
      return;
    case "admin.reset":
      respond(id, { content: [{ type: "text", text: "reset done" }] });
      return;
    case "raw":
      respond(id, { content: [{ type: "text", text: String(name) }] });
      return;
    case "rpc_fail":
      respondError(id, -32602, "Invalid params");
      return;
    case "slow":
      setTimeout(() => {
        respond(id, { content: [{ type: "text", text: "slow done" }] });
      }, 5000);
      return;
    case "task_only":
      respond(id, { content: [{ type: "text", text: "task-only" }] });
      return;
    case "env":
      respond(id, {
        content: [{ type: "text", text: process.env.FIXTURE_TOKEN ?? "missing" }],
      });
      return;
    case "break_list":
      toolsBroken = true;
      respond(id, { content: [{ type: "text", text: "listing broken" }] });
      return;
    case "structured":
      respond(id, {
        content: [{ type: "text", text: "42" }],
        structuredContent: { answer: 42 },
      });
      return;
    case "nodesc":
      respond(id, { content: [{ type: "text", text: "no description" }] });
      return;
    case "invalid_result":
      respond(id, { content: 42 });
      return;
    default:
      respondError(id, -32601, `Unknown tool ${String(name)}`);
  }
}

function resourceList(id, params) {
  if (!advertisesResources) {
    respondError(id, -32601, "Method not found");
    return;
  }
  if (params?.cursor === "page-2") {
    respond(id, {
      resources: [
        { uri: "memo://binary", name: "binary", mimeType: "application/octet-stream" },
      ],
    });
    return;
  }
  respond(id, {
    resources: [{ uri: "memo://text", name: "memo", mimeType: "text/plain" }],
    nextCursor: "page-2",
  });
}

function resourceTemplates(id) {
  if (!advertisesResources) {
    respondError(id, -32601, "Method not found");
    return;
  }
  respond(id, {
    resourceTemplates: [
      {
        uriTemplate: "memo://greeting/{name}",
        name: "greeting",
        description: "A greeting for the named reader.",
        mimeType: "text/plain",
      },
    ],
  });
}

function readResource(id, params) {
  if (!advertisesResources) {
    respondError(id, -32601, "Method not found");
    return;
  }
  switch (params?.uri) {
    case "memo://text":
      respond(id, {
        contents: [
          { uri: "memo://text", mimeType: "text/plain", text: "Read this guide." },
        ],
      });
      return;
    case "memo://binary":
      respond(id, {
        contents: [
          {
            uri: "memo://binary",
            mimeType: "application/octet-stream",
            blob: "bWNwLXJlc291cmNlLWJpbmFyeQ==",
          },
        ],
      });
      return;
    default:
      respondError(id, -32602, "Unknown resource");
  }
}

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  if (line.trim() === "") return;
  const request = JSON.parse(line);
  if (request.id === undefined) return;
  if (mode === "crash-on-init") {
    process.exit(3);
  }
  switch (request.method) {
    case "initialize":
      respond(request.id, {
        protocolVersion: "2024-11-05",
        capabilities: {
          ...(advertisesTools ? { tools: { listChanged: true } } : {}),
          ...(advertisesResources ? { resources: {} } : {}),
        },
        serverInfo: { name: "fixture-server", version: "1.0.0" },
        ...(instructions === "" ? {} : { instructions }),
      });
      return;
    case "tools/list":
      if (!advertisesTools) {
        respondError(request.id, -32601, "Method not found");
        return;
      }
      toolList(request.id, request.params);
      return;
    case "tools/call":
      if (!advertisesTools) {
        respondError(request.id, -32601, "Method not found");
        return;
      }
      callTool(request.id, request.params);
      return;
    case "resources/list":
      resourceList(request.id, request.params);
      return;
    case "resources/templates/list":
      resourceTemplates(request.id);
      return;
    case "resources/read":
      readResource(request.id, request.params);
      return;
    default:
      respondError(request.id, -32601, `Method not found: ${request.method}`);
  }
});
