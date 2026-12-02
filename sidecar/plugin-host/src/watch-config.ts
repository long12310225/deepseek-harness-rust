/**
 * Exact-path watching for live profile inputs.
 *
 * Port of the oracle's `packages/boot/hmr/src/watch-config.ts`: one
 * registration watches the nearest existing ancestor of one path, observes
 * nothing but that path (a missing parent is watched through the platform's
 * recursive directory watch), stabilizes a write burst before reading, and runs
 * one refresh at a time with a dirty re-run for changes that land while the
 * previous refresh is still applying. A refresh failure is reported and the
 * registration keeps watching, so correcting the file recovers.
 */
import { watch, type FSWatcher } from "node:fs";
import { realpathSync, statSync } from "node:fs";
import { dirname, relative, resolve, sep } from "node:path";

/** One path a registration cannot resolve or watch. */
export class ConfigWatchError extends Error {
  constructor(message: string, options?: { cause?: unknown }) {
    super(message, options);
    this.name = "ConfigWatchError";
  }
}

/** Where one exact watch points. */
interface WatchTarget {
  /** Target path as the caller spelled it, absolute. */
  configured: string;
  /** Canonical target path, with every symbolic link resolved. */
  canonical: string;
  /** Canonical nearest existing directory. */
  root: string;
  /** Target path relative to `root`. */
  relative: string;
}

/**
 * Resolve the nearest existing directory above a patch path.
 *
 * A missing parent is legal (the patch file may be created later), so the
 * search walks up until it finds a directory; a non-directory parent is a
 * misconfiguration and fails.
 * @param filename Absolute path of the watched file.
 * @returns The canonical target and the directory to watch.
 * @throws {ConfigWatchError} When the path cannot be resolved or its parent is not a directory.
 */
function findWatchRoot(filename: string): WatchTarget {
  const configured = resolve(filename);
  let root = dirname(configured);
  while (true) {
    let isDirectory: boolean;
    try {
      isDirectory = statSync(root).isDirectory();
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      const parent = dirname(root);
      if (parent === root) throw error;
      root = parent;
      continue;
    }
    if (!isDirectory) throw new ConfigWatchError(`config watch parent is not a directory: ${root}`);
    const canonicalRoot = realpathSync(root);
    const canonical = resolve(canonicalRoot, relative(root, configured));
    return { configured, canonical, root: canonicalRoot, relative: relative(canonicalRoot, canonical) };
  }
}

/** How one exact-path registration behaves. */
export interface ConfigWatchOptions {
  /** Milliseconds the watched path must stay untouched before the refresh runs. */
  stabilityMs: number;
  /** Receives refresh and watcher failures; the registration keeps watching. */
  onFailure: (reason: unknown) => void;
}

/** One armed exact-path registration. */
export interface ConfigWatch {
  /** Canonical path this registration owns. */
  readonly path: string;
  /** Close the watcher and drain the refresh it may be running. */
  close(): Promise<void>;
}

/**
 * Watch one exact path without subscribing to its siblings.
 * @param filename Absolute path of the watched file; it may not exist yet.
 * @param options Watch behavior and the failure sink.
 * @param refresh Runs after a settled change; its failure is reported and watched again.
 * @returns The armed registration.
 * @throws {Error} When the path cannot be resolved or the platform watch cannot be armed.
 */
export function watchConfig(
  filename: string,
  options: ConfigWatchOptions,
  refresh: () => Promise<void> | void,
): ConfigWatch {
  const target = findWatchRoot(filename);
  let watcher: FSWatcher;
  try {
    watcher = watch(target.root, {
      persistent: true,
      recursive: target.relative.includes(sep),
    });
  } catch (error) {
    throw new ConfigWatchError(`cannot watch ${target.root} for ${target.canonical}: ${String(error)}`, { cause: error });
  }
  let closed = false;
  let dirty = false;
  let running: Promise<void> | undefined;
  let timer: NodeJS.Timeout | undefined;
  const flush = (): void => {
    if (closed) return;
    dirty = true;
    if (running !== undefined) return;
    running = (async () => {
      while (dirty) {
        dirty = false;
        try {
          await refresh();
        } catch (reason) {
          options.onFailure(reason);
        }
      }
    })().finally(() => { running = undefined; });
  };
  const schedule = (): void => {
    if (closed) return;
    if (timer !== undefined) clearTimeout(timer);
    // A burst of writes settles into one refresh: every event restarts the
    // window, and the dirty re-run covers changes that land during a refresh.
    timer = setTimeout(() => { timer = undefined; flush(); }, options.stabilityMs);
    timer.unref();
  };
  watcher.on("change", (_event, observed) => {
    if (closed) return;
    if (observed !== null && observed !== undefined) {
      const path = resolve(target.root, String(observed));
      if (path !== target.canonical && path !== target.configured) return;
    }
    schedule();
  });
  watcher.on("error", (reason) => {
    if (closed) return;
    options.onFailure(reason);
  });
  return {
    path: target.canonical,
    async close(): Promise<void> {
      closed = true;
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
      watcher.close();
      if (running !== undefined) await running;
    },
  };
}
