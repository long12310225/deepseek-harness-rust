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
    readonly session: {
        readonly id: string;
    };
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
export declare class PluginError extends Error {
    readonly code: string;
    readonly reason?: string | undefined;
    constructor(code: string, message: string, reason?: string);
}
/** Normalize a tool body result into the wire outcome. */
export declare function normalizeOutcome(result: unknown): ToolOutcome;
/** Structured description of a thrown plugin value, for the host's error frame. */
export declare function thrownPluginError(error: unknown): {
    code: string;
    message: string;
    reason?: string;
};
/** The tool registry a profile plugin writes to. */
export declare class ToolsService extends Service {
    private readonly definitions;
    /** Called for every successful registration; the host forwards it to Rust. */
    onRegister: ((descriptor: ToolDescriptor) => void) | undefined;
    /** Called for every removal; the host forwards it to Rust. */
    onDispose: ((name: string) => void) | undefined;
    constructor(ctx: Context);
    /**
     * Register one tool as an effect of the calling plugin instance.
     * @param definition - the tool to register.
     * @returns the idempotent disposer removing it.
     */
    register(definition: ToolDefinition): () => void;
    /**
     * Accept the native root the native registry installs. The Rust host
     * executes tools, so the shim keeps the root only for its descriptors.
     * @param root - registry offering `getAll()`.
     */
    setRoot(root: {
        getAll?: () => unknown;
    }): void;
    /**
     * Include another registry's definitions, as the oracle's scoped registry
     * does for tools contributed by a sub-registry.
     * @param registry - source registry offering `getAll()`.
     * @returns the disposer that removes the adopted definitions.
     */
    include(registry: {
        getAll?: () => unknown;
    }): () => void;
    /** Register every definition a source registry offers; ignore duplicates. */
    private adopt;
    /** Live registrations in registration order. */
    list(): ToolDescriptor[];
    /**
     * Run one tool body.
     * @param name - registered tool name.
     * @param args - model arguments.
     * @param exec - call identity and cancellation.
     * @returns the normalized outcome.
     */
    call(name: string, args: unknown, exec: ToolRunContext): Promise<ToolOutcome>;
}
/** The command registry a profile plugin writes to. */
export declare class CommandsService extends Service {
    private readonly definitions;
    onRegister: ((descriptor: CommandDescriptor) => void) | undefined;
    onDispose: ((name: string) => void) | undefined;
    constructor(ctx: Context);
    /**
     * Register one command as an effect of the calling plugin instance.
     * @param definition - the command to register.
     * @returns the idempotent disposer removing it.
     */
    register(definition: CommandDefinition): () => void;
    /**
     * Register the Host receipt resolver used by prompt file attachments.
     *
     * The Rust host resolves file receipts itself; the shim accepts the
     * registration so the file-upload service can activate.
     * @param _resolver - plugin resolver, ignored by the sidecar.
     * @returns an idempotent disposer.
     */
    registerFileReceiptResolver(_resolver: (...args: unknown[]) => unknown): () => void;
    list(): CommandDescriptor[];
    /**
     * Dispatch one command invocation.
     * @param name - registered command name.
     * @param rawInput - text following the command name.
     * @param invocationId - host-issued pairing id.
     * @param signal - host cancellation.
     * @returns the handler result.
     */
    execute(name: string, rawInput: string, invocationId: string | undefined, signal: AbortSignal): Promise<unknown>;
}
/** How the bridge service reaches the Rust host. */
export interface HostBridgeOptions {
    readonly protocolVersion: number;
    readonly profile: {
        readonly name: string;
        readonly dir: string;
    };
    /** Invoke one Rust-hosted service method. */
    invoke(service: string, method: string, args: unknown[]): Promise<unknown>;
    /** Publish one event to the Rust host. */
    emit(name: string, payload: unknown): void;
}
/** The plugin-facing proxy to the Rust host. */
export declare class HostBridgeService extends Service {
    private readonly options;
    constructor(ctx: Context, options: HostBridgeOptions);
    /** Protocol revision both sides agreed on. */
    get protocolVersion(): number;
    /** The booted profile. */
    get profile(): {
        readonly name: string;
        readonly dir: string;
    };
    /**
     * Call one method of a Rust-hosted service.
     * @param service - service name (`fs`, `shell`, `llm`, ...).
     * @param method - method name on that service.
     * @param args - positional arguments.
     * @returns the host's result.
     */
    callService(service: string, method: string, args?: unknown[]): Promise<unknown>;
    /**
     * Publish an event to the Rust host.
     * @param name - event name.
     * @param payload - JSON-serializable payload.
     */
    emit(name: string, payload: unknown): void;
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
export declare function createServiceProxy(service: string, invoke: (service: string, method: string, args: unknown[]) => Promise<unknown>): Record<string, unknown>;
