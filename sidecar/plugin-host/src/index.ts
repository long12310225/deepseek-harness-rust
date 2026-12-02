#!/usr/bin/env node
import { Context } from "@deepseek-ai/cordis";
import { createInterface } from "node:readline";
import {
  ErrorCodes,
  PROTOCOL_VERSION,
  failure,
  success,
  type JsonRpcId,
  type JsonRpcNotification,
  type JsonRpcRequest,
  type JsonRpcResponse,
} from "./protocol.js";

const SERVER_NAME = "@dsh-rust/plugin-host";
const SERVER_VERSION = "0.1.0";

interface InitializeResult {
  protocolVersion: number;
  server: { name: string; version: string };
  capabilities: {
    services: boolean;
    events: boolean;
    tools: boolean;
    commands: boolean;
    settings: boolean;
    clientModules: boolean;
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function write(response: JsonRpcResponse): void {
  process.stdout.write(`${JSON.stringify(response)}\n`);
}

function isRequest(message: unknown): message is JsonRpcRequest {
  return (
    isRecord(message) &&
    message.jsonrpc === "2.0" &&
    (typeof message.id === "string" || typeof message.id === "number") &&
    typeof message.method === "string"
  );
}

function isNotification(message: unknown): message is JsonRpcNotification {
  return (
    isRecord(message) &&
    message.jsonrpc === "2.0" &&
    message.id === undefined &&
    typeof message.method === "string"
  );
}

export class PluginHost {
  private readonly ctx: Context;
  private initialized = false;

  constructor() {
    this.ctx = new Context();
  }

  async handleRequest(request: JsonRpcRequest): Promise<JsonRpcResponse> {
    switch (request.method) {
      case "initialize": {
        this.initialized = true;
        const result: InitializeResult = {
          protocolVersion: PROTOCOL_VERSION,
          server: { name: SERVER_NAME, version: SERVER_VERSION },
          capabilities: {
            services: true,
            events: true,
            tools: true,
            commands: true,
            settings: true,
            clientModules: true,
          },
        };
        return success(request.id, result);
      }
      case "ping":
        return success(request.id, "pong");
      case "shutdown":
        return success(request.id, { ok: true });
      case "status":
        return success(request.id, {
          initialized: this.initialized,
          roots: this.ctx.root === this.ctx ? 1 : 0,
          version: SERVER_VERSION,
        });
      default:
        return failure(request.id, ErrorCodes.methodNotFound, `unknown method: ${request.method}`);
    }
  }

  async handleNotification(notification: JsonRpcNotification): Promise<void> {
    switch (notification.method) {
      case "exit":
        await this.dispose();
        process.exit(0);
        break;
      case "initialized":
      case "cancel":
        break;
      default:
        process.stderr.write(`dsh-plugin-host: ignoring notification ${notification.method}\n`);
    }
  }

  async dispose(): Promise<void> {
    await this.ctx.fiber.dispose();
  }
}

async function main(): Promise<void> {
  const host = new PluginHost();
  const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });

  let stopping = false;
  lines.on("line", (line) => {
    if (line.trim() === "") return;
    let parsed: unknown;
    try {
      parsed = JSON.parse(line);
    } catch (error) {
      write(failure(null, ErrorCodes.parseError, "invalid JSON", String(error)));
      return;
    }
    if (isRequest(parsed)) {
      void host.handleRequest(parsed).then(write).then(() => {
        if (parsed.method === "shutdown" && !stopping) {
          stopping = true;
          void host.dispose().then(() => process.exit(0));
        }
      });
      return;
    }
    if (isNotification(parsed)) {
      void host.handleNotification(parsed);
      return;
    }
    write(failure(null, ErrorCodes.invalidRequest, "expected JSON-RPC 2.0 request or notification"));
  });

  lines.on("close", () => {
    void host.dispose().then(() => process.exit(0));
  });
}

void main();
