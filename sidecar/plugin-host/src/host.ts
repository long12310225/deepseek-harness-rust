/**
 * The Cordis host: boots one profile's plugin tree over the published Loader
 * and exposes its plugin surface as protocol inventory.
 *
 * Composition is delegated to {@link composeProfile}; mounting is delegated to
 * the Loader's builtin `cordis:include` tree, so entry ids, `name` resolution,
 * `config` validation, `inject` waiting, and disposal are the framework's, not
 * a reimplementation.
 */
import { randomUUID } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { Context, FiberState } from "@deepseek-ai/cordis";
import Loader, { type Entry } from "@deepseek-ai/cordis-plugin-loader";
import Include from "@deepseek-ai/cordis-plugin-include";
import { RpcError } from "./errors.js";
import {
  CONFIG_RELOAD_EVENT,
  ProfileWatcher,
  parseWatchSettings,
  type WatchInputs,
  type WatchSettings,
} from "./hot-reload.js";
import {
  ErrorCodes,
  PROTOCOL_VERSION,
  type ClientModuleRow,
  type CommandDescriptor,
  type IndexInjection,
  type InitializeResult,
  type PluginRow,
  type ProfileInfo,
  type SettingsNamespace,
  type ToolDescriptor,
} from "./protocol.js";
import { PROFILE_PATCH_FILENAME, composeProfile, fingerprintProfile, type ComposedProfile, type ProfileRequest } from "./profile.js";
import { LOOPBACK_HOSTS, requestRejection } from "./connection.js";
import { WebServerService } from "./web-server.js";
import {
  CommandsService,
  HostBridgeService,
  PluginError,
  ToolsService,
  createServiceProxy,
  thrownPluginError,
} from "./services.js";

/** Protocol metadata reported by `initialize`. */
export const SERVER_NAME = "@dsh-rust/plugin-host";
export const SERVER_VERSION = "0.1.0";

declare module "@deepseek-ai/cordis" {
  interface Context {
    /** Rust-hosted service proxies, registered per initialize request. */
    [service: string]: any;
  }

  interface Events {
    /** Plugin-defined event names cross the wire untyped; Cordis dispatches by name. */
    [name: string]: (...args: any[]) => any;
  }
}

/** What the host needs from its transport. */
export interface HostTransport {
  /** Send one sidecar notification to the Rust host. */
  notify(
    method:
      | "event"
      | "tool/registered"
      | "tool/disposed"
      | "command/registered"
      | "command/disposed"
      | "settings/changed"
      | "plugin/failed"
      | "plugins/changed"
      | "remote/stream",
    params: unknown,
  ): void;
  /** Send one request to the Rust host and await its answer. */
  request(method: "service/invoke", params: unknown): Promise<unknown>;
}

/** Options the transport hands the host before `initialize`. */
export interface HostOptions {
  /** Harness home used when the caller names no explicit profile directory. */
  home: string;
  /** Absolute overlay patch files from the launch command line. */
  overlays: readonly string[];
  /** Diagnostics sink (stderr). */
  diagnostic(line: string): void;
}

/** Inventory snapshots returned by `initialize`, `plugins/reload`, and install. */
export interface Inventory {
  tools: ToolDescriptor[];
  commands: CommandDescriptor[];
  settings: SettingsNamespace[];
  clientModules: ClientModuleRow[];
  plugins: PluginRow[];
  diagnostics: string[];
}

const STATE_NAMES: Record<number, PluginRow["state"]> = {
  [FiberState.PENDING]: "pending",
  [FiberState.LOADING]: "loading",
  [FiberState.ACTIVE]: "active",
  [FiberState.FAILED]: "failed",
  [FiberState.DISPOSED]: "disposed",
  [FiberState.UNLOADING]: "unloading",
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function readString(value: unknown, field: string): string {
  if (typeof value !== "string") throw new RpcError(ErrorCodes.invalidParams, `${field} must be a string`);
  return value;
}

/** Parse the initialize params into a profile request, service list, and watch settings. */
export function parseInitializeParams(params: unknown): {
  protocolVersion: number;
  profile: ProfileRequest;
  services: string[];
  overlays: string[];
  watch: WatchSettings;
} {
  if (!isRecord(params)) throw new RpcError(ErrorCodes.invalidParams, "initialize params must be an object");
  const protocolVersion = params["protocolVersion"];
  if (typeof protocolVersion !== "number") {
    throw new RpcError(ErrorCodes.invalidParams, "initialize params.protocolVersion must be a number");
  }
  if (protocolVersion !== PROTOCOL_VERSION) {
    throw new RpcError(
      ErrorCodes.invalidParams,
      `unsupported protocolVersion ${String(protocolVersion)}; this host speaks ${String(PROTOCOL_VERSION)}`,
      { supported: PROTOCOL_VERSION, requested: protocolVersion },
    );
  }
  const profile = params["profile"];
  if (!isRecord(profile)) throw new RpcError(ErrorCodes.invalidParams, "initialize params.profile must be an object");
  const name = readString(profile["name"], "profile.name");
  const dir = profile["dir"] === undefined || profile["dir"] === null ? undefined : readString(profile["dir"], "profile.dir");
  const home = profile["home"] === undefined || profile["home"] === null ? undefined : readString(profile["home"], "profile.home");
  const overlays = stringList(profile["overlays"], "profile.overlays");
  const services = stringList(params["services"], "initialize params.services");
  let watch: WatchSettings;
  try {
    watch = parseWatchSettings(params["watch"]);
  } catch (error) {
    throw new RpcError(ErrorCodes.invalidParams, error instanceof Error ? error.message : String(error));
  }
  return {
    protocolVersion,
    profile: { name, home: home ?? "", ...(dir === undefined ? {} : { dir }), overlays },
    services,
    overlays,
    watch,
  };
}

function stringList(value: unknown, field: string): string[] {
  if (value === undefined || value === null) return [];
  if (!Array.isArray(value) || !value.every(item => typeof item === "string")) {
    throw new RpcError(ErrorCodes.invalidParams, `${field} must be a list of strings`);
  }
  return value as string[];
}

/** One booted profile tree. */
export class PluginHost {
  private readonly transport: HostTransport;
  private readonly options: HostOptions;
  private ctx: Context | undefined;
  private web: WebServerService | undefined;
  private loader: Loader | undefined;
  private includeEntry: Entry | undefined;
  private tools: ToolsService | undefined;
  private commands: CommandsService | undefined;
  private composed: ComposedProfile | undefined;
  private profileRequest: ProfileRequest | undefined;
  private watchSettings: WatchSettings | undefined;
  private watcher: ProfileWatcher | undefined;
  private initialized = false;
  private disposed = false;
  private disposedEntries = 0;
  private readonly subscriptions = new Map<string, () => void>();
  private readonly remoteStreams = new Map<string, AbortController>();
  private readonly revisions = new Map<string, number>();
  private readonly diagnostics: string[] = [];
  private readonly reportedFailures = new Set<string>();
  /** One reload at a time: a package operation and a watcher event can both ask. */
  private reloading: Promise<unknown> = Promise.resolve();

  constructor(transport: HostTransport, options: HostOptions) {
    this.transport = transport;
    this.options = options;
  }

  /** Whether the tree is mounted and serving. */
  get isInitialized(): boolean {
    return this.initialized;
  }

  /** Whether the hot-reload watcher is armed. */
  get isWatching(): boolean {
    return this.watcher?.active ?? false;
  }

  /** Composition facts for the booted profile. */
  profileInfo(): ProfileInfo | undefined {
    return this.composed?.info;
  }

  /** Boot one profile tree and return its inventory. */
  async initialize(params: unknown): Promise<InitializeResult> {
    if (this.initialized) {
      throw new RpcError(ErrorCodes.alreadyInitialized, "the plugin host is already initialized");
    }
    const parsed = parseInitializeParams(params);
    this.profileRequest = {
      ...parsed.profile,
      home: parsed.profile.home === "" ? this.options.home : parsed.profile.home,
      overlays: [...this.options.overlays, ...parsed.overlays],
    };
    this.watchSettings = parsed.watch;
    const composed = this.compose();
    const ctx = new Context();
    ctx.baseUrl = pathToFileURL(dirname(composed.info.rootConfig)).href + "/";
    // The oracle provides path helpers as functions: profile configs interpolate
    // `!!js dshHomePath('sessions')` and `!!js dshPath('cache', ...)`, so a
    // plain string here breaks storage, session persistence, office-kit, and the
    // native tool registry at load.
    const home = this.profileRequest.home;
    ctx.provide("dshHomePath", (...segments: string[]) => join(home, ...segments));
    ctx.provide(
      "dshPath",
      (location: string | { category: string; dshHome?: string }, ...segments: string[]) => {
        const category = typeof location === "string" ? location : location.category;
        const base = typeof location === "string" ? home : (location.dshHome ?? home);
        return join(base, category, ...segments);
      },
    );
    // Plugins (the third-party market in particular) mount Node HTTP handlers
    // through the Cordis `webServer` service. The Rust host owns the browser
    // listener and proxies plugin prefixes to this loopback route table.
    const web = new WebServerService(ctx);
    await web.start();
    this.web = web;
    ctx.provide("webServer", web);
    // Plugins such as the market read the Host's own request gate from the
    // `connection` service. The Rust host already authenticated the browser
    // request before proxying it to this loopback server, so admit local
    // requests and publish loopback authorities for the market's same-origin
    // fence. Without this the gate answers 503 for every plugin route.
    const trustedHosts = [...LOOPBACK_HOSTS];
    ctx.provide("connection", {
      trustedHosts,
      admit: (_facts: unknown) => ({ peer: { kind: "browser", label: "dsh-rust" } }),
      requestRejection: (facts: unknown) =>
        requestRejection(facts as { headers?: Record<string, string | string[] | undefined> }, trustedHosts),
      fetch: {
        register: (route: {
          path: string;
          kind?: string;
          methods?: string[];
          requestBody?: string;
          fetch: (request: Request) => Response | Promise<Response>;
        }) => web.register({
          kind: route.kind ?? "exact",
          path: route.path,
          handler: async (request, response) => {
            if (
              route.methods !== undefined
              && !route.methods.includes(request.method ?? "GET")
            ) {
              response.writeHead(405, { "content-type": "application/json; charset=utf-8" });
              response.end(JSON.stringify({ error: "method not allowed" }));
              return;
            }
            const headers = new Headers();
            for (const [name, value] of Object.entries(request.headers)) {
              if (value !== undefined) {
                headers.set(name, Array.isArray(value) ? value.join(",") : value);
              }
            }
            let body: Buffer | undefined;
            if (request.method !== "GET" && request.method !== "HEAD") {
              const chunks: Buffer[] = [];
              for await (const chunk of request) {
                chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
              }
              body = Buffer.concat(chunks);
            }
            const webRequest = new Request(
              new URL(request.url ?? "/", `http://${request.headers.host ?? "127.0.0.1"}`),
              {
                method: request.method ?? "GET",
                headers,
                ...(body === undefined ? {} : { body }),
              },
            );
            const webResponse = await route.fetch(webRequest);
            const responseHeaders: Record<string, string> = {};
            webResponse.headers.forEach((value, name) => {
              responseHeaders[name] = value;
            });
            const responseBody = Buffer.from(await webResponse.arrayBuffer());
            response.writeHead(webResponse.status, responseHeaders);
            response.end(responseBody);
          },
        }),
      },
    });
    ctx.provide("connection.authentication", {});
    // Launcher-owned profile locations. Official plugins such as
    // `@deepseek-ai/dsh-settings` and the browser CDP provider only mount when
    // `profileContext` is present, so the sidecar must publish the same facts
    // the oracle launcher does.
    const profileDir = composed.info.dir;
    const installAnchor = [
      join(profileDir, "node_modules", "@deepseek-ai", "dsh", "package.json"),
      join(profileDir, "node_modules", "@deepseek-ai", "dsh-web-app", "package.json"),
      join(profileDir, "package.json"),
    ].find((candidate) => existsSync(candidate)) ?? join(profileDir, "package.json");
    ctx.provide("profileContext", {
      name: this.profileRequest.name,
      dir: profileDir,
      patchPath: join(profileDir, PROFILE_PATCH_FILENAME),
      installAnchor,
      cwd: process.cwd(),
      home,
      startedBundles: [...composed.info.bundles],
      overlayPaths: (this.profileRequest.overlays ?? []).map((overlay) => resolve(overlay)),
      telemetryDisabledEnv: process.env.DSH_TELEMETRY_DISABLED,
    });
    await ctx.plugin(Loader);
    const loader = ctx.get("loader");
    if (loader === undefined) throw new RpcError(ErrorCodes.pluginLoadFailed, "Cordis Loader did not install");
    this.ctx = ctx;
    this.loader = loader;
    loader.builtins["include"] = Include;
    this.installShims(ctx, parsed.services);
    const includeConfig: Include.Config = {
      path: pathToFileURL(composed.info.rootConfig).href,
      ...(composed.patches.length > 0 ? { patches: composed.patches } : {}),
    };
    // The published `create` signature omits `id`, but the implementation keeps an
    // explicit one (`ensureId`). The bootstrap include's id is pinned because it
    // appears in Loader failure chains and startup diagnostics.
    const rootInclude: unknown = { id: "include", name: "cordis:include", config: includeConfig };
    const includeId = await loader.create(rootInclude as Omit<import("@deepseek-ai/cordis-plugin-loader").EntryOptions, "id">);
    this.includeEntry = loader.resolve(includeId);
    await loader.await();
    this.initialized = true;
    await this.startWatching();
    const inventory = this.inventory();
    return {
      protocolVersion: PROTOCOL_VERSION,
      server: { name: SERVER_NAME, version: SERVER_VERSION },
      profile: composed.info,
      capabilities: {
        services: true,
        events: true,
        tools: true,
        commands: true,
        settings: true,
        clientModules: true,
        install: true,
        repair: true,
        watch: this.isWatching,
        hotModules: false,
      },
      webHost: this.web?.host ?? "127.0.0.1",
      webPort: this.web?.port ?? 0,
      ...inventory,
      indexInjections: this.indexInjections(),
    };
  }

  /** Arm the profile watcher, or explain why it stays off. */
  private async startWatching(): Promise<void> {
    const settings = this.watchSettings;
    if (settings === undefined || !settings.enabled) {
      this.diagnostic("dsh-plugin-host: hot reload is disabled by the initialize request");
      return;
    }
    if (settings.modules) {
      // RULES: do not silently drop a capability - say what a plugin edit does here.
      this.diagnostic(
        "dsh-plugin-host: module hot replacement is unavailable: Node's internal ESM loader (--expose-internals) is absent, "
          + "so a changed plugin entry point reports hmr/change and applies after a restart",
      );
      this.diagnostic("restart required: module-comparison");
    }
    const watcher = new ProfileWatcher(this, settings);
    try {
      await watcher.start();
    } catch (error) {
      throw new RpcError(
        ErrorCodes.pluginLoadFailed,
        error instanceof Error ? error.message : String(error),
        { profile: this.profileRequest?.name ?? "" },
      );
    }
    this.watcher = watcher;
  }

  /** Configuration paths of the current composition. */
  watchInputs(): WatchInputs {
    const composed = this.composed;
    const request = this.profileRequest;
    if (composed === undefined || request === undefined) {
      throw new RpcError(ErrorCodes.notInitialized, "no profile was requested");
    }
    return {
      dir: composed.info.dir,
      rootConfig: composed.rootConfig,
      manifest: join(composed.info.dir, "package.json"),
      patchFiles: [
        join(composed.info.dir, PROFILE_PATCH_FILENAME),
        ...(request.home === "" ? [] : [join(request.home, PROFILE_PATCH_FILENAME)]),
        ...(request.overlays ?? []).map(overlay => resolve(overlay)),
      ],
    };
  }

  /** Fingerprint of the composition inputs as they are on disk now. */
  currentFingerprint(): string {
    const composed = this.composed;
    if (composed === undefined) throw new RpcError(ErrorCodes.notInitialized, "no profile was composed");
    return fingerprintProfile(composed.info.dir, composed.files);
  }

  /** Fingerprint of the composition inputs the mounted tree was composed from. */
  composedFingerprint(): string | undefined {
    return this.composed?.fingerprint;
  }

  /** Report a contained reload failure the way the oracle logs one. */
  reportWatchFailure(file: string, reason: unknown): void {
    if (this.disposed) return;
    const message = reason instanceof Error ? reason.message : String(reason);
    this.transport.notify("plugin/failed", {
      id: this.layerLabel(file),
      name: file,
      phase: "reload",
      message,
      state: "failed",
    });
  }

  private layerLabel(file: string): string {
    const target = resolve(file);
    for (const layer of this.composed?.info.layers ?? []) {
      if (resolve(layer.file) === target) return layer.label;
    }
    return "config";
  }

  private compose(): ComposedProfile {
    if (this.profileRequest === undefined) throw new RpcError(ErrorCodes.notInitialized, "no profile was requested");
    try {
      const composed = composeProfile(this.profileRequest);
      this.composed = composed;
      for (const skipped of composed.info.skippedBundles) {
        this.diagnostic(`dsh-plugin-host: skipping bundle ${JSON.stringify(skipped.packageName)}: ${skipped.reason}`);
      }
      return composed;
    } catch (error) {
      throw new RpcError(
        ErrorCodes.profileUnavailable,
        error instanceof Error ? error.message : String(error),
        { profile: this.profileRequest.name },
      );
    }
  }

  private installShims(ctx: Context, services: readonly string[]): void {
    const tools = new ToolsService(ctx);
    const commands = new CommandsService(ctx);
    tools.onRegister = (descriptor) => { this.transport.notify("tool/registered", { tool: descriptor }); };
    tools.onDispose = (name) => { this.transport.notify("tool/disposed", { name }); };
    commands.onRegister = (descriptor) => { this.transport.notify("command/registered", { command: descriptor }); };
    commands.onDispose = (name) => { this.transport.notify("command/disposed", { name }); };
    this.tools = tools;
    this.commands = commands;
    const invoke = (service: string, method: string, args: unknown[]): Promise<unknown> =>
      this.transport.request("service/invoke", { service, method, args });
    // Constructed for its registration side effect: the `bridge` service.
    new HostBridgeService(ctx, {
      protocolVersion: PROTOCOL_VERSION,
      profile: { name: this.profileRequest?.name ?? "", dir: this.composed?.info.dir ?? "" },
      invoke,
      emit: (name, payload) => { this.forwardEvent(name, payload); },
    });
    for (const service of services) {
      ctx.provide(service, createServiceProxy(service, invoke));
    }
  }

  /** Record and print one diagnostic line. */
  diagnostic(line: string): void {
    this.diagnostics.push(line);
    this.options.diagnostic(line);
  }

  /** Publish one event to the Rust host. */
  forwardEvent(name: string, payload: unknown): void {
    this.transport.notify("event", { name, payload, at: Date.now() });
  }

  /** Loader entries as protocol rows, inactive rows first. */
  plugins(): PluginRow[] {
    const loader = this.loader;
    if (loader === undefined) return [];
    const rows: PluginRow[] = [];
    for (const entry of loader.entries()) rows.push(this.pluginRow(entry));
    rows.sort((left, right) => Number(left.state === "active") - Number(right.state === "active"));
    return rows;
  }

  private pluginRow(entry: Entry): PluginRow {
    let state: PluginRow["state"];
    try {
      state = entry.disabled ? "disabled" : entry.fiber === undefined ? "failed" : (STATE_NAMES[entry.fiber.state] ?? "failed");
    } catch {
      // A `!!js` disabled expression that threw is a load failure.
      state = "failed";
    }
    const fiber = entry.fiber;
    const missing = state === "pending" && fiber !== undefined
      ? Object.keys(fiber.inject).filter(name => fiber.ctx.get(name) === undefined)
      : [];
    // Cordis keeps the contained failure on the private fiber; surface it so a
    // failed row explains itself instead of only naming the plugin.
    const failure = fiber === undefined
      ? undefined
      : (fiber as unknown as { _error?: unknown })._error;
    const error = state !== "failed" || failure === undefined
      ? undefined
      : failure instanceof Error ? failure.message : String(failure);
    return {
      id: entry.id,
      name: entry.options.name,
      state,
      source: entry.parent.tree.ctx.baseUrl ?? "unknown",
      missing,
      ...(error === undefined ? {} : { error }),
    };
  }

  /**
   * Merge one settings patch into a plugin entry's config and persist it
   * through the Loader.
   *
   * @param ns - Settings namespace, which is the Loader entry id.
   * @param patch - Partial config values to merge.
   */
  async updateSettings(ns: string, patch: Record<string, unknown>, replace = false): Promise<void> {
    const loader = this.loader;
    if (loader === undefined) throw new RpcError(ErrorCodes.pluginLoadFailed, "Cordis Loader did not install");
    const entry = [...loader.entries()].find(candidate => candidate.id === ns);
    if (entry === undefined) {
      throw new RpcError(ErrorCodes.invalidParams, `no plugin entry owns settings namespace ${ns}`);
    }
    const current = plainJson(entry.fiber?.effectiveConfig ?? {});
    const merged = replace ? patch : mergeConfig(current, patch);
    await entry.update({ config: merged });
  }

  /** Settings namespaces contributed by active entries' Config schemas. */
  settings(): SettingsNamespace[] {
    const loader = this.loader;
    if (loader === undefined) return [];
    const namespaces: SettingsNamespace[] = [];
    for (const entry of loader.entries()) {
      const fiber = entry.fiber;
      if (fiber === undefined || fiber.state !== FiberState.ACTIVE) continue;
      const schema = fiber.runtime?.Config;
      if (schema === undefined) continue;
      const toJSON = (schema as { toJSON?: unknown }).toJSON;
      if (typeof toJSON !== "function") continue;
      let json: unknown;
      try {
        json = (toJSON as () => unknown).call(schema);
      } catch {
        continue;
      }
      namespaces.push({
        ns: entry.id,
        schema: json,
        value: plainJson(fiber.effectiveConfig),
        applies: "live",
        revision: this.revisions.get(entry.id) ?? 0,
      });
    }
    return namespaces;
  }

  /**
   * Structured index rows the active plugins contribute.
   *
   * The Rust host owns the browser-facing index, so the sidecar collects the
   * same `webserver/index-inject` table the oracle's web server would render.
   */
  indexInjections(): IndexInjection[] {
    const table: IndexInjection[] = [];
    // The Rust host serves the owner page; listeners such as
    // `api-remote-access` read `peer.principal`, so name the owner explicitly.
    this.ctx?.emit("webserver/index-inject", table, { principal: { kind: "owner" } });
    return table;
  }

  /**
   * Dispatch one unary Remote method through the sidecar's Typert gateway.
   *
   * The Rust host owns the browser transport; this bridge lets a plugin's Host
   * half serve namespaces the Rust gateway does not implement itself.
   */
  /**
   * Agent-facing capabilities the loaded plugins registered: skill summaries
   * from `ctx.skills` and the required runtime context assembled by
   * `ctx.systemPrompt` (for example a CLI account's absolute executable).
   */
  async capabilities(): Promise<{ skills: unknown[]; runtimeContext: string }> {
    const ctx = this.ctx;
    if (ctx === undefined) return { skills: [], runtimeContext: "" };
    let skills: unknown[] = [];
    const registry = ctx.get("skills") as
      | { list?: (options: Record<string, unknown>) => Promise<unknown[]> }
      | undefined;
    if (registry?.list !== undefined) {
      try {
        skills = await registry.list({});
      } catch {
        skills = [];
      }
    }
    let runtimeContext = "";
    const prompt = ctx.get("systemPrompt") as
      | { assemble?: (context: Record<string, unknown>) => Promise<{ contexts?: { text?: string }[] }> }
      | undefined;
    if (prompt?.assemble !== undefined) {
      try {
        const assembly = await prompt.assemble({});
        runtimeContext = (assembly.contexts ?? [])
          .map((context) => context.text ?? "")
          .filter((text) => text.trim() !== "")
          .join("\n\n");
      } catch {
        runtimeContext = "";
      }
    }
    return { skills, runtimeContext };
  }

  /** One complete skill body by name, or `null` when no provider owns it. */
  async skill(name: string): Promise<unknown> {
    const ctx = this.ctx;
    if (ctx === undefined) return null;
    const registry = ctx.get("skills") as
      | { get?: (name: string, options: Record<string, unknown>) => Promise<unknown> }
      | undefined;
    if (registry?.get === undefined) return null;
    return registry.get(name, {});
  }

  async invokeRemote(params: unknown): Promise<unknown> {
    const namespace = isRecord(params) ? params["namespace"] : undefined;
    const method = isRecord(params) ? params["method"] : undefined;
    const args = isRecord(params) ? params["args"] : undefined;
    if (typeof namespace !== "string" || typeof method !== "string" || !isRecord(args)) {
      throw new RpcError(ErrorCodes.invalidParams, "remote/invoke needs namespace, method, and args");
    }
    const gateway = this.ctx?.get("typertGateway") as
      | { invoke?: (request: unknown) => Promise<unknown> }
      | undefined;
    if (gateway?.invoke === undefined) {
      throw new RpcError(ErrorCodes.serviceFailed, "typertGateway is unavailable");
    }
    const controller = new AbortController();
    try {
      return await gateway.invoke({
        namespace,
        method,
        args,
        peer: this.ownerPeer(controller),
        signal: controller.signal,
      });
    } finally {
      controller.abort();
    }
  }

  /**
   * Open one streaming Remote method and forward its values as notifications.
   *
   * The Rust stream mux supplies the stream id; each value is relayed as a
   * `remote/stream` frame until the iterable ends, fails, or is cancelled.
   */
  openRemoteStream(params: unknown): { ok: true } {
    const streamId = isRecord(params) ? params["streamId"] : undefined;
    const namespace = isRecord(params) ? params["namespace"] : undefined;
    const method = isRecord(params) ? params["method"] : undefined;
    const args = isRecord(params) ? params["args"] : undefined;
    if (
      typeof streamId !== "string"
      || typeof namespace !== "string"
      || typeof method !== "string"
      || !isRecord(args)
    ) {
      throw new RpcError(
        ErrorCodes.invalidParams,
        "remote/stream/open needs streamId, namespace, method, and args",
      );
    }
    const gateway = this.ctx?.get("typertGateway") as
      | { stream?: (request: unknown) => Promise<AsyncIterable<unknown>> }
      | undefined;
    const streamer = gateway?.stream?.bind(gateway);
    if (streamer === undefined) {
      throw new RpcError(ErrorCodes.serviceFailed, "typertGateway is unavailable");
    }
    this.remoteStreams.get(streamId)?.abort();
    const controller = new AbortController();
    this.remoteStreams.set(streamId, controller);
    const request = {
      namespace,
      method,
      args,
      peer: this.ownerPeer(controller),
      signal: controller.signal,
    };
    void this.pumpRemoteStream({ stream: streamer }, streamId, request, controller);
    return { ok: true };
  }

  /** Stop one stream opened with {@link openRemoteStream}. */
  cancelRemoteStream(params: unknown): { ok: true } {
    const streamId = isRecord(params) ? params["streamId"] : undefined;
    if (typeof streamId !== "string") {
      throw new RpcError(ErrorCodes.invalidParams, "remote/stream/cancel needs streamId");
    }
    const controller = this.remoteStreams.get(streamId);
    if (controller !== undefined) {
      this.remoteStreams.delete(streamId);
      controller.abort();
    }
    return { ok: true };
  }

  private ownerPeer(controller: AbortController): {
    id: string;
    ctx: Context | undefined;
    principal: { kind: "owner" };
    signal: AbortSignal;
    interactions: "answer";
    dispose: () => Promise<void>;
  } {
    return {
      id: randomUUID(),
      ctx: this.ctx,
      principal: { kind: "owner" as const },
      signal: controller.signal,
      interactions: "answer" as const,
      dispose: async (): Promise<void> => {},
    };
  }

  private async pumpRemoteStream(
    gateway: { stream: (request: unknown) => Promise<AsyncIterable<unknown>> },
    streamId: string,
    request: unknown,
    controller: AbortController,
  ): Promise<void> {
    try {
      const stream = await gateway.stream(request);
      for await (const value of stream) {
        if (controller.signal.aborted) break;
        this.transport.notify("remote/stream", { streamId, value });
      }
      if (!controller.signal.aborted) {
        this.transport.notify("remote/stream", { streamId, done: true });
      }
    } catch (error) {
      if (!controller.signal.aborted) {
        const record = isRecord(error) ? error : {};
        this.transport.notify("remote/stream", {
          streamId,
          error: {
            code: typeof record["code"] === "string" ? record["code"] : "gateway/internal",
            message: error instanceof Error ? error.message : String(error),
            details: isRecord(record["details"]) ? record["details"] : {},
          },
        });
      }
    } finally {
      if (this.remoteStreams.get(streamId) === controller) {
        this.remoteStreams.delete(streamId);
      }
      controller.abort();
    }
  }

  /** The official client build release published by the client-modules service. */
  clientRelease(): unknown {
    const service = this.ctx?.get("clientModules") as
      | { graph?: () => { release?: unknown } }
      | undefined;
    return service?.graph?.().release ?? null;
  }

  /** The official client-modules boot graph (entries, batches, release). */
  clientGraph(): unknown {
    const service = this.ctx?.get("clientModules") as
      | { graph?: () => unknown }
      | undefined;
    return service?.graph?.() ?? null;
  }

  /**
   * Answer one `/plugins` request through the official client-modules service.
   *
   * This is the route that carries combo batches, package-local chunks, and the
   * shared rolldown runtime chunk that the raw package files do not contain.
   */
  async clientAsset(params: unknown): Promise<unknown> {
    const service = this.ctx?.get("clientModules") as
      | {
          bundleResource?: (
            method: string | undefined,
            url: string,
            ifNoneMatch: string | undefined,
          ) => Promise<{
            status: number;
            headers?: Record<string, string>;
            body?: Buffer | string | AsyncIterable<Uint8Array | string>;
          }>;
        }
      | undefined;
    if (service?.bundleResource === undefined) {
      throw new RpcError(ErrorCodes.serviceFailed, "clientModules asset route is unavailable");
    }
    const method = isRecord(params) && typeof params["method"] === "string" ? params["method"] : "GET";
    const url = isRecord(params) && typeof params["url"] === "string" ? params["url"] : "";
    const ifNoneMatch =
      isRecord(params) && typeof params["ifNoneMatch"] === "string"
        ? params["ifNoneMatch"]
        : undefined;
    if (url.length === 0) {
      throw new RpcError(ErrorCodes.invalidParams, "client/asset needs a url");
    }
    let response = await service.bundleResource(method, url, ifNoneMatch);
    if (
      response.status === 404
      && url.includes("@deepseek-ai/dsh-client-modules/client.js")
    ) {
      const dir = this.composed?.info.dir;
      if (dir !== undefined) {
        const file = join(dir, "node_modules/@deepseek-ai/dsh-client-modules/lib/client.js");
        try {
          response = {
            status: 200,
            headers: {
              "content-type": "text/javascript; charset=utf-8",
              "cache-control": "public, max-age=31536000, immutable",
            },
            body: readFileSync(file),
          };
        } catch {
          // Fall through to the official 404 when the bootstrap file is absent.
        }
      }
    }
    let body: string | undefined;
    if (response.body !== undefined) {
      if (Buffer.isBuffer(response.body)) {
        body = response.body.toString("base64");
      } else if (typeof response.body === "string") {
        body = Buffer.from(response.body).toString("base64");
      } else {
        const chunks: Buffer[] = [];
        for await (const chunk of response.body) {
          chunks.push(typeof chunk === "string" ? Buffer.from(chunk) : Buffer.from(chunk));
        }
        body = Buffer.concat(chunks).toString("base64");
      }
    }
    return {
      status: response.status,
      headers: response.headers ?? {},
      ...(body === undefined ? {} : { body }),
    };
  }

  /** Client-module rows contributed by packages the active tree imports. */
  clientModules(): ClientModuleRow[] {
    const loader = this.loader;
    if (loader === undefined) return [];
    const rows: ClientModuleRow[] = [];
    for (const entry of loader.entries()) {
      const fiber = entry.fiber;
      if (fiber === undefined || fiber.state !== FiberState.ACTIVE) continue;
      const info = this.packageInfo(entry);
      if (info === undefined) continue;
      const { manifest, dir } = info;
      const dsh = manifest["dsh"];
      const client = isRecord(dsh) ? dsh["client"] : undefined;
      if (client === undefined) continue;
      if (!isRecord(client) || typeof client["platform"] !== "string") {
        this.diagnostic(`dsh-plugin-host: ${entry.id} declares an invalid dsh.client`);
        continue;
      }
      const exportsField = manifest["exports"];
      let bundle: string | undefined;
      if (isRecord(exportsField)) {
        const clientExport = exportsField["./client"];
        if (typeof clientExport === "string") bundle = clientExport;
        else if (isRecord(clientExport)) {
          const value = clientExport["import"] ?? clientExport["default"] ?? clientExport["require"];
          if (typeof value === "string") bundle = value;
        }
      }
      if (bundle === undefined) {
        this.diagnostic(`dsh-plugin-host: ${entry.id} declares no exports["./client"]`);
        continue;
      }
      const assetsExport = isRecord(exportsField) ? exportsField["./assets/*"] : undefined;
      let assets: string | undefined;
      if (typeof assetsExport === "string") {
        assets = resolve(dir, assetsExport.replace(/\*$/u, ""));
      } else if (isRecord(assetsExport)) {
        const value = assetsExport["import"] ?? assetsExport["default"] ?? assetsExport["require"];
        if (typeof value === "string") assets = resolve(dir, value.replace(/\*$/u, ""));
      }
      const isolationValue = (entry.options as unknown as Record<string, unknown>)[
        "__unstable_enable_client_isolation"
      ];
      const isolation =
        isolationValue === "script" ||
        isolationValue === "style" ||
        isolationValue === "scriptandstyle"
          ? isolationValue
          : undefined;
      rows.push({
        id: typeof manifest["name"] === "string" ? manifest["name"] : entry.options.name,
        entry: entry.id,
        platform: client["platform"],
        bundle: resolve(dir, bundle),
        ...(assets === undefined ? {} : { assets }),
        ...(isolation === undefined ? {} : { isolation }),
        inject: stringArray(client["inject"]),
        external: stringArray(client["external"]),
        immediately: client["immediately"] === true,
      });
    }
    return rows;
  }

  private packageInfo(entry: Entry): { manifest: Record<string, unknown>; dir: string } | undefined {
    const specifier = entry.options.name;
    const base = entry.parent.tree.ctx.baseUrl;
    let resolved: string | undefined;
    try {
      if (specifier.startsWith("cordis:")) return undefined;
      if (specifier.startsWith("file:")) resolved = fileURLToPath(specifier);
      else if (specifier.startsWith(".") || specifier.startsWith("/") || /^[a-zA-Z]:[\\/]/u.test(specifier)) {
        resolved = base === undefined ? specifier : fileURLToPath(new URL(specifier, base));
      } else if (this.composed !== undefined) {
        resolved = createRequire(join(this.composed.info.dir, "package.json")).resolve(specifier);
      }
    } catch {
      return undefined;
    }
    if (resolved === undefined) return undefined;
    let dir = dirname(resolved);
    while (true) {
      const manifestPath = join(dir, "package.json");
      if (existsSync(manifestPath)) {
        try {
          const parsed: unknown = JSON.parse(readFileSync(manifestPath, "utf8"));
          if (isRecord(parsed) && typeof parsed["name"] === "string") {
            return { manifest: parsed, dir };
          }
        } catch {
          return undefined;
        }
      }
      const parent = dirname(dir);
      if (parent === dir) return undefined;
      dir = parent;
    }
  }

  /** Complete inventory plus startup diagnostics. */
  inventory(): Inventory {
    const diagnostics = [...this.diagnostics];
    const plugins = this.plugins();
    for (const plugin of plugins) {
      if (plugin.state === "failed" && !this.reportedFailures.has(plugin.id)) {
        this.reportedFailures.add(plugin.id);
        const message = `${plugin.id}: ${plugin.name} failed to load${plugin.error === undefined ? "" : `: ${plugin.error}`}`;
        diagnostics.push(message);
        this.transport.notify("plugin/failed", {
          id: plugin.id,
          name: plugin.name,
          phase: "load",
          message,
          state: plugin.state,
        });
      }
    }
    for (const plugin of plugins) {
      if (plugin.state === "pending") {
        diagnostics.push(`${plugin.id}: ${plugin.name} is waiting for ${plugin.missing.join(", ")}`);
      }
    }
    return {
      tools: this.tools?.list() ?? [],
      commands: this.commands?.list() ?? [],
      settings: this.settings(),
      clientModules: this.clientModules(),
      plugins,
      diagnostics,
    };
  }

  /** Current tool descriptors. */
  toolsList(): ToolDescriptor[] {
    return this.tools?.list() ?? [];
  }

  /** Dispatch one tool call, mapping plugin failures onto the host taxonomy. */
  async callTool(params: unknown): Promise<unknown> {
    const tools = this.tools;
    if (tools === undefined) throw new RpcError(ErrorCodes.notInitialized, "no tool registry yet");
    if (!isRecord(params)) throw new RpcError(ErrorCodes.invalidParams, "tools/call params must be an object");
    const name = readString(params["name"], "tools/call name");
    const args = params["arguments"] ?? {};
    const callId = params["callId"] === undefined ? undefined : readString(params["callId"], "tools/call callId");
    const sessionId = params["sessionId"] === undefined ? undefined : readString(params["sessionId"], "tools/call sessionId");
    const agentId = params["agentId"] === undefined ? undefined : readString(params["agentId"], "tools/call agentId");
    const agent = sessionId === undefined || sessionId.length === 0
      ? undefined
      : {
        ...(agentId === undefined || agentId.length === 0 ? {} : { id: agentId }),
        session: { id: sessionId },
      };
    const timeoutMs = params["timeoutMs"] === undefined ? undefined : Number(params["timeoutMs"]);
    const controller = new AbortController();
    let timer: NodeJS.Timeout | undefined;
    if (timeoutMs !== undefined && Number.isFinite(timeoutMs) && timeoutMs > 0) {
      timer = setTimeout(() => { controller.abort(); }, timeoutMs);
      timer.unref();
    }
    try {
      const outcome = await tools.call(name, args, {
        callId,
        ...(sessionId === undefined ? {} : { sessionId }),
        ...(agent === undefined ? {} : { agent }),
        signal: controller.signal,
      });
      return {
        value: outcome.value,
        ...(outcome.content === undefined ? {} : { content: outcome.content }),
        ...(outcome.meta === undefined ? {} : { meta: outcome.meta }),
      };
    } catch (error) {
      const failure = error instanceof PluginError
        ? { code: error.code, message: error.message, ...(error.reason === undefined ? {} : { reason: error.reason }) }
        : thrownPluginError(error);
      const code = failure.code === "TOOL_NOT_FOUND" ? ErrorCodes.toolNotFound : ErrorCodes.toolFailed;
      throw new RpcError(code, failure.message, failure);
    } finally {
      if (timer !== undefined) clearTimeout(timer);
    }
  }

  /** Dispatch one command invocation. */
  async executeCommand(params: unknown): Promise<unknown> {
    const commands = this.commands;
    if (commands === undefined) throw new RpcError(ErrorCodes.notInitialized, "no command registry yet");
    if (!isRecord(params)) throw new RpcError(ErrorCodes.invalidParams, "commands/execute params must be an object");
    const name = readString(params["name"], "commands/execute name");
    const rawInput = params["rawInput"] === undefined ? "" : readString(params["rawInput"], "commands/execute rawInput");
    const invocationId = params["invocationId"] === undefined
      ? undefined
      : readString(params["invocationId"], "commands/execute invocationId");
    const controller = new AbortController();
    try {
      const value = await commands.execute(name, rawInput, invocationId, controller.signal);
      return { ok: true, result: value ?? null };
    } catch (error) {
      const failure = error instanceof PluginError
        ? { code: error.code, message: error.message, ...(error.reason === undefined ? {} : { reason: error.reason }) }
        : thrownPluginError(error);
      const code = failure.code === "COMMAND_NOT_FOUND" ? ErrorCodes.commandNotFound : ErrorCodes.commandFailed;
      throw new RpcError(code, failure.message, failure);
    }
  }

  /** Subscribe to plugin events, installing one Cordis listener per name. */
  subscribe(names: unknown): { subscribed: string[] } {
    const ctx = this.ctx;
    if (ctx === undefined) throw new RpcError(ErrorCodes.notInitialized, "no context yet");
    for (const name of stringList(names, "events/subscribe names")) {
      if (this.subscriptions.has(name)) continue;
      const dispose = ctx.effect(() => {
        const off = ctx.on(name, (...args: unknown[]) => {
          this.forwardEvent(name, args.length <= 1 ? args[0] : args);
        });
        return () => { off(); };
      }, `events.subscribe(${name})`);
      this.subscriptions.set(name, dispose);
    }
    return { subscribed: [...this.subscriptions.keys()] };
  }

  /** Drop event subscriptions. */
  unsubscribe(names: unknown): { subscribed: string[] } {
    for (const name of stringList(names, "events/unsubscribe names")) {
      const dispose = this.subscriptions.get(name);
      if (dispose === undefined) continue;
      dispose();
      this.subscriptions.delete(name);
    }
    return { subscribed: [...this.subscriptions.keys()] };
  }

  /** Publish one host event into the plugin tree. */
  emitEvent(params: unknown): { delivered: boolean } {
    const ctx = this.ctx;
    if (ctx === undefined) throw new RpcError(ErrorCodes.notInitialized, "no context yet");
    if (!isRecord(params)) throw new RpcError(ErrorCodes.invalidParams, "events/emit params must be an object");
    const name = readString(params["name"], "events/emit name");
    ctx.emit(name, params["payload"]);
    return { delivered: true };
  }

  /**
   * Re-read the profile files, re-apply the composition, and report the new tree.
   *
   * This is the one reload path: the watcher and `plugins/reload` both land
   * here, so a change applied by watching and a change applied on request emit
   * the same frames. Reloads are serialized because a package operation and a
   * watcher event can request one at the same time.
   */
  reload(): Promise<Inventory & { profile: ProfileInfo }> {
    const task = this.reloading.then(() => this.applyReload());
    this.reloading = task.catch(() => undefined);
    return task;
  }

  private async applyReload(): Promise<Inventory & { profile: ProfileInfo }> {
    const loader = this.loader;
    const entry = this.includeEntry;
    if (loader === undefined || entry === undefined) {
      throw new RpcError(ErrorCodes.notInitialized, "no profile tree to reload");
    }
    const next = this.compose();
    const generations = new Map<string, unknown>();
    for (const row of loader.entries()) generations.set(row.id, row.fiber);
    await entry.update({
      config: {
        path: pathToFileURL(next.info.rootConfig).href,
        ...(next.patches.length > 0 ? { patches: next.patches } : {}),
      },
    });
    await loader.await();
    this.publishReload(generations);
    // The watcher's next event must not recompose what this reload applied.
    this.watcher?.noteApplied();
    return { ...this.inventory(), profile: next.info };
  }

  /**
   * Publish the inventory change a completed reload produced.
   *
   * A plugin entry's settings revision advances only when the reload replaced
   * its fiber, so a reload that left an entry alone reports no change for it.
   * `plugins/changed` and the oracle's `app-boot/config-reload` event close the
   * batch: Rust computes its inventory delta between the two boundaries.
   */
  private publishReload(generations: Map<string, unknown>): void {
    const live = new Map<string, unknown>();
    for (const row of this.loader?.entries() ?? []) live.set(row.id, row.fiber);
    for (const namespace of this.settings()) {
      if (!generations.has(namespace.ns)) continue;
      if (generations.get(namespace.ns) === live.get(namespace.ns)) continue;
      const revision = (this.revisions.get(namespace.ns) ?? 0) + 1;
      this.revisions.set(namespace.ns, revision);
      this.transport.notify("settings/changed", { ns: namespace.ns, revision });
    }
    this.transport.notify("plugins/changed", { plugins: this.plugins() });
    this.forwardEvent(CONFIG_RELOAD_EVENT, null);
  }

  /** Current plugin rows, used before shutdown. */
  currentPlugins(): PluginRow[] {
    return this.plugins();
  }

  /** Dispose the tree. */
  async dispose(): Promise<number> {
    if (this.disposed) return 0;
    this.disposed = true;
    const watcher = this.watcher;
    this.watcher = undefined;
    if (watcher !== undefined) {
      try {
        await watcher.dispose();
      } catch (error) {
        this.options.diagnostic(`dsh-plugin-host: hot-reload disposal failed: ${String(error)}`);
      }
    }
    this.disposedEntries = [...(this.loader?.entries() ?? [])].filter(entry => entry.fiber !== undefined).length;
    for (const dispose of [...this.subscriptions.values()]) {
      try {
        dispose();
      } catch (error) {
        this.diagnostic(`dsh-plugin-host: event subscription dispose failed: ${String(error)}`);
      }
    }
    this.subscriptions.clear();
    const web = this.web;
    this.web = undefined;
    if (web !== undefined) {
      try {
        await web.close();
      } catch (error) {
        this.diagnostic(`dsh-plugin-host: web server disposal failed: ${String(error)}`);
      }
    }
    const ctx = this.ctx;
    this.ctx = undefined;
    if (ctx !== undefined) await ctx.fiber.dispose();
    return this.disposedEntries;
  }

  /** Number of entries that had a fiber when disposal started. */
  get disposedEntryCount(): number {
    return this.disposedEntries;
  }
}

function stringArray(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === "string");
}

/** The cross-copy marker created by `@deepseek-ai/cosmokit` volatile references. */
const VOLATILE_WRITE = Symbol.for("cosmokit.volatile.write");

/** Whether one config node is a volatile reference rather than plain data. */
function isVolatileRef(value: unknown): value is { get(): unknown } {
  return typeof value === "object" && value !== null && VOLATILE_WRITE in value;
}

/** Replace volatile references with their current snapshots, recursively. */
function unwrapVolatile(value: unknown): unknown {
  if (isVolatileRef(value)) return unwrapVolatile(value.get());
  if (Array.isArray(value)) return value.map(unwrapVolatile);
  if (isPlainObject(value)) {
    return Object.fromEntries(
      Object.entries(value).map(([key, item]) => [key, unwrapVolatile(item)]),
    );
  }
  return value;
}

/** JSON-safe projection of a validated config value. */
function plainJson(value: unknown): unknown {
  if (value === undefined) return null;
  try {
    return JSON.parse(JSON.stringify(unwrapVolatile(value)));
  } catch {
    return null;
  }
}

/** Recursively merge a settings patch over one config object. */
function mergeConfig(current: unknown, patch: Record<string, unknown>): Record<string, unknown> {
  const base = isPlainObject(current) ? { ...current } : {};
  for (const [key, value] of Object.entries(patch)) {
    if (isPlainObject(value) && isPlainObject(base[key])) {
      base[key] = mergeConfig(base[key], value);
    } else {
      base[key] = value;
    }
  }
  return base;
}

/** Whether a value is a plain object. */
function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
