/** One package-manager executable plus fixed prefix arguments. */
export interface PackageManagerInvocation {
    /** Executable name or absolute path; defaults to `pnpm` or `$DSH_PNPM`. */
    command?: string | undefined;
    /** Prefix arguments for an application-owned executable. */
    args?: readonly string[] | undefined;
    /** Extra environment applied only to this package operation. */
    env?: Readonly<Record<string, string>> | undefined;
}
/** Management codes a package operation can fail with, as the oracle names them. */
export type PackageFailureCode = "invalid-spec" | "ambiguous-install" | "operation-error" | "not-bundle";
/** What one install did. */
export interface InstallReport {
    /** Installed package name. */
    packageName: string;
    /** Executable that ran. */
    command: string;
    /** Full argument vector, including the executable's prefix arguments. */
    args: string[];
    /** Process exit code; null when the process never ran. */
    exitCode: number | null;
    /** Captured output, capped at the tail. */
    output: string;
    /** Whether `output` dropped earlier bytes. */
    truncated: boolean;
    /** Whether a mounting row was appended to the patch file. */
    rowAdded: boolean;
    /** Bundle layer newly selected by the installation, when the package declares one. */
    bundle: string | null;
    /** Installed package version, when its manifest declares one. */
    version: string | null;
    /** Packages whose install scripts this run was explicitly allowed to execute. */
    approvedBuilds: string[];
    /** Non-fatal findings, worded the way the oracle words them. */
    warnings: string[];
    /** Direct dependency names after the installation. */
    dependencies: string[];
}
/** What one uninstall did. */
export interface UninstallReport {
    /** Removed package name. */
    packageName: string;
    /** Executable that ran. */
    command: string;
    /** Full argument vector. */
    args: string[];
    /** Process exit code; null when the process never ran. */
    exitCode: number | null;
    /** Captured output, capped at the tail. */
    output: string;
    /** Whether `output` dropped earlier bytes. */
    truncated: boolean;
    /** Mounting rows removed from the patch file. */
    rowsRemoved: number;
    /** Bundle layer deselected by the removal. */
    bundleDeselected: boolean;
    /** Direct dependency names after the removal. */
    dependencies: string[];
}
/** What one update did. */
export interface UpdateReport {
    /** Package name. */
    packageName: string;
    /** Saved spec before the update. */
    from: string;
    /** Spec the update installed. */
    to: string;
    /** The installation. */
    install: InstallReport;
    /** The preceding removal. */
    uninstall: UninstallReport;
}
/** What one repair did. */
export interface RepairReport {
    /** Profile directory basename. */
    packageName: string;
    /** Executable that ran. */
    command: string;
    /** Full argument vector. */
    args: string[];
    /** Process exit code; null when the process never ran. */
    exitCode: number | null;
    /** Captured output, capped at the tail. */
    output: string;
    /** Whether `output` dropped earlier bytes. */
    truncated: boolean;
    /** Whether the profile had a lockfile, which selects `--frozen-lockfile`. */
    hadLockfile: boolean;
    /** Direct dependency names after the repair. */
    dependencies: string[];
    /** Selected bundle layers after the repair. */
    bundles: string[];
}
/** Failure running the package manager, or a refused operation. */
export declare class InstallError extends Error {
    readonly exitCode: number | null;
    readonly output: string;
    /** Management code (`invalid-spec`, `ambiguous-install`, `operation-error`). */
    readonly code: PackageFailureCode;
    /** Classified package-manager failure kind, when the run itself failed. */
    readonly kind: string | null;
    /** Whether `output` dropped earlier bytes. */
    readonly truncated: boolean;
    /** Exact `allowBuilds` keys awaiting an explicit decision after a blocked run. */
    readonly pendingBuilds: string[];
    constructor(message: string, exitCode: number | null, output: string, options?: {
        code?: PackageFailureCode;
        kind?: string | null;
        truncated?: boolean;
        pendingBuilds?: string[];
    });
}
/** Classify a failed run from how it ended and what it printed.
 * @param log Output tail the failure reports.
 * @param timedOut Whether the run outlived its bound.
 * @param cause Spawn error, when the child never ran.
 * @returns The failure kind, `unknown` when nothing names one.
 */
export declare function classifyInstallFailure(log: string, timedOut?: boolean, cause?: NodeJS.ErrnoException): string;
/** Read one install request's package-manager invocation. */
export declare function readManager(value: unknown): PackageManagerInvocation;
/** Append a row mounting `packageName`, when the composition does not already list it. */
export declare function ensureMountRow(file: string, packageName: string): boolean;
/** Remove every row that names `packageName`; returns the number removed. */
export declare function removeMountRows(file: string, packageName: string): number;
/** Install one package into the profile.
 *
 * The run is `add <spec>` (plus `--save-exact` and `--registry=<url>` when the
 * caller supplies them) in the profile directory. A failed run restores
 * `package.json` and the lockfile. On success a bundle package joins
 * `dsh.profile.bundles`; any other package gets a mounting row so the patch
 * composition loads it, with the oracle's "declares no dsh.bundle" warning.
 * @param profileDir Absolute profile directory.
 * @param params `plugins/install` params.
 * @returns What the run and the profile edits did.
 * @throws {InstallError} For an invalid spec, an ambiguous installation, or a failed run.
 */
export declare function installPlugin(profileDir: string, params: unknown): Promise<InstallReport>;
/**
 * Remove one package from the profile: `remove <name>`, drop the rows that
 * mounted it, and deselect it as a bundle layer.
 * @param profileDir Absolute profile directory.
 * @param params `plugins/uninstall` params.
 * @returns What the run and the profile edits did.
 * @throws {InstallError} For a blank name or a failed run.
 */
export declare function uninstallPlugin(profileDir: string, params: unknown): Promise<UninstallReport>;
/**
 * Replace one installed package with a new spec, restoring the saved spec when
 * the installation fails.
 *
 * The caller is expected to have validated update eligibility and the target
 * version; this is the execution half. Removal and installation run without an
 * intermediate reload; the host reloads once after the update returns.
 *
 * @param profileDir Absolute profile directory.
 * @param params `plugins/update` params.
 * @returns The removal and installation reports.
 * @throws {InstallError} For a bad request, a failed removal/install, or a
 * failed restore (with both failures in the message).
 */
export declare function updatePlugin(profileDir: string, params: unknown): Promise<UpdateReport>;
/**
 * Reinstall the profile's dependencies from its manifest and lockfile.
 *
 * The arguments are the oracle's post-rejection repair form: `install` with
 * `--frozen-lockfile` when a lockfile exists, otherwise `--config.lockfile=false`
 * so the restored manifest, not a new lockfile, decides what is present.
 * @param profileDir Absolute profile directory.
 * @param params `plugins/repair` params.
 * @returns What the run and the profile edits did.
 * @throws {InstallError} When the run fails.
 */
export declare function repairProfile(profileDir: string, params: unknown): Promise<RepairReport>;
/** Published versions one package's registry answered. */
export interface VersionList {
    /** Package name. */
    packageName: string;
    /** Published version strings, in the registry's order. */
    versions: string[];
    /** Registry publication times, `version` to ISO 8601, when the registry printed them. */
    publishedAt: Record<string, string>;
    /** Registry dist-tags in registry order, when the registry printed them. */
    distTags: {
        tag: string;
        version: string;
    }[];
}
/** What one exact version's manifest says about replacing an installed bundle. */
export interface VersionFacts {
    /** Package name. */
    name: string;
    /** Exact published version. */
    version: string;
    /** The registry's `engines` object, when present. */
    engines?: unknown;
    /** The registry's `peerDependencies` object, when present. */
    peerDependencies?: unknown;
    /** The registry's deprecation message, when present and non-empty. */
    deprecated?: string;
    /** Whether the version declares a `dsh.bundle`. */
    bundle: boolean;
}
/**
 * Read one exact version's manifest fields.
 *
 * @param profileDir Absolute profile directory.
 * @param params `plugins/version-facts` params (`name`, `version`, optional
 * `registry` and `packageManager`).
 * @returns The manifest fields compatibility reads, the bundle declaration, and
 * the deprecation message.
 * @throws {InstallError} For a bad request, a failed query, or non-JSON output.
 */
export declare function readPackageVersionFacts(profileDir: string, params: unknown): Promise<VersionFacts>;
/**
 * List a package's published versions from the registry.
 *
 * Callers compare and filter with their own semver implementation; this is the
 * package-manager query half.
 *
 * @param profileDir Absolute profile directory.
 * @param params `plugins/versions` params (`name`, optional `registry` and
 * `packageManager`).
 * @returns The package name and the version strings the registry printed.
 * @throws {InstallError} For a bad request, a failed query, or non-JSON output.
 */
export declare function listPackageVersions(profileDir: string, params: unknown): Promise<VersionList>;
/** What toggling one bundle selection did. */
export interface BundleChange {
    /** Bundle package name. */
    name: string;
    /** Requested selection. */
    enabled: boolean;
    /** Whether the manifest selection changed. */
    changed: boolean;
    /** Selected bundles after the change. */
    bundles: string[];
}
/**
 * Select or deselect one installed bundle layer in the profile manifest.
 *
 * @param profileDir Absolute profile directory.
 * @param params `plugins/set-bundle-enabled` params (`name`, `enabled`).
 * @returns The selection result.
 * @throws {InstallError} For a bad request, a missing package, or a package that
 * declares no bundle layer.
 */
export declare function setBundleSelection(profileDir: string, params: unknown): BundleChange;
/** One bundle's detail document. */
export type BundleDocument = {
    status: "found";
    origin: "readme";
    path: string;
    markdown: string;
} | {
    status: "none";
};
/**
 * Read one installed bundle's README as its detail document.
 *
 * The oracle also reads `meta.detail` translations and npm files; this local
 * half returns the package's README (Markdown or plain text) and is bounded to
 * 1 MiB.
 *
 * @param profileDir Absolute profile directory.
 * @param params `plugins/bundle-detail` params (`name`).
 * @returns The document, or `none` when the package has no README.
 * @throws {InstallError} For a bad request or an uninstalled package.
 */
export declare function readBundleDocument(profileDir: string, params: unknown): BundleDocument;
/** What toggling one plugin row did. */
export interface PluginChange {
    /** Loader entry id. */
    entryId: string;
    /** Requested enablement. */
    enabled: boolean;
    /** Whether the patch changed. */
    changed: boolean;
}
/**
 * Write one row's enablement override into the profile's user patch.
 *
 * A map with only `id`/`disabled` is updated in place; otherwise a new override
 * is appended. The Loader applies later patches, so the override wins without
 * touching the bundle or home layers.
 *
 * @param profileDir Absolute profile directory.
 * @param params `plugins/set-plugin-enabled` params (`entryId`, `enabled`).
 * @returns The change.
 * @throws {InstallError} For a bad request or a patch that is not a YAML sequence.
 */
export declare function setPluginSelection(profileDir: string, params: unknown): PluginChange;
/**
 * Inspect one install spec before installing it.
 *
 * Path specs read the local package manifest and check the bundle declaration.
 * Registry/git/tarball specs are accepted without a registry lookup (`bundle`
 * is null), so the install's own validation remains authoritative.
 *
 * @param profileDir Absolute profile directory.
 * @param params `plugins/inspect` params (`spec`).
 * @returns The oracle's inspection union.
 * @throws {InstallError} Only for malformed params.
 */
export declare function inspectInstallSpec(profileDir: string, params: unknown): unknown;
