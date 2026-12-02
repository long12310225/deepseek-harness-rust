import type { ParsedInstallSpec } from "./install-spec.js";
/** Root manifest filename inside a profile directory. */
export declare const PROFILE_MANIFEST_FILENAME = "package.json";
/** Lockfile the package manager owns next to the profile manifest. */
export declare const PROFILE_LOCKFILE_FILENAME = "pnpm-lock.yaml";
/** One profile manifest document; unrelated fields are retained verbatim. */
export type ProfileManifest = Record<string, unknown>;
/** Read the profile manifest.
 * @param profileDir Absolute profile directory.
 * @returns The parsed manifest document.
 * @throws {ProfileError} When the file is missing, unreadable, or not a JSON object.
 */
export declare function readProfileManifest(profileDir: string): ProfileManifest;
/** Write a profile manifest the way the oracle does: 2-space JSON and one trailing newline.
 * @param profileDir Absolute profile directory.
 * @param manifest Document to persist.
 */
export declare function writeProfileManifest(profileDir: string, manifest: ProfileManifest): void;
/**
 * Initialize a profile that has no manifest yet: manifest, empty patch layer,
 * and the pnpm settings out-of-tree plugins need. Existing files are never
 * touched, so re-running is a no-op on an initialized profile.
 * @param profileDir Absolute profile directory.
 * @param bundles Initial `dsh.profile.bundles` selection.
 */
export declare function initProfile(profileDir: string, bundles: readonly string[]): void;
/** Every direct dependency name across the three dependency sections. */
export declare function directDependencyNames(manifest: ProfileManifest): string[];
/** The recorded spec for one direct dependency, in section order. */
export declare function dependencyValue(manifest: ProfileManifest, name: string): string | undefined;
/** Record a dependency spec when no section already lists the package.
 * @returns Whether the manifest changed.
 */
export declare function setDependency(manifest: ProfileManifest, name: string, spec: string): boolean;
/** Remove a package from every dependency section.
 * @returns Whether the manifest changed.
 */
export declare function deleteDependency(manifest: ProfileManifest, name: string): boolean;
/** The selected bundle layers, in application order. */
export declare function profileBundles(manifest: ProfileManifest): string[];
/** Replace the selected bundle list, retaining every other manifest field. */
export declare function setProfileBundles(manifest: ProfileManifest, bundles: readonly string[]): void;
/** The package version a manifest declares, when it is a non-empty string. */
export declare function manifestVersion(manifest: ProfileManifest): string | undefined;
/** Read one installed package's manifest from the profile's module tree.
 * @param profileDir Absolute profile directory.
 * @param name Package name (scoped names include their scope).
 * @returns The installed manifest, or undefined when the package is not on disk.
 */
export declare function installedManifest(profileDir: string, name: string): ProfileManifest | undefined;
/**
 * Whether an installed manifest declares a bundle layer: a `dsh.bundle.patch`
 * file path or list of them.
 * @param manifest Installed package manifest.
 * @returns True for a usable bundle declaration.
 * @throws {ProfileError} When the declaration is present but malformed.
 */
export declare function declaresBundle(manifest: ProfileManifest): boolean;
/**
 * The dependency spec the profile should record for an installation the package
 * manager did not save itself. A registry spec records the installed version
 * with pnpm's default caret prefix (or exactly, with `--save-exact`); local,
 * tarball, and git forms record the spec as typed.
 * @param parsed Parsed install spec.
 * @param version Installed package version, when the manifest declares one.
 * @param saveExact Whether the caller asked for an exact dependency.
 * @returns The recorded spec.
 */
export declare function recordedDependencySpec(parsed: ParsedInstallSpec, version: string | undefined, saveExact: boolean): string;
/** What a bundle-selection reconciliation changed. */
export interface BundleReconciliation {
    /** Selected bundle layers after the merge. */
    bundles: string[];
    /** Bundle packages newly selected by this reconciliation. */
    added: string[];
    /** Non-fatal findings, worded the way the oracle words them. */
    warnings: string[];
}
/**
 * Merge newly installed direct dependencies into `dsh.profile.bundles`: a new
 * dependency that declares a bundle layer is selected, and one that does not is
 * reported and left a plain dependency. Selected bundles whose dependency was
 * removed by the same operation are dropped.
 * @param profileDir Absolute profile directory.
 * @param beforeDependencyNames Direct dependency names before the operation.
 * @param warnings Sink for the oracle's "declares no dsh.bundle" warning.
 * @returns The merged selection, or undefined when the manifest did not change.
 */
export declare function reconcileInstalledBundles(profileDir: string, beforeDependencyNames: readonly string[], warnings: string[]): BundleReconciliation | undefined;
/**
 * Select every installed dependency that declares a bundle layer and drop a
 * selected layer whose package is neither a dependency nor installed. Used by
 * `plugins/repair`, where the manifest and lockfile, not one spec, are the
 * source of truth.
 * @param profileDir Absolute profile directory.
 * @returns The merged selection, or undefined when the manifest did not change.
 */
export declare function reconcileAllBundles(profileDir: string): BundleReconciliation | undefined;
