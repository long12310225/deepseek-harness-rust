import { type WatchInputs, type WatchSettings } from "./hot-reload.js";
import { type ClientModuleRow, type CommandDescriptor, type IndexInjection, type InitializeResult, type PluginRow, type ProfileInfo, type SettingsNamespace, type ToolDescriptor } from "./protocol.js";
import { type ProfileRequest } from "./profile.js";
/** Protocol metadata reported by `initialize`. */
export declare const SERVER_NAME = "@dsh-rust/plugin-host";
export declare const SERVER_VERSION = "0.1.0";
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
    notify(method: "event" | "tool/registered" | "tool/disposed" | "command/registered" | "command/disposed" | "settings/changed" | "plugin/failed" | "plugins/changed" | "remote/stream", params: unknown): void;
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
/** Parse the initialize params into a profile request, service list, and watch settings. */
export declare function parseInitializeParams(params: unknown): {
    protocolVersion: number;
    profile: ProfileRequest;
    services: string[];
    overlays: string[];
    watch: WatchSettings;
};
/** One booted profile tree. */
export declare class PluginHost {
    private readonly transport;
    private readonly options;
    private ctx;
    private web;
    private loader;
    private includeEntry;
    private tools;
    private commands;
    private composed;
    private profileRequest;
    private watchSettings;
    private watcher;
    private initialized;
    private disposed;
    private disposedEntries;
    private readonly subscriptions;
    private readonly remoteStreams;
    private readonly revisions;
    private readonly diagnostics;
    private readonly reportedFailures;
    /** One reload at a time: a package operation and a watcher event can both ask. */
    private reloading;
    constructor(transport: HostTransport, options: HostOptions);
    /** Whether the tree is mounted and serving. */
    get isInitialized(): boolean;
    /** Whether the hot-reload watcher is armed. */
    get isWatching(): boolean;
    /** Composition facts for the booted profile. */
    profileInfo(): ProfileInfo | undefined;
    /** Boot one profile tree and return its inventory. */
    initialize(params: unknown): Promise<InitializeResult>;
    /** Arm the profile watcher, or explain why it stays off. */
    private startWatching;
    /** Configuration paths of the current composition. */
    watchInputs(): WatchInputs;
    /** Fingerprint of the composition inputs as they are on disk now. */
    currentFingerprint(): string;
    /** Fingerprint of the composition inputs the mounted tree was composed from. */
    composedFingerprint(): string | undefined;
    /** Report a contained reload failure the way the oracle logs one. */
    reportWatchFailure(file: string, reason: unknown): void;
    private layerLabel;
    private compose;
    private installShims;
    /** Record and print one diagnostic line. */
    diagnostic(line: string): void;
    /** Publish one event to the Rust host. */
    forwardEvent(name: string, payload: unknown): void;
    /** Loader entries as protocol rows, inactive rows first. */
    plugins(): PluginRow[];
    private pluginRow;
    /**
     * Merge one settings patch into a plugin entry's config and persist it
     * through the Loader.
     *
     * @param ns - Settings namespace, which is the Loader entry id.
     * @param patch - Partial config values to merge.
     */
    updateSettings(ns: string, patch: Record<string, unknown>, replace?: boolean): Promise<void>;
    /** Settings namespaces contributed by active entries' Config schemas. */
    settings(): SettingsNamespace[];
    /**
     * Structured index rows the active plugins contribute.
     *
     * The Rust host owns the browser-facing index, so the sidecar collects the
     * same `webserver/index-inject` table the oracle's web server would render.
     */
    indexInjections(): IndexInjection[];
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
    capabilities(): Promise<{
        skills: unknown[];
        runtimeContext: string;
    }>;
    /** One complete skill body by name, or `null` when no provider owns it. */
    skill(name: string): Promise<unknown>;
    invokeRemote(params: unknown): Promise<unknown>;
    /**
     * Open one streaming Remote method and forward its values as notifications.
     *
     * The Rust stream mux supplies the stream id; each value is relayed as a
     * `remote/stream` frame until the iterable ends, fails, or is cancelled.
     */
    openRemoteStream(params: unknown): {
        ok: true;
    };
    /** Stop one stream opened with {@link openRemoteStream}. */
    cancelRemoteStream(params: unknown): {
        ok: true;
    };
    private ownerPeer;
    private pumpRemoteStream;
    /** The official client build release published by the client-modules service. */
    clientRelease(): unknown;
    /** The official client-modules boot graph (entries, batches, release). */
    clientGraph(): unknown;
    /**
     * Answer one `/plugins` request through the official client-modules service.
     *
     * This is the route that carries combo batches, package-local chunks, and the
     * shared rolldown runtime chunk that the raw package files do not contain.
     */
    clientAsset(params: unknown): Promise<unknown>;
    /** Client-module rows contributed by packages the active tree imports. */
    clientModules(): ClientModuleRow[];
    private packageInfo;
    /** Complete inventory plus startup diagnostics. */
    inventory(): Inventory;
    /** Current tool descriptors. */
    toolsList(): ToolDescriptor[];
    /** Dispatch one tool call, mapping plugin failures onto the host taxonomy. */
    callTool(params: unknown): Promise<unknown>;
    /** Dispatch one command invocation. */
    executeCommand(params: unknown): Promise<unknown>;
    /** Subscribe to plugin events, installing one Cordis listener per name. */
    subscribe(names: unknown): {
        subscribed: string[];
    };
    /** Drop event subscriptions. */
    unsubscribe(names: unknown): {
        subscribed: string[];
    };
    /** Publish one host event into the plugin tree. */
    emitEvent(params: unknown): {
        delivered: boolean;
    };
    /**
     * Re-read the profile files, re-apply the composition, and report the new tree.
     *
     * This is the one reload path: the watcher and `plugins/reload` both land
     * here, so a change applied by watching and a change applied on request emit
     * the same frames. Reloads are serialized because a package operation and a
     * watcher event can request one at the same time.
     */
    reload(): Promise<Inventory & {
        profile: ProfileInfo;
    }>;
    private applyReload;
    /**
     * Publish the inventory change a completed reload produced.
     *
     * A plugin entry's settings revision advances only when the reload replaced
     * its fiber, so a reload that left an entry alone reports no change for it.
     * `plugins/changed` and the oracle's `app-boot/config-reload` event close the
     * batch: Rust computes its inventory delta between the two boundaries.
     */
    private publishReload;
    /** Current plugin rows, used before shutdown. */
    currentPlugins(): PluginRow[];
    /** Dispose the tree. */
    dispose(): Promise<number>;
    /** Number of entries that had a fiber when disposal started. */
    get disposedEntryCount(): number;
}
