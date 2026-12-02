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
export type PackageFailureCode = "invalid-spec" | "ambiguous-install" | "operation-error";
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
    constructor(message: string, exitCode: number | null, output: string, options?: {
        code?: PackageFailureCode;
        kind?: string | null;
        truncated?: boolean;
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
/**
 * Install one package into the profile.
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
