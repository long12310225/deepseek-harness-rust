/** Node's platform names, plus `wsl` as the one virtual platform a bundle may declare. */
export declare const NODE_PLATFORMS: readonly string[];
/**
 * Identify a Linux process running under Windows Subsystem for Linux.
 * @param platform - Node platform name.
 * @param env - process environment.
 * @param kernelRelease - kernel release string.
 * @returns true for a WSL Linux process.
 */
export declare function isWsl(platform?: string, env?: NodeJS.ProcessEnv, kernelRelease?: string): boolean;
/**
 * Validate `dsh.bundle.platforms` against the Host before selecting a bundle.
 * @param platforms - the declaration, or undefined to admit every platform.
 * @param platform - Node platform name of the Host.
 * @returns nothing when the Host is admitted.
 * @throws Error for malformed metadata or a Host the bundle excludes.
 */
export declare function assertBundlePlatform(platforms: unknown, platform?: string): void;
