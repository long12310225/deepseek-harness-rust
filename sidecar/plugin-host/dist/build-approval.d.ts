/** Read the exact `allowBuilds` keys a pnpm run reported as blocked. */
export declare function blockedBuildNames(output: string): string[];
/** Record the blocked scripts, then return every key awaiting a decision. */
export declare function recordPendingBuilds(dir: string, output: string): string[];
/** Persist approval for the named pending scripts. */
export declare function approveBuilds(dir: string, names: readonly string[]): void;
