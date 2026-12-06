import { type PatchOptions } from "@deepseek-ai/cordis-plugin-include";
import type { EntryOptions } from "@deepseek-ai/cordis-plugin-loader";
import type { ProfileInfo } from "./protocol.js";
/** Root config filename inside a profile directory. */
export declare const PROFILE_ROOT_FILENAME = "cordis.yml";
/** User patch layer inside a profile directory. */
export declare const PROFILE_PATCH_FILENAME = "cordis.patch.yml";
/** Where a profile lives and what it composes. */
export interface ProfileRequest {
    /** Profile name (its directory basename). */
    name: string;
    /** Harness home containing `profiles/`. */
    home: string;
    /** Explicit profile directory, bypassing `home/profiles/<name>`. */
    dir?: string | undefined;
    /** Absolute overlay patch files, in application order. */
    overlays?: readonly string[] | undefined;
}
/** One composed profile. */
export interface ComposedProfile {
    info: ProfileInfo;
    /** Ordered patch layers handed to the root Include. */
    patches: PatchOptions[];
    /** The empty root entry list, already rewritten on disk. */
    rootConfig: string;
    /** Composed top-level entries, for diagnostics only. */
    entries: EntryOptions[];
    /** Root config plus every patch layer's file, deduplicated: the composition's inputs. */
    files: string[];
    /** {@link fingerprintProfile} of `files` and the bundle list as this compose read them. */
    fingerprint: string;
}
/** A profile that cannot be composed. */
export declare class ProfileError extends Error {
    constructor(message: string);
}
/**
 * Fingerprint a profile's composition inputs.
 *
 * The fingerprint covers the bundle list and every input file's text (`null`
 * when absent), so any edit — including a removal or a new file — changes it.
 * The hot-reload watcher compares it before recomposing, which is how a write
 * that changes nothing (a metadata-only manifest rewrite) stays a no-op.
 * @param dir Absolute profile directory, whose manifest holds `dsh.profile.bundles`.
 * @param files Absolute root config and patch-layer files.
 * @returns A JSON fingerprint.
 * @throws {ProfileError} When the manifest cannot be read or parsed.
 */
export declare function fingerprintProfile(dir: string, files: readonly string[]): string;
/** Read the bundle list a profile selects, including required plugin bundles. */
export declare function readProfileBundles(profileDir: string): string[];
/** Compose one profile: bundle layers, user layer, home layer, overlays. */
export declare function composeProfile(request: ProfileRequest): ComposedProfile;
