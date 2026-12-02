/** One path a registration cannot resolve or watch. */
export declare class ConfigWatchError extends Error {
    constructor(message: string, options?: {
        cause?: unknown;
    });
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
export declare function watchConfig(filename: string, options: ConfigWatchOptions, refresh: () => Promise<void> | void): ConfigWatch;
