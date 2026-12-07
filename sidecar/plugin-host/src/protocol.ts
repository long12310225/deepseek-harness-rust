/**
 * Wire contract between the Rust host and the Cordis sidecar.
 *
 * Frames are newline-delimited JSON-RPC 2.0 messages on the sidecar's stdin and
 * stdout. Stdout carries protocol frames only; every diagnostic goes to stderr.
 */

/** Protocol revision implemented by both sides. */
export const PROTOCOL_VERSION = 2;

export type JsonRpcId = string | number;

export interface JsonRpcRequest {
  jsonrpc: "2.0";
  id: JsonRpcId;
  method: string;
  params?: unknown;
}

export interface JsonRpcNotification {
  jsonrpc: "2.0";
  method: string;
  params?: unknown;
}

export interface JsonRpcSuccess {
  jsonrpc: "2.0";
  id: JsonRpcId;
  result: unknown;
}

export interface JsonRpcFailure {
  jsonrpc: "2.0";
  id: JsonRpcId | null;
  error: {
    code: number;
    message: string;
    data?: unknown;
  };
}

export type JsonRpcResponse = JsonRpcSuccess | JsonRpcFailure;

/**
 * Error codes the Rust host and the sidecar agree on. The first five are the
 * JSON-RPC reserved codes; the rest are application codes shared by both sides
 * so a failure keeps one identity across the wire.
 */
export const ErrorCodes = {
  parseError: -32700,
  invalidRequest: -32600,
  methodNotFound: -32601,
  invalidParams: -32602,
  internalError: -32603,
  notInitialized: -32001,
  alreadyInitialized: -32002,
  profileUnavailable: -32003,
  toolNotFound: -32010,
  toolFailed: -32011,
  unsupported: -32020,
  pluginLoadFailed: -32030,
  installFailed: -32040,
  repairFailed: -32041,
  serviceFailed: -32050,
  commandNotFound: -32060,
  commandFailed: -32061,
} as const;

export type ErrorCode = (typeof ErrorCodes)[keyof typeof ErrorCodes];

/** One method the Rust host may call. */
export type HostMethod =
  | "initialize"
  | "ping"
  | "status"
  | "tools/list"
  | "tools/call"
  | "commands/list"
  | "commands/execute"
  | "events/subscribe"
  | "events/unsubscribe"
  | "events/emit"
  | "settings/describe"
  | "client/modules"
  | "client/release"
  | "client/graph"
  | "client/asset"
  | "index/injections"
  | "remote/invoke"
  | "remote/stream/open"
  | "remote/stream/cancel"
  | "plugins/list"
  | "plugins/reload"
  | "plugins/install"
  | "plugins/uninstall"
  | "plugins/repair"
  | "shutdown";

/** One notification either side may send. */
export type HostNotification =
  | "initialized"
  | "exit"
  | "cancel";

/** One request the sidecar sends to the Rust host. */
export type SidecarMethod = "service/invoke";

/** One notification the sidecar sends to the Rust host. */
export type SidecarNotification =
  | "event"
  | "tool/registered"
  | "tool/disposed"
  | "command/registered"
  | "command/disposed"
  | "settings/changed"
  | "plugin/failed"
  | "plugins/changed"
  | "remote/stream";

export function success(id: JsonRpcId, result: unknown): JsonRpcSuccess {
  return { jsonrpc: "2.0", id, result };
}

export function failure(
  id: JsonRpcId | null,
  code: number,
  message: string,
  data?: unknown,
): JsonRpcFailure {
  const error = data === undefined ? { code, message } : { code, message, data };
  return { jsonrpc: "2.0", id, error };
}

export function notification(method: SidecarNotification, params: unknown): JsonRpcNotification {
  return { jsonrpc: "2.0", method, params };
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function isRequest(message: unknown): message is JsonRpcRequest {
  return (
    isRecord(message) &&
    message.jsonrpc === "2.0" &&
    (typeof message.id === "string" || typeof message.id === "number") &&
    typeof message.method === "string"
  );
}

export function isNotification(message: unknown): message is JsonRpcNotification {
  return (
    isRecord(message) &&
    message.jsonrpc === "2.0" &&
    message.id === undefined &&
    typeof message.method === "string"
  );
}

/** Protocol frame describing one registrable tool. */
export interface ToolDescriptor {
  name: string;
  description: string;
  parameters: unknown;
  outputSchema?: unknown;
  /** Plugin entry that registered the tool, for diagnostics. */
  plugin: string;
}

/** Protocol frame describing one registrable slash command. */
export interface CommandDescriptor {
  name: string;
  description: string;
  input?: unknown;
  plugin: string;
}

/** One settings namespace contributed by a loaded plugin entry. */
export interface SettingsNamespace {
  ns: string;
  schema: unknown;
  value: unknown;
  applies: "live";
  revision: number;
}

/** One client-module row contributed by a loaded plugin package. */
export interface ClientModuleRow {
  id: string;
  entry: string;
  platform: string;
  bundle: string;
  assets?: string;
  isolation?: "script" | "style" | "scriptandstyle";
  inject: string[];
  external: string[];
  immediately: boolean;
}

/** One loader entry in the live tree. */
export interface PluginRow {
  id: string;
  name: string;
  state: "disabled" | "active" | "pending" | "failed" | "disposed" | "loading" | "unloading";
  source: string;
  missing: string[];
  /** The contained load/apply failure for a `failed` row. */
  error?: string;
}

/** One composition layer in application order. */
export interface PatchLayer {
  label: string;
  file: string;
  entries: number;
}

/** Facts about the profile a host booted. */
export interface ProfileInfo {
  name: string;
  dir: string;
  rootConfig: string;
  bundles: string[];
  installed: {
    name: string;
    version: string | null;
    source: string | null;
    bundle: boolean;
    /** Whether the package manifest declares a `dsh` plugin/bundle block. */
    plugin: boolean;
  }[];
  exemptions: Record<string, string[]>;
  skippedBundles: { packageName: string; reason: string }[];
  layers: PatchLayer[];
}

/** One structured index injection row a plugin contributes. */
export type IndexInjection =
  | { kind: "global"; name: string; value: unknown }
  | { kind: "script"; placement: "head" | "body"; text: string }
  | { kind: "script-src"; placement: "head" | "body"; src: string }
  | { kind: "script-preload"; src: string }
  | { kind: "style"; text: string };

/** Result of `initialize`. */
export interface InitializeResult {
  protocolVersion: number;
  server: { name: string; version: string };
  profile: ProfileInfo;
  capabilities: {
    services: boolean;
    events: boolean;
    tools: boolean;
    commands: boolean;
    settings: boolean;
    clientModules: boolean;
    install: boolean;
    repair: boolean;
    /** Whether profile configuration changes are watched and applied. */
    watch: boolean;
    /** Whether a changed plugin entry point is replaced in place (needs Node's internal loader). */
    hotModules: boolean;
  };
  tools: ToolDescriptor[];
  commands: CommandDescriptor[];
  settings: SettingsNamespace[];
  clientModules: ClientModuleRow[];
  /** Structured index rows plugins contributed for the served page. */
  indexInjections: IndexInjection[];
  plugins: PluginRow[];
  /** Loopback host for plugin-registered HTTP routes. */
  webHost: string;
  /** Loopback port for plugin-registered HTTP routes. */
  webPort: number;
  /** Non-fatal startup findings; a fatal one fails the handshake instead. */
  diagnostics: string[];
}
