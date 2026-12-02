/**
 * Watcher-driven hot reload of one profile.
 *
 * Port of the oracle's `packages/boot/hmr` (`watchConfig` registrations plus the
 * profile refresh): the profile root `cordis.yml`, the profile's own
 * `cordis.patch.yml`, the home-level patch file, every launch overlay, and the
 * profile manifest are observed as exact paths. A settled change recomposes
 * through the same path `plugins/reload` uses, so entries that changed are
 * disposed and mounted again with the new configuration while the others keep
 * their fibers.
 *
 * The oracle's module watcher is reproduced at the fidelity this host allows: a
 * changed file under the profile directory that is not a configuration path is
 * reported as `hmr/change`, the oracle's event for a changed file with no
 * module handler. Replacing the module itself needs Node's internal ESM loader
 * cache, which the oracle requires `--expose-internals` for and this host does
 * not have; the handshake therefore reports `capabilities.hotModules: false`
 * and one diagnostic says a changed plugin entry point applies after a restart.
 */
import { statSync, watch, type FSWatcher } from "node:fs";
import { relative, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { readProfileBundles } from "./profile.js";
import { watchConfig, type ConfigWatch } from "./watch-config.js";

/** The oracle's default module-watch exclusions (chokidar `ignored`). */
export const DEFAULT_IGNORED = ["**/node_modules", "**/.*", "cache", "data"] as const;

/** The oracle's default module-change coalescing window in milliseconds. */
export const DEFAULT_DEBOUNCE_MS = 100;

/** Chokidar's default write-stabilization window for `awaitWriteFinish: true`. */
export const DEFAULT_STABILITY_MS = 2_000;

/** Event name the oracle emits when a recomposition applied. */
export const CONFIG_RELOAD_EVENT = "app-boot/config-reload";

/** Event name the oracle emits for a changed file with no handler. */
export const HMR_CHANGE_EVENT = "hmr/change";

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
export const DEFAULT_WATCH_SETTINGS: WatchSettings = {
  enabled: true,
  stabilityMs: DEFAULT_STABILITY_MS,
  debounceMs: DEFAULT_DEBOUNCE_MS,
  modules: true,
  ignored: [...DEFAULT_IGNORED],
};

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

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function readCount(value: unknown, field: string, minimum: number): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < minimum) {
    throw new TypeError(`${field} must be a number >= ${String(minimum)}`);
  }
  return value;
}

/**
 * Whether a profile-relative path is excluded from module watching.
 * @param relativePath Path relative to the profile directory.
 * @param ignored Patterns from {@link WatchSettings.ignored}.
 * @returns Whether the path carries a `node_modules`, dot, or configured directory segment.
 * @throws {TypeError} For a pattern this host cannot evaluate.
 */
export function isIgnoredPath(relativePath: string, ignored: readonly string[] = DEFAULT_IGNORED): boolean {
  const segments = relativePath.split(/[\\/]/u).filter(segment => segment !== "");
  const directories = segments.slice(0, -1);
  for (const pattern of ignored) {
    if (pattern === "**/node_modules") {
      if (segments.includes("node_modules")) return true;
    } else if (pattern === "**/.*") {
      if (segments.some(segment => segment.startsWith("."))) return true;
    } else if (/^[A-Za-z0-9_-]+$/u.test(pattern)) {
      // The oracle's remaining defaults (`cache`, `data`) name top-level directories.
      if (directories[0] === pattern) return true;
    } else {
      throw new TypeError(`unsupported watch ignore pattern: ${JSON.stringify(pattern)}`);
    }
  }
  return false;
}

function validateIgnored(value: unknown): string[] {
  if (value === undefined || value === null) return [...DEFAULT_IGNORED];
  if (!Array.isArray(value) || !value.every(item => typeof item === "string")) {
    throw new TypeError("watch.ignored must be a list of strings");
  }
  const patterns = value as string[];
  for (const pattern of patterns) isIgnoredPath("x", [pattern]);
  return [...patterns];
}

/**
 * Validate the `initialize` request's `watch` section.
 * @param value Raw `params.watch`, which may be absent.
 * @returns The validated settings.
 * @throws {TypeError} For an unknown field type or an unsupported ignore pattern.
 */
export function parseWatchSettings(value: unknown): WatchSettings {
  if (value === undefined || value === null) return { ...DEFAULT_WATCH_SETTINGS, ignored: [...DEFAULT_IGNORED] };
  if (!isRecord(value)) throw new TypeError("initialize params.watch must be an object");
  const enabled = value["enabled"];
  if (enabled !== undefined && typeof enabled !== "boolean") throw new TypeError("watch.enabled must be a boolean");
  const modules = value["modules"];
  if (modules !== undefined && typeof modules !== "boolean") throw new TypeError("watch.modules must be a boolean");
  return {
    enabled: enabled !== false,
    stabilityMs: value["stabilityMs"] === undefined ? DEFAULT_STABILITY_MS : readCount(value["stabilityMs"], "watch.stabilityMs", 0),
    debounceMs: value["debounceMs"] === undefined ? DEFAULT_DEBOUNCE_MS : readCount(value["debounceMs"], "watch.debounceMs", 0),
    modules: modules !== false,
    ignored: validateIgnored(value["ignored"]),
  };
}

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

function reasonMessage(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}

/**
 * The profile's configuration and module watches.
 *
 * Registrations are effects: {@link dispose} closes every watcher and drains a
 * refresh that is still applying, so a shutdown never leaves a reload running
 * against a disposed tree.
 */
export class ProfileWatcher {
  private readonly settings: WatchSettings;
  private readonly host: WatchHost;
  private readonly watches: ConfigWatch[] = [];
  private readonly configPaths = new Set<string>();
  private moduleWatcher: FSWatcher | undefined;
  private moduleTimer: NodeJS.Timeout | undefined;
  private readonly pendingModules = new Set<string>();
  private lastFingerprint: string | undefined;
  private lastBundles: string;
  private disposed = false;
  /** One reload at a time, across every watch (the oracle's `runExclusive`). */
  private operations: Promise<unknown> = Promise.resolve();

  constructor(host: WatchHost, settings: WatchSettings) {
    this.host = host;
    this.settings = settings;
    const inputs = host.watchInputs();
    this.lastFingerprint = host.composedFingerprint();
    this.lastBundles = JSON.stringify(readProfileBundles(inputs.dir));
  }

  /** Whether the configuration watches are armed. */
  get active(): boolean {
    return this.watches.length > 0;
  }

  /**
   * Record that a reload left the composition in sync with the files on disk.
   *
   * A reload a caller requested (`plugins/reload`, install, uninstall, repair)
   * writes the same profile files this watcher observes; without this the
   * follow-up event would recompose what the request already applied.
   */
  noteApplied(): void {
    if (this.disposed) return;
    const inputs = this.host.watchInputs();
    this.lastFingerprint = this.host.currentFingerprint();
    this.lastBundles = JSON.stringify(readProfileBundles(inputs.dir));
  }

  /**
   * Arm every watch and pick up an edit made between boot parsing and now.
   * @throws {Error} When a registration cannot be armed; the armed ones are closed first.
   */
  async start(): Promise<void> {
    const inputs = this.host.watchInputs();
    const candidates = [inputs.rootConfig, inputs.manifest, ...inputs.patchFiles];
    try {
      for (const candidate of candidates) {
        const configured = resolve(candidate);
        if (this.configPaths.has(configured)) continue;
        const registration = watchConfig(
          candidate,
          {
            stabilityMs: this.settings.stabilityMs,
            onFailure: (reason) => { this.reportFailure(candidate, reason); },
          },
          () => this.runExclusive(() => this.refresh(configured === resolve(inputs.manifest))),
        );
        if (this.configPaths.has(registration.path)) {
          // Another spelling of a file already watched (a linked directory).
          await registration.close();
          continue;
        }
        this.configPaths.add(configured);
        this.configPaths.add(registration.path);
        this.watches.push(registration);
      }
    } catch (error) {
      await this.dispose();
      throw error;
    }
    if (this.settings.modules) this.startModules(inputs.dir);
    // The oracle's chokidar registration replays an initial event per watched
    // path, which applies a file edited after the boot parse. Do it here, in
    // the same queue, so the handshake answer describes what is on disk and no
    // write can interleave with the first refresh.
    await this.runExclusive(() => this.refresh(false)).catch((reason: unknown) => {
      this.reportFailure(inputs.patchFiles[0] ?? inputs.rootConfig, reason);
    });
  }

  private startModules(profileDir: string): void {
    const watcher = watch(profileDir, { persistent: true, recursive: true });
    watcher.on("change", (_event, observed) => {
      if (this.disposed || observed === null || observed === undefined) return;
      const path = resolve(profileDir, String(observed));
      if (this.isConfigPath(path)) return;
      if (isIgnoredPath(relative(profileDir, path), this.settings.ignored)) return;
      // A recursive watch also reports the directory a file was written in;
      // only files are modules to reload.
      if (statSync(path, { throwIfNoEntry: false })?.isFile() !== true) return;
      this.pendingModules.add(pathToFileURL(path).href);
      if (this.moduleTimer !== undefined) return;
      this.moduleTimer = setTimeout(() => { this.flushModules(); }, this.settings.debounceMs);
      this.moduleTimer.unref();
    });
    this.moduleWatcher = watcher;
  }

  private flushModules(): void {
    this.moduleTimer = undefined;
    if (this.disposed) return;
    const urls = [...this.pendingModules].sort();
    this.pendingModules.clear();
    if (urls.length === 0) return;
    for (const url of urls) this.host.forwardEvent(HMR_CHANGE_EVENT, url);
    this.host.diagnostic(`changed modules keep running their previous code until a restart: ${JSON.stringify(urls)}`);
  }

  private isConfigPath(path: string): boolean {
    return this.configPaths.has(resolve(path));
  }

  private reportFailure(file: string, reason: unknown): void {
    const line = `config reload at ${file} failed`;
    this.host.diagnostic(line);
    this.host.diagnostic(reason instanceof Error ? (reason.stack ?? reason.message) : reasonMessage(reason));
    this.host.reportWatchFailure(file, new Error(`${line}: ${reasonMessage(reason)}`, { cause: reason }));
  }

  /** Run one reload after every earlier reload settled. */
  private runExclusive<T>(operation: () => Promise<T>): Promise<T> {
    const task = this.operations.then(operation);
    this.operations = task.catch(() => undefined);
    return task;
  }

  /**
   * Recompute the profile when a watched input changed.
   * @param manifestOnly Whether the trigger is the manifest, whose only composition input is the bundle list.
   */
  private async refresh(manifestOnly: boolean): Promise<void> {
    if (this.disposed) return;
    const inputs = this.host.watchInputs();
    if (manifestOnly) {
      const bundles = JSON.stringify(readProfileBundles(inputs.dir));
      if (bundles === this.lastBundles) return;
    }
    if (this.host.currentFingerprint() === this.lastFingerprint) return;
    await this.host.reload();
    // Read the inputs again: the reload rewrote the root anchor, so its own
    // output is the new baseline.
    this.lastFingerprint = this.host.currentFingerprint();
    this.lastBundles = JSON.stringify(readProfileBundles(inputs.dir));
  }

  /** Close every watch and drain a refresh that is still applying. */
  async dispose(): Promise<void> {
    if (this.disposed) return;
    this.disposed = true;
    if (this.moduleTimer !== undefined) {
      clearTimeout(this.moduleTimer);
      this.moduleTimer = undefined;
    }
    this.moduleWatcher?.close();
    this.moduleWatcher = undefined;
    this.pendingModules.clear();
    for (const registration of this.watches.splice(0)) {
      try {
        await registration.close();
      } catch (error) {
        this.host.diagnostic(`dsh-plugin-host: closing the watch on ${registration.path} failed: ${reasonMessage(error)}`);
      }
    }
    this.configPaths.clear();
    // A reload already applying finishes before the tree is disposed.
    await this.operations.catch(() => undefined);
  }
}
