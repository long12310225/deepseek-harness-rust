/**
 * Host-side services the sidecar provides to profile plugins.
 *
 * The Rust host owns tools, commands, events, and every capability service;
 * these shims are the only surface a plugin sees. Each registration is a Cordis
 * effect, so unloading a plugin entry removes exactly what it registered
 * (RULES: every registration has a dispose path).
 */
import { Service } from "@deepseek-ai/cordis";
/** A plugin failure carrying the host's error taxonomy. */
export class PluginError extends Error {
    code;
    reason;
    constructor(code, message, reason) {
        super(message);
        this.name = "PluginError";
        this.code = code;
        this.reason = reason;
    }
}
function isRecord(value) {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}
/** Reject a definition the host could never project or call. */
function validateTool(definition) {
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
function validateCommand(definition) {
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
export function normalizeOutcome(result) {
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
function describeThrown(error) {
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
export function thrownPluginError(error) {
    return describeThrown(error);
}
/** The tool registry a profile plugin writes to. */
export class ToolsService extends Service {
    definitions = new Map();
    /** Called for every successful registration; the host forwards it to Rust. */
    onRegister;
    /** Called for every removal; the host forwards it to Rust. */
    onDispose;
    constructor(ctx) {
        super(ctx, "tools");
    }
    /**
     * Register one tool as an effect of the calling plugin instance.
     * @param definition - the tool to register.
     * @returns the idempotent disposer removing it.
     */
    register(definition) {
        validateTool(definition);
        const name = definition.name;
        if (this.definitions.has(name))
            throw new Error(`tool "${name}" is already registered`);
        const plugin = this.ctx.fiber?.entry?.id ?? "unknown";
        const descriptor = {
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
                if (!this.definitions.delete(name))
                    return;
                this.onDispose?.(name);
            };
        }, "tools.register()");
    }
    /**
     * Accept the native root the native registry installs. The Rust host
     * executes tools, so the shim keeps the root only for its descriptors.
     * @param root - registry offering `getAll()`.
     */
    setRoot(root) {
        this.adopt(root, "tools.setRoot()");
    }
    /**
     * Include another registry's definitions, as the oracle's scoped registry
     * does for tools contributed by a sub-registry.
     * @param registry - source registry offering `getAll()`.
     * @returns the disposer that removes the adopted definitions.
     */
    include(registry) {
        return this.adopt(registry, "tools.include()");
    }
    /** Register every definition a source registry offers; ignore duplicates. */
    adopt(source, label) {
        const definitions = typeof source.getAll === "function" ? source.getAll() : [];
        if (!Array.isArray(definitions))
            return () => { };
        const disposers = [];
        for (const candidate of definitions) {
            const definition = candidate;
            if (typeof definition?.name !== "string")
                continue;
            if (this.definitions.has(definition.name))
                continue;
            try {
                disposers.push(this.register(definition));
            }
            catch {
                // A definition that fails validation keeps the including plugin alive.
            }
        }
        this.ctx.logger?.debug?.(label);
        return () => {
            for (const dispose of disposers.reverse())
                dispose();
        };
    }
    /** Live registrations in registration order. */
    list() {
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
    async call(name, args, exec) {
        const entry = this.definitions.get(name);
        if (entry === undefined) {
            throw new PluginError("TOOL_NOT_FOUND", `unknown tool "${name}"`);
        }
        if (exec.signal.aborted) {
            throw new PluginError("ABORTED", `tool "${name}" was cancelled before it ran`);
        }
        try {
            return normalizeOutcome(await entry.definition.execute(args, exec));
        }
        catch (error) {
            const failure = describeThrown(error);
            throw new PluginError(failure.code, failure.message, failure.reason);
        }
    }
}
/** The command registry a profile plugin writes to. */
export class CommandsService extends Service {
    definitions = new Map();
    onRegister;
    onDispose;
    constructor(ctx) {
        super(ctx, "commands");
    }
    /**
     * Register one command as an effect of the calling plugin instance.
     * @param definition - the command to register.
     * @returns the idempotent disposer removing it.
     */
    register(definition) {
        validateCommand(definition);
        const name = definition.name;
        if (this.definitions.has(name))
            throw new Error(`command "${name}" is already registered`);
        const plugin = this.ctx.fiber?.entry?.id ?? "unknown";
        const descriptor = {
            name,
            description: definition.description,
            ...(definition.input === undefined ? {} : { input: definition.input }),
            plugin,
        };
        return this.ctx.effect(() => {
            this.definitions.set(name, { definition, plugin });
            this.onRegister?.(descriptor);
            return () => {
                if (!this.definitions.delete(name))
                    return;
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
    registerFileReceiptResolver(_resolver) {
        return () => { };
    }
    list() {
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
    async execute(name, rawInput, invocationId, signal) {
        const entry = this.definitions.get(name);
        if (entry === undefined)
            throw new PluginError("COMMAND_NOT_FOUND", `unknown command "${name}"`);
        try {
            return await entry.definition.handler({ name, rawInput, invocationId, signal });
        }
        catch (error) {
            const failure = describeThrown(error);
            throw new PluginError(failure.code, failure.message, failure.reason);
        }
    }
}
/** The plugin-facing proxy to the Rust host. */
export class HostBridgeService extends Service {
    options;
    constructor(ctx, options) {
        super(ctx, "bridge");
        this.options = options;
    }
    /** Protocol revision both sides agreed on. */
    get protocolVersion() {
        return this.options.protocolVersion;
    }
    /** The booted profile. */
    get profile() {
        return this.options.profile;
    }
    /**
     * Call one method of a Rust-hosted service.
     * @param service - service name (`fs`, `shell`, `llm`, ...).
     * @param method - method name on that service.
     * @param args - positional arguments.
     * @returns the host's result.
     */
    callService(service, method, args = []) {
        return this.options.invoke(service, method, args);
    }
    /**
     * Publish an event to the Rust host.
     * @param name - event name.
     * @param payload - JSON-serializable payload.
     */
    emit(name, payload) {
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
export function createServiceProxy(service, invoke) {
    const reserved = new Set(["then", "toJSON", "inspect", "constructor", "valueOf", "toString"]);
    const target = { serviceName: service };
    return new Proxy(target, {
        get(_target, property) {
            if (typeof property !== "string")
                return undefined;
            if (property === "serviceName")
                return service;
            // Never resolve as a thenable or as a JSON value: the context proxy reads services.
            if (reserved.has(property))
                return undefined;
            return (...args) => invoke(service, property, args);
        },
    });
}
//# sourceMappingURL=services.js.map