/**
 * Host-side services the sidecar provides to profile plugins.
 *
 * The Rust host owns tools, commands, events, and every capability service;
 * these shims are the only surface a plugin sees. Each registration is a Cordis
 * effect, so unloading a plugin entry removes exactly what it registered
 * (RULES: every registration has a dispose path).
 */
import { Context, Service } from "@deepseek-ai/cordis";
import type { CommandDescriptor, ToolDescriptor } from "./protocol.js";

declare module "@deepseek-ai/cordis" {
  interface Context {
    /** Tool registrations owned by the calling plugin instance. */
    tools: ToolsService;
    /** Slash-command registrations owned by the calling plugin instance. */
    commands: CommandsService;
    /** The sidecar's own host-proxy service. */
    bridge: HostBridgeService;
    /** Absolute Harness home the host booted with. */
    dshHomePath: string;
  }
}

/** Owning agent identity a plugin tool body reads from `exec.agent`. */
export interface ToolAgentContext {
  /** Agent id when the host named one. */
  readonly id?: string | undefined;
  /** Session the agent drives; exposes the host session id. */
  readonly session: { readonly id: string };
}

/** Per-call identity and cancellation handed to a tool body. */
export interface ToolRunContext {
  /** Provider-issued call id when the host had one. */
  readonly callId?: string | undefined;
  /** Session the call belongs to, when the host named one. */
  readonly sessionId?: string | undefined;
  /** Owning agent when the call belongs to a session. */
  readonly agent?: ToolAgentContext | undefined;
  /** Cancellation signal owned by the host. */
  readonly signal: AbortSignal;
}

/** One tool a plugin contributes. */
export interface ToolDefinition {
  /** Model-facing name. */
  readonly name: string;
  /** Model-facing description. */
  readonly description: string;
  /** JSON Schema for the arguments object. */
  readonly parameters: unknown;
  /** JSON Schema for the canonical output value, when the plugin declares one. */
  readonly outputSchema?: unknown;
  /**
   * Run one accepted call.
   * @param args - model arguments, already validated by the host.
   * @param exec - call identity and cancellation.
   * @returns the canonical output value, or an outcome carrying content/meta too.
   */
  execute(args: unknown, exec: ToolRunContext): unknown | Promise<unknown>;
}

/** A canonical value plus optional model-facing projection. */
export interface ToolOutcome {
  value: unknown;
  content?: unknown[] | undefined;
  meta?: unknown;
}

/** One slash command a plugin contributes. */
export interface CommandDefinition {
  /** Lowercase name without the leading slash. */
  readonly name: string;
  /** Human-readable summary. */
  readonly description: string;
  /** Optional free-form input hint. */
  readonly input?: unknown;
  /**
   * Run one invocation.
   * @param invocation - the host's invocation facts.
   * @returns a JSON-serializable result the host renders.
   */
  handler(invocation: CommandInvocation): unknown | Promise<unknown>;
}

/** Facts passed to a command handler. */
export interface CommandInvocation {
  readonly name: string;
  readonly rawInput: string;
  readonly invocationId?: string | undefined;
  readonly signal: AbortSignal;
}

/** A plugin failure carrying the host's error taxonomy. */
export class PluginError extends Error {
  readonly code: string;
  readonly reason?: string | undefined;

  constructor(code: string, message: string, reason?: string) {
    super(message);
    this.name = "PluginError";
    this.code = code;
    this.reason = reason;
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Reject a definition the host could never project or call. */
function validateTool(definition: ToolDefinition): void {
  if (typeof definition.name !== "string" || definition.name.trim() === "") {
    throw new TypeError("tools.register: name must be a non-empty string");
  }
  if (typeof definition.description !== "string") {
    throw new TypeError(`tools.register: ${definition.name} needs a description`);
  }
  if (!isRecord(definition.parameters)) {
    throw new TypeError(`tools.register: ${definition.name} parameters must be a JSON Schema object`);
  }
  if (typeof definition.execute !== "function") {
    throw new TypeError(`tools.register: ${definition.name} needs an execute function`);
  }
}

/** Reject a command the host could never dispatch. */
function validateCommand(definition: CommandDefinition): void {
  if (typeof definition.name !== "string" || !/^[a-z][a-z0-9_-]*$/u.test(definition.name)) {
    throw new TypeError("commands.register: name must match /^[a-z][a-z0-9_-]*$/");
  }
  if (typeof definition.description !== "string") {
    throw new TypeError(`commands.register: ${definition.name} needs a description`);
  }
  if (typeof definition.handler !== "function") {
    throw new TypeError(`commands.register: ${definition.name} needs a handler`);
  }
}

/** Normalize a tool body result into the wire outcome. */
export function normalizeOutcome(result: unknown): ToolOutcome {
  if (isRecord(result) && "value" in result && (Object.keys(result).length <= 3)) {
    const content = result["content"];
    return {
      value: result["value"],
      ...(Array.isArray(content) ? { content } : {}),
      ...(result["meta"] === undefined ? {} : { meta: result["meta"] }),
    };
  }
  return { value: result };
}

function describeThrown(error: unknown): { code: string; message: string; reason?: string } {
  if (error instanceof PluginError) {
    return { code: error.code, message: error.message, ...(error.reason === undefined ? {} : { reason: error.reason }) };
  }
  if (isRecord(error)) {
    const message = typeof error["message"] === "string" ? error["message"] : String(error);
    const code = typeof error["code"] === "string" ? error["code"] : "PLUGIN_ERROR";
    const reason = typeof error["reason"] === "string" ? error["reason"] : undefined;
    return { code, message, ...(reason === undefined ? {} : { reason }) };
  }
  return { code: "PLUGIN_ERROR", message: String(error) };
}

/** Structured description of a thrown plugin value, for the host's error frame. */
export function thrownPluginError(error: unknown): { code: string; message: string; reason?: string } {
  return describeThrown(error);
}

/** The tool registry a profile plugin writes to. */
export class ToolsService extends Service {
  private readonly definitions = new Map<string, { definition: ToolDefinition; plugin: string }>();

  /** Called for every successful registration; the host forwards it to Rust. */
  onRegister: ((descriptor: ToolDescriptor) => void) | undefined;
  /** Called for every removal; the host forwards it to Rust. */
  onDispose: ((name: string) => void) | undefined;

  constructor(ctx: Context) {
    super(ctx, "tools");
  }

  /**
   * Register one tool as an effect of the calling plugin instance.
   * @param definition - the tool to register.
   * @returns the idempotent disposer removing it.
   */
  register(definition: ToolDefinition): () => void {
    validateTool(definition);
    const name = definition.name;
    if (this.definitions.has(name)) throw new Error(`tool "${name}" is already registered`);
    const plugin = this.ctx.fiber?.entry?.id ?? "unknown";
    const descriptor: ToolDescriptor = {
      name,
      description: definition.description,
      parameters: definition.parameters,
      ...(definition.outputSchema === undefined ? {} : { outputSchema: definition.outputSchema }),
      plugin,
    };
    return this.ctx.effect(() => {
      this.definitions.set(name, { definition, plugin });
      this.onRegister?.(descriptor);
      return () => {
        if (!this.definitions.delete(name)) return;
        this.onDispose?.(name);
      };
    }, "tools.register()");
  }

  /**
   * Accept the native root the native registry installs. The Rust host
   * executes tools, so the shim keeps the root only for its descriptors.
   * @param root - registry offering `getAll()`.
   */
  setRoot(root: { getAll?: () => unknown }): void {
    this.adopt(root, "tools.setRoot()");
  }

  /**
   * Include another registry's definitions, as the oracle's scoped registry
   * does for tools contributed by a sub-registry.
   * @param registry - source registry offering `getAll()`.
   * @returns the disposer that removes the adopted definitions.
   */
  include(registry: { getAll?: () => unknown }): () => void {
    return this.adopt(registry, "tools.include()");
  }

  /** Register every definition a source registry offers; ignore duplicates. */
  private adopt(source: { getAll?: () => unknown }, label: string): () => void {
    const definitions = typeof source.getAll === "function" ? source.getAll() : [];
    if (!Array.isArray(definitions)) return () => {};
    const disposers: (() => void)[] = [];
    for (const candidate of definitions) {
      const definition = candidate as ToolDefinition;
      if (typeof definition?.name !== "string") continue;
      if (this.definitions.has(definition.name)) continue;
      try {
        disposers.push(this.register(definition));
      } catch {
        // A definition that fails validation keeps the including plugin alive.
      }
    }
    this.ctx.logger?.debug?.(label);
    return () => {
      for (const dispose of disposers.reverse()) dispose();
    };
  }

  /** Live registrations in registration order. */
  list(): ToolDescriptor[] {
    return [...this.definitions.entries()].map(([name, entry]) => ({
      name,
      description: entry.definition.description,
      parameters: entry.definition.parameters,
      ...(entry.definition.outputSchema === undefined ? {} : { outputSchema: entry.definition.outputSchema }),
      plugin: entry.plugin,
    }));
  }

  /**
   * Run one tool body.
   * @param name - registered tool name.
   * @param args - model arguments.
   * @param exec - call identity and cancellation.
   * @returns the normalized outcome.
   */
  async call(name: string, args: unknown, exec: ToolRunContext): Promise<ToolOutcome> {
    const entry = this.definitions.get(name);
    if (entry === undefined) {
      throw new PluginError("TOOL_NOT_FOUND", `unknown tool "${name}"`);
    }
    if (exec.signal.aborted) {
      throw new PluginError("ABORTED", `tool "${name}" was cancelled before it ran`);
    }
    try {
      return normalizeOutcome(await entry.definition.execute(args, exec));
    } catch (error) {
      const failure = describeThrown(error);
      throw new PluginError(failure.code, failure.message, failure.reason);
    }
  }
}

/** The command registry a profile plugin writes to. */
export class CommandsService extends Service {
  private readonly definitions = new Map<string, { definition: CommandDefinition; plugin: string }>();

  onRegister: ((descriptor: CommandDescriptor) => void) | undefined;
  onDispose: ((name: string) => void) | undefined;

  constructor(ctx: Context) {
    super(ctx, "commands");
  }

  /**
   * Register one command as an effect of the calling plugin instance.
   * @param definition - the command to register.
   * @returns the idempotent disposer removing it.
   */
  register(definition: CommandDefinition): () => void {
    validateCommand(definition);
    const name = definition.name;
    if (this.definitions.has(name)) throw new Error(`command "${name}" is already registered`);
    const plugin = this.ctx.fiber?.entry?.id ?? "unknown";
    const descriptor: CommandDescriptor = {
      name,
      description: definition.description,
      ...(definition.input === undefined ? {} : { input: definition.input }),
      plugin,
    };
    return this.ctx.effect(() => {
      this.definitions.set(name, { definition, plugin });
      this.onRegister?.(descriptor);
      return () => {
        if (!this.definitions.delete(name)) return;
        this.onDispose?.(name);
      };
    }, "commands.register()");
  }

  /**
   * Register the Host receipt resolver used by prompt file attachments.
   *
   * The Rust host resolves file receipts itself; the shim accepts the
   * registration so the file-upload service can activate.
   * @param _resolver - plugin resolver, ignored by the sidecar.
   * @returns an idempotent disposer.
   */
  registerFileReceiptResolver(_resolver: (...args: unknown[]) => unknown): () => void {
    return () => {};
  }

  list(): CommandDescriptor[] {
    return [...this.definitions.entries()].map(([name, entry]) => ({
      name,
      description: entry.definition.description,
      ...(entry.definition.input === undefined ? {} : { input: entry.definition.input }),
      plugin: entry.plugin,
    }));
  }

  /**
   * Dispatch one command invocation.
   * @param name - registered command name.
   * @param rawInput - text following the command name.
   * @param invocationId - host-issued pairing id.
   * @param signal - host cancellation.
   * @returns the handler result.
   */
  async execute(name: string, rawInput: string, invocationId: string | undefined, signal: AbortSignal): Promise<unknown> {
    const entry = this.definitions.get(name);
    if (entry === undefined) throw new PluginError("COMMAND_NOT_FOUND", `unknown command "${name}"`);
    try {
      return await entry.definition.handler({ name, rawInput, invocationId, signal });
    } catch (error) {
      const failure = describeThrown(error);
      throw new PluginError(failure.code, failure.message, failure.reason);
    }
  }
}

/** How the bridge service reaches the Rust host. */
export interface HostBridgeOptions {
  readonly protocolVersion: number;
  readonly profile: { readonly name: string; readonly dir: string };
  /** Invoke one Rust-hosted service method. */
  invoke(service: string, method: string, args: unknown[]): Promise<unknown>;
  /** Publish one event to the Rust host. */
  emit(name: string, payload: unknown): void;
}

/** The plugin-facing proxy to the Rust host. */
export class HostBridgeService extends Service {
  private readonly options: HostBridgeOptions;

  constructor(ctx: Context, options: HostBridgeOptions) {
    super(ctx, "bridge");
    this.options = options;
  }

  /** Protocol revision both sides agreed on. */
  get protocolVersion(): number {
    return this.options.protocolVersion;
  }

  /** The booted profile. */
  get profile(): { readonly name: string; readonly dir: string } {
    return this.options.profile;
  }

  /**
   * Call one method of a Rust-hosted service.
   * @param service - service name (`fs`, `shell`, `llm`, ...).
   * @param method - method name on that service.
   * @param args - positional arguments.
   * @returns the host's result.
   */
  callService(service: string, method: string, args: unknown[] = []): Promise<unknown> {
    return this.options.invoke(service, method, args);
  }

  /**
   * Publish an event to the Rust host.
   * @param name - event name.
   * @param payload - JSON-serializable payload.
   */
  emit(name: string, payload: unknown): void {
    this.options.emit(name, payload);
  }
}

/**
 * Build a proxy object standing in for one Rust-hosted service.
 *
 * Every method call becomes a `service/invoke` request; the proxy never holds
 * host state, so a reconnected host needs no replay.
 * @param service - service name registered on the context.
 * @param invoke - transport callback.
 * @returns the object registered under `service`.
 */
export function createServiceProxy(
  service: string,
  invoke: (service: string, method: string, args: unknown[]) => Promise<unknown>,
): Record<string, unknown> {
  const reserved = new Set(["then", "toJSON", "inspect", "constructor", "valueOf", "toString"]);
  const target: Record<string, unknown> = { serviceName: service };
  return new Proxy(target, {
    get(_target, property) {
      if (typeof property !== "string") return undefined;
      if (property === "serviceName") return service;
      // Never resolve as a thenable or as a JSON value: the context proxy reads services.
      if (reserved.has(property)) return undefined;
      return (...args: unknown[]) => invoke(service, property, args);
    },
  });
}
