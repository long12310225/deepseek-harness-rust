/** The oracle's default module-watch exclusions (chokidar `ignored`). */
export declare const DEFAULT_IGNORED: readonly ["**/node_modules", "**/.*", "cache", "data"];
/** The oracle's default module-change coalescing window in milliseconds. */
export declare const DEFAULT_DEBOUNCE_MS = 100;
/** Chokidar's default write-stabilization window for `awaitWriteFinish: true`. */
export declare const DEFAULT_STABILITY_MS = 2000;
/** Event name the oracle emits when a recomposition applied. */
export declare const CONFIG_RELOAD_EVENT = "app-boot/config-reload";
/** Event name the oracle emits for a changed file with no handler. */
export declare const HMR_CHANGE_EVENT = "hmr/change";
/** How the profile watcher behaves, validated from the initialize request. */
export interface WatchSettings {
    /** Whether hot reload is watched at all. */
    enabled: boolean;
    /** Milliseconds a configuration file must stay untouched before it is read. */
    stabilityMs: number;
    /** Milliseconds to coalesce module changes before reporting them. */
    debounceMs: number;
    /** Whether the profile directory's modules are watched for `hmr/change`. */
    modules: boolean;
    /** Directory-name and glob patterns excluded from module watching. */
    ignored: string[];
}
/** Watch behavior used when `initialize` names none. */
export declare const DEFAULT_WATCH_SETTINGS: WatchSettings;
/** The profile inputs the watcher observes. */
export interface WatchInputs {
    /** Absolute profile directory, whose modules are watched too. */
    dir: string;
    /** The profile's empty root entry list. */
    rootConfig: string;
    /** The profile manifest, whose only composition input is the bundle list. */
    manifest: string;
    /** Patch-layer candidates in application order: profile, home, then overlays. */
    patchFiles: string[];
}
/**
 * Whether a profile-relative path is excluded from module watching.
 * @param relativePath Path relative to the profile directory.
 * @param ignored Patterns from {@link WatchSettings.ignored}.
 * @returns Whether the path carries a `node_modules`, dot, or configured directory segment.
 * @throws {TypeError} For a pattern this host cannot evaluate.
 */
export declare function isIgnoredPath(relativePath: string, ignored?: readonly string[]): boolean;
/**
 * Validate the `initialize` request's `watch` section.
 * @param value Raw `params.watch`, which may be absent.
 * @returns The validated settings.
 * @throws {TypeError} For an unknown field type or an unsupported ignore pattern.
 */
export declare function parseWatchSettings(value: unknown): WatchSettings;
/** What the watcher needs from the booted profile host. */
export interface WatchHost {
    /** Configuration paths of the current composition. */
    watchInputs(): WatchInputs;
    /** Fingerprint of the composition inputs as they are on disk now. */
    currentFingerprint(): string;
    /** Fingerprint of the composition inputs the mounted tree was composed from. */
    composedFingerprint(): string | undefined;
    /** Re-read the profile, remount what changed, and publish the new inventory. */
    reload(): Promise<unknown>;
    /** One stderr diagnostic line. */
    diagnostic(line: string): void;
    /** Report a contained reload failure to the Rust host. */
    reportWatchFailure(file: string, reason: unknown): void;
    /** Publish one event to the Rust host. */
    forwardEvent(name: string, payload: unknown): void;
}
/**
 * The profile's configuration and module watches.
 *
 * Registrations are effects: {@link dispose} closes every watcher and drains a
 * refresh that is still applying, so a shutdown never leaves a reload running
 * against a disposed tree.
 */
export declare class ProfileWatcher {
    private readonly settings;
    private readonly host;
    private readonly watches;
    private readonly configPaths;
    private moduleWatcher;
    private moduleTimer;
    private readonly pendingModules;
    private lastFingerprint;
    private lastBundles;
    private disposed;
    /** One reload at a time, across every watch (the oracle's `runExclusive`). */
    private operations;
    constructor(host: WatchHost, settings: WatchSettings);
    /** Whether the configuration watches are armed. */
    get active(): boolean;
    /**
     * Record that a reload left the composition in sync with the files on disk.
     *
     * A reload a caller requested (`plugins/reload`, install, uninstall, repair)
     * writes the same profile files this watcher observes; without this the
     * follow-up event would recompose what the request already applied.
     */
    noteApplied(): void;
    /**
     * Arm every watch and pick up an edit made between boot parsing and now.
     * @throws {Error} When a registration cannot be armed; the armed ones are closed first.
     */
    start(): Promise<void>;
    private startModules;
    private flushModules;
    private isConfigPath;
    private reportFailure;
    /** Run one reload after every earlier reload settled. */
    private runExclusive;
    /**
     * Recompute the profile when a watched input changed.
     * @param manifestOnly Whether the trigger is the manifest, whose only composition input is the bundle list.
     */
    private refresh;
    /** Close every watch and drain a refresh that is still applying. */
    dispose(): Promise<void>;
}
