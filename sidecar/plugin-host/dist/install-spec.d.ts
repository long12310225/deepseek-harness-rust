/**
 * One spec read into its form. A git spec and a tarball URL carry the `host`
 * the package manager fetches them from, which no registry stands in for.
 */
export type ParsedInstallSpec = {
    readonly kind: "registry";
    readonly spec: string;
    readonly name: string;
    readonly range?: string;
} | {
    readonly kind: "path";
    readonly spec: string;
    readonly path: string;
} | {
    readonly kind: "tarball";
    readonly spec: string;
    readonly path?: string;
    readonly host?: string;
} | {
    readonly kind: "git";
    readonly spec: string;
    readonly host: string;
};
/** A spec neither the package manager nor the registry would take; `reason` is what the person reads. */
export declare class InvalidInstallSpecError extends Error {
    readonly spec: string;
    readonly reason: string;
    constructor(spec: string, reason: string);
}
/**
 * Read a spec into its form. A path must be absolute: the host's working
 * directory means nothing here, and a relative path resolved against the
 * profile would point inside it.
 * @param raw The spec as typed.
 * @returns The parsed spec.
 * @throws {InvalidInstallSpecError} For an empty spec, a relative path, a name
 * the registry would refuse, or a URL that is neither a git host nor a tarball.
 */
export declare function parseInstallSpec(raw: string): ParsedInstallSpec;
/**
 * The package name a spec names before the package manager runs.
 * @param spec A parsed registry spec's name, or the trimmed spec itself.
 * @returns The package name, for `registry` and `path` specs only.
 */
export declare function packageNameOf(spec: string): string;
