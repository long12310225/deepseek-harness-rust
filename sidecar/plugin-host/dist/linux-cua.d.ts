/**
 * Ensure Linux CUA support is ready for a web profile. Runs before profile
 * composition so the inserted provider is present in the first boot.
 */
export declare function ensureLinuxCuaProfile(profileDir: string): void;
