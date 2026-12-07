#!/usr/bin/env node
/**
 * `dsh-plugin-host` - the Cordis sidecar of the Rust Harness host.
 *
 * Reads newline-delimited JSON-RPC 2.0 requests on stdin and writes responses
 * and notifications on stdout. Stdout carries protocol frames only; every
 * diagnostic goes to stderr, and an uncaught failure terminates the process so
 * the supervisor sees a crash instead of a wedged host.
 */
import { createInterface } from "node:readline";
import { RpcError, methodNotFound, notInitialized } from "./errors.js";
import { PluginHost, SERVER_NAME, SERVER_VERSION } from "./host.js";
import { installPlugin, uninstallPlugin, repairProfile, updatePlugin, listPackageVersions, readPackageVersionFacts, setBundleSelection, setPluginSelection, readBundleDocument, inspectInstallSpec, InstallError } from "./plugins.js";
import { ErrorCodes, PROTOCOL_VERSION, failure, isNotification, isRecord, isRequest, success, } from "./protocol.js";
const HOST_IDENTITY = `${SERVER_NAME}@${SERVER_VERSION}`;
const HOST_REQUEST_TIMEOUT_MS = 30_000;
function diagnostic(line) {
    process.stderr.write(`${line}\n`);
}
/** Project one package-operation failure onto a coded RPC frame, keeping the management code and failure kind. */
function packageFailure(code, error) {
    if (error instanceof InstallError) {
        return new RpcError(code, error.message, {
            code: error.code,
            kind: error.kind,
            exitCode: error.exitCode,
            output: error.output,
            truncated: error.truncated,
            pendingBuilds: error.pendingBuilds,
        });
    }
    return new RpcError(code, error instanceof Error ? error.message : String(error), {
        code: "operation-error",
        kind: null,
    });
}
/** Writes one frame and resolves when the stream accepted it. */
function writeLine(text) {
    return new Promise((resolve) => {
        if (process.stdout.write(`${text}\n`)) {
            resolve();
            return;
        }
        process.stdout.once("drain", () => { resolve(); });
    });
}
/** Reads `--home`, `--overlay`, and `--profile` from the host's own argv. */
function parseArgs(argv) {
    let home;
    const overlays = [];
    for (let index = 0; index < argv.length; index += 1) {
        const argument = argv[index];
        if (argument === "--home") {
            home = argv[index + 1];
            index += 1;
        }
        else if (argument === "--overlay") {
            const value = argv[index + 1];
            if (value !== undefined)
                overlays.push(value);
            index += 1;
        }
    }
    return { home, overlays };
}
/** Stdio transport plus the request dispatcher. */
class Sidecar {
    host;
    pending = new Map();
    nextHostRequestId = 1;
    stopping = false;
    constructor(home, overlays) {
        const transport = {
            notify: (method, params) => { void this.notify(method, params); },
            request: (method, params) => this.requestHost(method, params),
        };
        this.host = new PluginHost(transport, { home, overlays, diagnostic });
    }
    notify(method, params) {
        void writeLine(JSON.stringify({ jsonrpc: "2.0", method, params }));
    }
    requestHost(method, params) {
        const id = this.nextHostRequestId;
        this.nextHostRequestId += 1;
        return new Promise((resolve, reject) => {
            const timer = setTimeout(() => {
                this.pending.delete(id);
                reject(new RpcError(ErrorCodes.serviceFailed, `host did not answer ${method} within ${String(HOST_REQUEST_TIMEOUT_MS)}ms`));
            }, HOST_REQUEST_TIMEOUT_MS);
            timer.unref();
            this.pending.set(id, {
                resolve: (value) => { clearTimeout(timer); resolve(value); },
                reject: (error) => { clearTimeout(timer); reject(error); },
            });
            void writeLine(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
        });
    }
    /** Handle one response to a sidecar-initiated request. */
    settle(message) {
        const rawId = message["id"];
        if (typeof rawId !== "number")
            return;
        const pending = this.pending.get(rawId);
        if (pending === undefined)
            return;
        this.pending.delete(rawId);
        if (message["error"] !== undefined) {
            const error = message["error"];
            const text = isRecord(error) && typeof error["message"] === "string" ? error["message"] : "host request failed";
            pending.reject(new RpcError(ErrorCodes.serviceFailed, text));
            return;
        }
        pending.resolve(message["result"] === undefined ? null : message["result"]);
    }
    async dispatch(method, params) {
        switch (method) {
            case "initialize":
                return this.host.initialize(params);
            case "ping":
                return "pong";
            case "status": {
                if (!this.host.isInitialized)
                    throw notInitialized();
                return {
                    initialized: true,
                    protocolVersion: PROTOCOL_VERSION,
                    server: { name: SERVER_NAME, version: SERVER_VERSION },
                    tools: this.host.toolsList().length,
                    commands: this.host.inventory().commands.length,
                    plugins: this.host.currentPlugins().length,
                    watching: this.host.isWatching,
                };
            }
            case "tools/list":
                this.requireInitialized();
                return { tools: this.host.toolsList() };
            case "tools/call":
                this.requireInitialized();
                return this.host.callTool(params);
            case "commands/list":
                this.requireInitialized();
                return { commands: this.host.inventory().commands };
            case "commands/execute":
                this.requireInitialized();
                return this.host.executeCommand(params);
            case "events/subscribe":
                this.requireInitialized();
                return this.host.subscribe(this.listParam(params, "names"));
            case "events/unsubscribe":
                this.requireInitialized();
                return this.host.unsubscribe(this.listParam(params, "names"));
            case "events/emit":
                this.requireInitialized();
                return this.host.emitEvent(params);
            case "settings/describe":
                this.requireInitialized();
                return { namespaces: this.host.settings() };
            case "client/modules":
                this.requireInitialized();
                return { modules: this.host.clientModules() };
            case "client/release":
                this.requireInitialized();
                return this.host.clientRelease();
            case "client/graph":
                this.requireInitialized();
                return this.host.clientGraph();
            case "client/asset":
                this.requireInitialized();
                return this.host.clientAsset(params);
            case "index/injections":
                this.requireInitialized();
                return this.host.indexInjections();
            case "capabilities/list":
                this.requireInitialized();
                return this.host.capabilities();
            case "capabilities/skill": {
                this.requireInitialized();
                const name = isRecord(params) ? params["name"] : undefined;
                if (typeof name !== "string" || name === "") {
                    throw new RpcError(ErrorCodes.invalidParams, "capabilities/skill needs a name");
                }
                return this.host.skill(name);
            }
            case "remote/invoke":
                this.requireInitialized();
                return this.host.invokeRemote(params);
            case "remote/stream/open":
                this.requireInitialized();
                return this.host.openRemoteStream(params);
            case "remote/stream/cancel":
                this.requireInitialized();
                return this.host.cancelRemoteStream(params);
            case "plugins/list":
                this.requireInitialized();
                return { plugins: this.host.currentPlugins() };
            case "settings/update": {
                this.requireInitialized();
                const ns = isRecord(params) ? params["ns"] : undefined;
                const patch = isRecord(params) ? params["patch"] : undefined;
                if (typeof ns !== "string" || !isRecord(patch)) {
                    throw new RpcError(ErrorCodes.invalidParams, "settings/update needs ns and patch");
                }
                await this.host.updateSettings(ns, patch);
                const inventory = await this.host.reload();
                return { ok: true, ...inventory };
            }
            case "settings/replace": {
                this.requireInitialized();
                const ns = isRecord(params) ? params["ns"] : undefined;
                const section = isRecord(params) ? params["section"] : undefined;
                if (typeof ns !== "string" || !isRecord(section)) {
                    throw new RpcError(ErrorCodes.invalidParams, "settings/replace needs ns and section");
                }
                await this.host.updateSettings(ns, section, true);
                const inventory = await this.host.reload();
                return { ok: true, ...inventory };
            }
            case "profile/describe": {
                this.requireInitialized();
                const profile = this.host.profileInfo();
                if (profile === undefined)
                    throw notInitialized();
                return { profile };
            }
            case "plugins/reload":
                this.requireInitialized();
                return this.host.reload();
            case "plugins/install":
                this.requireInitialized();
                return this.install(params);
            case "plugins/uninstall":
                this.requireInitialized();
                return this.uninstall(params);
            case "plugins/update":
                this.requireInitialized();
                return this.update(params);
            case "plugins/versions":
                this.requireInitialized();
                return this.versions(params);
            case "plugins/version-facts":
                this.requireInitialized();
                return this.versionFacts(params);
            case "plugins/bundle-detail":
                this.requireInitialized();
                return readBundleDocument(this.profileDir(), params);
            case "plugins/inspect":
                this.requireInitialized();
                return inspectInstallSpec(this.profileDir(), params);
            case "plugins/set-bundle-enabled":
                this.requireInitialized();
                return this.setBundleEnabled(params);
            case "plugins/set-plugin-enabled":
                this.requireInitialized();
                return this.setPluginEnabled(params);
            case "plugins/repair":
                this.requireInitialized();
                return this.repair(params);
            default:
                throw methodNotFound(method);
        }
    }
    requireInitialized() {
        if (!this.host.isInitialized)
            throw notInitialized();
    }
    listParam(params, field) {
        if (!isRecord(params))
            throw new RpcError(ErrorCodes.invalidParams, `params.${field} is required`);
        return params[field];
    }
    profileDir() {
        const profile = this.host.profileInfo();
        if (profile === undefined)
            throw notInitialized();
        return profile.dir;
    }
    async install(params) {
        try {
            const result = await installPlugin(this.profileDir(), params);
            const inventory = await this.host.reload();
            return { ok: true, install: result, ...inventory };
        }
        catch (error) {
            throw packageFailure(ErrorCodes.installFailed, error);
        }
    }
    async uninstall(params) {
        try {
            const result = await uninstallPlugin(this.profileDir(), params);
            const inventory = await this.host.reload();
            return { ok: true, uninstall: result, ...inventory };
        }
        catch (error) {
            throw packageFailure(ErrorCodes.installFailed, error);
        }
    }
    async setPluginEnabled(params) {
        try {
            const change = setPluginSelection(this.profileDir(), params);
            const inventory = await this.host.reload();
            return { ok: true, change, ...inventory };
        }
        catch (error) {
            throw packageFailure(ErrorCodes.installFailed, error);
        }
    }
    async setBundleEnabled(params) {
        try {
            const change = setBundleSelection(this.profileDir(), params);
            const inventory = await this.host.reload();
            return { ok: true, change, ...inventory };
        }
        catch (error) {
            throw packageFailure(ErrorCodes.installFailed, error);
        }
    }
    async versions(params) {
        try {
            return await listPackageVersions(this.profileDir(), params);
        }
        catch (error) {
            throw packageFailure(ErrorCodes.installFailed, error);
        }
    }
    async versionFacts(params) {
        try {
            return await readPackageVersionFacts(this.profileDir(), params);
        }
        catch (error) {
            throw packageFailure(ErrorCodes.installFailed, error);
        }
    }
    async update(params) {
        try {
            const result = await updatePlugin(this.profileDir(), params);
            const inventory = await this.host.reload();
            return { ok: true, update: result, ...inventory };
        }
        catch (error) {
            throw packageFailure(ErrorCodes.installFailed, error);
        }
    }
    async repair(params) {
        try {
            const result = await repairProfile(this.profileDir(), params);
            const inventory = await this.host.reload();
            return { ok: true, repair: result, ...inventory };
        }
        catch (error) {
            throw packageFailure(ErrorCodes.repairFailed, error);
        }
    }
    async respond(request) {
        try {
            const result = await this.dispatch(request.method, request.params);
            return success(request.id, result);
        }
        catch (error) {
            if (error instanceof RpcError) {
                return failure(request.id, error.code, error.message, error.data);
            }
            const message = error instanceof Error ? error.message : String(error);
            diagnostic(`dsh-plugin-host: ${request.method} failed: ${error instanceof Error ? (error.stack ?? message) : message}`);
            return failure(request.id, ErrorCodes.internalError, message);
        }
    }
    /** Stop serving: dispose the tree, answer, then leave. */
    async shutdown(request) {
        this.stopping = true;
        let disposed = 0;
        const plugins = this.host.currentPlugins();
        try {
            disposed = await this.host.dispose();
        }
        catch (error) {
            diagnostic(`dsh-plugin-host: disposal failed: ${String(error)}`);
        }
        return success(request, { ok: true, disposed, plugins });
    }
    async run() {
        const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
        let queue = Promise.resolve();
        lines.on("line", (line) => {
            const trimmed = line.trim();
            if (trimmed === "")
                return;
            let parsed;
            try {
                parsed = JSON.parse(trimmed);
            }
            catch (error) {
                void writeLine(JSON.stringify(failure(null, ErrorCodes.parseError, "invalid JSON", String(error))));
                return;
            }
            if (isRequest(parsed)) {
                queue = queue.then(async () => {
                    if (this.stopping)
                        return;
                    if (parsed.method === "shutdown") {
                        const response = await this.shutdown(parsed.id);
                        await writeLine(JSON.stringify(response));
                        lines.close();
                        process.exit(0);
                        return;
                    }
                    const response = await this.respond(parsed);
                    await writeLine(JSON.stringify(response));
                });
                return;
            }
            if (isNotification(parsed)) {
                if (parsed.method === "exit") {
                    this.stopping = true;
                    void this.host.dispose().finally(() => { process.exit(0); });
                }
                return;
            }
            if (isRecord(parsed) && parsed["jsonrpc"] === "2.0" && parsed["method"] === undefined) {
                this.settle(parsed);
                return;
            }
            void writeLine(JSON.stringify(failure(null, ErrorCodes.invalidRequest, "expected JSON-RPC 2.0 request or notification")));
        });
        lines.on("close", () => {
            if (this.stopping)
                return;
            this.stopping = true;
            void this.host.dispose().finally(() => { process.exit(0); });
        });
        process.on("uncaughtException", (error) => {
            diagnostic(`dsh-plugin-host: uncaught exception: ${error.stack ?? error.message}`);
            process.exit(70);
        });
        process.on("unhandledRejection", (reason) => {
            diagnostic(`dsh-plugin-host: unhandled rejection: ${String(reason)}`);
            process.exit(70);
        });
        diagnostic(`dsh-plugin-host: ${HOST_IDENTITY} listening on stdio`);
    }
}
async function main() {
    const args = parseArgs(process.argv.slice(2));
    const home = args.home ?? process.env["DSH_HOME"] ?? "";
    if (home === "") {
        diagnostic("dsh-plugin-host: no --home argument and no DSH_HOME; initialize must name an explicit profile directory");
    }
    const sidecar = new Sidecar(home, args.overlays);
    await sidecar.run();
}
void main();
//# sourceMappingURL=index.js.map