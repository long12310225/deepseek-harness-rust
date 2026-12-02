/**
 * Package operations inside one profile directory: install, uninstall, and
 * repair through a host-supplied package manager.
 *
 * The invocation forms, the management error codes, the reverted files on a
 * failed run, and the `dsh.profile.bundles` merge follow the oracle's
 * `@deepseek-ai/dsh-plugin-manager` (`runProfilePnpm`, `installBundle`,
 * `removeBundle`). A profile whose installed package is not a bundle layer
 * still gets a mount row appended to its patch file, because this host
 * composes the tree from bundles and patches; the oracle would only warn.
 */
import { spawn } from "node:child_process";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import { applyEntryPatches, parseEntryYaml, stringifyEntryYaml } from "@deepseek-ai/cordis-plugin-include";
import { InvalidInstallSpecError, parseInstallSpec } from "./install-spec.js";
import { declaresBundle, deleteDependency, directDependencyNames, initProfile, installedManifest, manifestVersion, PROFILE_LOCKFILE_FILENAME, PROFILE_MANIFEST_FILENAME, profileBundles, readProfileManifest, reconcileAllBundles, reconcileInstalledBundles, recordedDependencySpec, setDependency, setProfileBundles, writeProfileManifest, } from "./manifest.js";
import { PROFILE_PATCH_FILENAME } from "./profile.js";
/** Failure running the package manager, or a refused operation. */
export class InstallError extends Error {
    exitCode;
    output;
    /** Management code (`invalid-spec`, `ambiguous-install`, `operation-error`). */
    code;
    /** Classified package-manager failure kind, when the run itself failed. */
    kind;
    /** Whether `output` dropped earlier bytes. */
    truncated;
    constructor(message, exitCode, output, options = {}) {
        super(message);
        this.name = "InstallError";
        this.exitCode = exitCode;
        this.output = output;
        this.code = options.code ?? "operation-error";
        this.kind = options.kind ?? null;
        this.truncated = options.truncated ?? false;
    }
}
/** Output cap for one captured package-manager run. */
const OUTPUT_CAP = 64 * 1024;
/** Deadline for one package-manager operation. */
const OPERATION_TIMEOUT_MS = 120_000;
/** Patterns in the order they decide a failure kind; the oracle's order. */
const FAILURE_KINDS = [
    ["build-blocked", /ERR_PNPM_IGNORED_BUILDS|Ignored build scripts|ERR_PNPM_GIT_DEP_PREPARE_NOT_ALLOWED/],
    ["not-found", /ERR_PNPM_FETCH_404|\bE404\b|404 Not Found|Not Found - GET/],
    ["no-matching-version", /ERR_PNPM_NO_MATCHING_VERSION|\bETARGET\b|No matching version/],
    ["disk-full", /\bENOSPC\b|no space left on device/i],
    ["permission", /\bEACCES\b|\bEPERM\b|permission denied/i],
    ["integrity", /ERR_PNPM_TARBALL_INTEGRITY|ERR_PNPM_BAD_TARBALL_SIZE|\bEINTEGRITY\b/],
    ["unknown", /The requested URL returned error: 40[134]\b/],
    ["network", /\bENOTFOUND\b|\bECONNRESET\b|\bETIMEDOUT\b|\bECONNREFUSED\b|\bEAI_AGAIN\b|ERR_PNPM_META_FETCH_FAIL|ERR_PNPM_FETCH_5\d\d|ERR_PNPM_FETCH_TIMEOUT|\bFETCH_ERROR\b|socket hang up|Could not resolve host|unable to access/],
];
function isRecord(value) {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}
/** Classify a failed run from how it ended and what it printed.
 * @param log Output tail the failure reports.
 * @param timedOut Whether the run outlived its bound.
 * @param cause Spawn error, when the child never ran.
 * @returns The failure kind, `unknown` when nothing names one.
 */
export function classifyInstallFailure(log, timedOut = false, cause) {
    if (timedOut)
        return "timeout";
    if (cause?.code === "ENOENT")
        return "pnpm-missing";
    for (const [kind, pattern] of FAILURE_KINDS) {
        if (pattern.test(log))
            return kind;
    }
    return "unknown";
}
/** Read one install request's package-manager invocation. */
export function readManager(value) {
    if (value === undefined || value === null)
        return {};
    if (!isRecord(value))
        throw new TypeError("packageManager must be an object");
    const command = value["command"];
    if (command !== undefined && typeof command !== "string")
        throw new TypeError("packageManager.command must be a string");
    const args = value["args"];
    if (args !== undefined && (!Array.isArray(args) || !args.every(item => typeof item === "string"))) {
        throw new TypeError("packageManager.args must be a list of strings");
    }
    const env = value["env"];
    if (env !== undefined && !isRecord(env))
        throw new TypeError("packageManager.env must be an object");
    if (isRecord(env)) {
        for (const [key, entry] of Object.entries(env)) {
            if (typeof entry !== "string")
                throw new TypeError(`packageManager.env.${key} must be a string`);
        }
    }
    return {
        ...(typeof command === "string" ? { command } : {}),
        ...(Array.isArray(args) ? { args: args } : {}),
        ...(isRecord(env) ? { env: env } : {}),
    };
}
/** Read the optional registry a run asks. `null` asks the one pnpm's own configuration names. */
function readRegistry(value) {
    if (value === undefined || value === null)
        return undefined;
    if (typeof value !== "string")
        throw new InstallError("registry must be a string or null", null, "", { code: "invalid-spec" });
    if (!/^https?:\/\/\S+$/.test(value)) {
        throw new InstallError(`plugin-manager: a registry must be an http(s) URL: ${value}`, null, "", { code: "invalid-spec" });
    }
    return value;
}
function runPackageManager(profileDir, manager, tail) {
    const command = manager.command ?? process.env["DSH_PNPM"] ?? "pnpm";
    const args = [...(manager.args ?? []), ...tail];
    const rendered = `${command} ${args.join(" ")}`;
    return new Promise((resolve, reject) => {
        const child = spawn(command, args, {
            cwd: profileDir,
            env: { ...process.env, ...manager.env },
            windowsHide: true,
            stdio: ["ignore", "pipe", "pipe"],
        });
        let output = "";
        let truncated = false;
        const collect = (chunk) => {
            output += chunk.toString("utf8");
            if (output.length > OUTPUT_CAP) {
                truncated = true;
                output = output.slice(output.length - OUTPUT_CAP);
            }
        };
        child.stdout?.on("data", collect);
        child.stderr?.on("data", collect);
        const timer = setTimeout(() => {
            child.kill();
            reject(new InstallError(`${rendered} timed out after ${String(OPERATION_TIMEOUT_MS)}ms`, null, output, { kind: "timeout", truncated }));
        }, OPERATION_TIMEOUT_MS);
        timer.unref();
        child.on("error", (error) => {
            clearTimeout(timer);
            reject(new InstallError(`cannot run ${command}: ${String(error)}`, null, output, {
                kind: classifyInstallFailure(output, false, error),
                truncated,
            }));
        });
        child.on("close", (code) => {
            clearTimeout(timer);
            resolve({ exitCode: code, output, truncated });
        });
    });
}
function readOptional(path) {
    try {
        return readFileSync(path, "utf8");
    }
    catch (error) {
        if (error.code === "ENOENT")
            return undefined;
        throw error;
    }
}
function saveProfileFiles(profileDir) {
    return {
        manifest: readOptional(join(profileDir, PROFILE_MANIFEST_FILENAME)),
        lockfile: readOptional(join(profileDir, PROFILE_LOCKFILE_FILENAME)),
    };
}
/** Put the files the package manager rewrote back; downloaded files stay in its store. */
function restoreProfileFiles(profileDir, saved) {
    const restore = (name, text) => {
        const path = join(profileDir, name);
        if (text === undefined)
            rmSync(path, { force: true });
        else
            writeFileSync(path, text);
    };
    restore(PROFILE_MANIFEST_FILENAME, saved.manifest);
    restore(PROFILE_LOCKFILE_FILENAME, saved.lockfile);
}
/** Read the profile patch list, if the file exists. */
function readPatchList(file) {
    if (!existsSync(file))
        return [];
    const parsed = parseEntryYaml(readFileSync(file, "utf8"));
    if (!Array.isArray(parsed))
        throw new Error(`${file} must hold a top-level YAML array of loader patch entries`);
    return parsed;
}
/** Whether a composed tree already mounts `packageName`. */
function mountsPackage(patches, packageName) {
    const rows = applyEntryPatches([], patches).data;
    const visit = (entries) => entries.some(entry => entry.name === packageName || entry.id === packageName
        || (entry.group === true && Array.isArray(entry.config) && visit(entry.config)));
    return visit(rows);
}
/** Append a row mounting `packageName`, when the composition does not already list it. */
export function ensureMountRow(file, packageName) {
    const patches = readPatchList(file);
    if (mountsPackage(patches, packageName))
        return false;
    patches.push({ insert: [{ id: packageName, name: packageName }] });
    writeFileSync(file, stringifyEntryYaml(patches));
    return true;
}
/** Remove every row that names `packageName`; returns the number removed. */
export function removeMountRows(file, packageName) {
    const patches = readPatchList(file);
    let removed = 0;
    const filterList = (entries) => entries.filter(entry => {
        const match = entry.name === packageName || entry.id === packageName;
        if (match)
            removed += 1;
        if (entry.group === true && Array.isArray(entry.config)) {
            entry.config = filterList(entry.config);
        }
        return !match;
    });
    for (const patch of patches) {
        if (Array.isArray(patch.insert)) {
            patch.insert = filterList(patch.insert);
        }
        if (Array.isArray(patch.config)) {
            patch.config = filterList(patch.config);
        }
    }
    const kept = patches.filter(patch => !(patch.insert !== undefined && patch.insert.length === 0 && Object.keys(patch).length === 1));
    if (removed > 0)
        writeFileSync(file, stringifyEntryYaml(kept));
    return removed;
}
/** Initialize the profile when the host booted a directory that has no manifest yet. */
function ensureProfileManifest(profileDir) {
    if (!existsSync(join(profileDir, PROFILE_MANIFEST_FILENAME)))
        initProfile(profileDir, []);
}
/** The package name a local install path declares, when its manifest can be read. */
function packageNameAt(directory) {
    const path = join(directory, "package.json");
    try {
        const parsed = JSON.parse(readFileSync(path, "utf8"));
        if (isRecord(parsed) && typeof parsed["name"] === "string" && parsed["name"].trim() !== "")
            return parsed["name"];
    }
    catch {
        // A path the manifest cannot be read from is left to the package manager.
    }
    return undefined;
}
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
export async function installPlugin(profileDir, params) {
    if (!isRecord(params))
        throw new InstallError("plugins/install params must be an object", null, "", { code: "invalid-spec" });
    const spec = params["spec"];
    if (typeof spec !== "string" || spec.trim() === "") {
        throw new InstallError("plugins/install spec must be a non-empty string", null, "", { code: "invalid-spec" });
    }
    if (spec.trim().startsWith("-")) {
        throw new InstallError(`plugin-manager: not a package spec: ${spec.trim()}`, null, "", { code: "invalid-spec" });
    }
    const manager = readManager(params["packageManager"]);
    const saveExact = params["saveExact"] === true;
    const registry = readRegistry(params["registry"]);
    let parsed;
    try {
        parsed = parseInstallSpec(spec);
    }
    catch (error) {
        if (error instanceof InvalidInstallSpecError) {
            throw new InstallError(error.message, null, "", { code: "invalid-spec" });
        }
        throw new InstallError(error instanceof Error ? error.message : String(error), null, "", { code: "invalid-spec" });
    }
    ensureProfileManifest(profileDir);
    const beforeDependencies = directDependencyNames(readProfileManifest(profileDir));
    const saved = saveProfileFiles(profileDir);
    const tail = [
        "add",
        parsed.spec,
        ...(saveExact ? ["--save-exact"] : []),
        ...(registry === undefined ? [] : [`--registry=${registry}`]),
    ];
    let run;
    try {
        run = await runPackageManager(profileDir, manager, tail);
    }
    catch (error) {
        restoreProfileFiles(profileDir, saved);
        throw error;
    }
    if (run.exitCode !== 0) {
        restoreProfileFiles(profileDir, saved);
        throw new InstallError(`package manager exited with ${String(run.exitCode)} while installing ${parsed.spec}`, run.exitCode, run.output, { kind: classifyInstallFailure(run.output), truncated: run.truncated });
    }
    try {
        const after = readProfileManifest(profileDir);
        const added = directDependencyNames(after).filter(name => !beforeDependencies.includes(name));
        let target;
        if (parsed.kind === "registry")
            target = parsed.name;
        else if (parsed.kind === "path")
            target = packageNameAt(parsed.path);
        if (target === undefined && added.length === 1)
            target = added[0];
        if (target === undefined) {
            throw new InstallError("plugin-manager: the installation did not add exactly one package; install it by its package name", null, run.output, { code: "ambiguous-install", truncated: run.truncated });
        }
        if (added.length > 1 && !added.includes(target)) {
            throw new InstallError(`plugin-manager: the installation added ${added.join(", ")}; install one package at a time`, null, run.output, { code: "ambiguous-install", truncated: run.truncated });
        }
        const installed = installedManifest(profileDir, target);
        let isBundle = false;
        if (installed !== undefined) {
            try {
                isBundle = declaresBundle(installed);
            }
            catch (error) {
                throw new InstallError(`dsh: installation rejected: Cannot validate installed package ${target}: ${error instanceof Error ? error.message : String(error)}`, null, run.output, { kind: "unknown", truncated: run.truncated });
            }
        }
        const dependencyChanged = setDependency(after, target, recordedDependencySpec(parsed, installed === undefined ? undefined : manifestVersion(installed), saveExact));
        if (dependencyChanged)
            writeProfileManifest(profileDir, after);
        const warnings = [];
        reconcileInstalledBundles(profileDir, beforeDependencies, warnings);
        let bundle = null;
        let mounted = false;
        if (isBundle) {
            bundle = target;
        }
        else {
            mounted = ensureMountRow(join(profileDir, PROFILE_PATCH_FILENAME), target);
        }
        return {
            packageName: target,
            command: manager.command ?? process.env["DSH_PNPM"] ?? "pnpm",
            args: [...(manager.args ?? []), ...tail],
            exitCode: run.exitCode,
            output: run.output,
            truncated: run.truncated,
            rowAdded: mounted,
            bundle,
            version: installed === undefined ? null : (manifestVersion(installed) ?? null),
            warnings,
            dependencies: directDependencyNames(readProfileManifest(profileDir)),
        };
    }
    catch (error) {
        // pnpm has exited by now, so the files it rewrote go back as they were.
        restoreProfileFiles(profileDir, saved);
        if (error instanceof InstallError)
            throw error;
        throw new InstallError(`dsh: installation rejected: ${error instanceof Error ? error.message : String(error)}`, null, run.output, { kind: "unknown", truncated: run.truncated });
    }
}
/**
 * Remove one package from the profile: `remove <name>`, drop the rows that
 * mounted it, and deselect it as a bundle layer.
 * @param profileDir Absolute profile directory.
 * @param params `plugins/uninstall` params.
 * @returns What the run and the profile edits did.
 * @throws {InstallError} For a blank name or a failed run.
 */
export async function uninstallPlugin(profileDir, params) {
    if (!isRecord(params))
        throw new InstallError("plugins/uninstall params must be an object", null, "", { code: "invalid-spec" });
    const name = params["name"];
    if (typeof name !== "string" || name.trim() === "") {
        throw new InstallError("plugins/uninstall name must be a non-empty string", null, "", { code: "invalid-spec" });
    }
    const packageName = name.trim();
    const manager = readManager(params["packageManager"]);
    const registry = readRegistry(params["registry"]);
    const saved = saveProfileFiles(profileDir);
    const tail = ["remove", packageName, ...(registry === undefined ? [] : [`--config.registry=${registry}`])];
    let run;
    try {
        run = await runPackageManager(profileDir, manager, tail);
    }
    catch (error) {
        restoreProfileFiles(profileDir, saved);
        throw error;
    }
    if (run.exitCode !== 0) {
        restoreProfileFiles(profileDir, saved);
        throw new InstallError(`package manager exited with ${String(run.exitCode)} while removing ${packageName}`, run.exitCode, run.output, { kind: classifyInstallFailure(run.output), truncated: run.truncated });
    }
    const rowsRemoved = removeMountRows(join(profileDir, PROFILE_PATCH_FILENAME), packageName);
    const manifest = readProfileManifest(profileDir);
    let changed = deleteDependency(manifest, packageName);
    const bundles = profileBundles(manifest);
    const bundleDeselected = bundles.includes(packageName);
    if (bundleDeselected) {
        setProfileBundles(manifest, bundles.filter(bundle => bundle !== packageName));
        changed = true;
    }
    if (changed)
        writeProfileManifest(profileDir, manifest);
    return {
        packageName,
        command: manager.command ?? process.env["DSH_PNPM"] ?? "pnpm",
        args: [...(manager.args ?? []), ...tail],
        exitCode: run.exitCode,
        output: run.output,
        truncated: run.truncated,
        rowsRemoved,
        bundleDeselected,
        dependencies: directDependencyNames(readProfileManifest(profileDir)),
    };
}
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
export async function repairProfile(profileDir, params) {
    if (!isRecord(params))
        throw new InstallError("plugins/repair params must be an object", null, "", { code: "invalid-spec" });
    const manager = readManager(params["packageManager"]);
    const hadLockfile = existsSync(join(profileDir, PROFILE_LOCKFILE_FILENAME));
    ensureProfileManifest(profileDir);
    const tail = ["install", hadLockfile ? "--frozen-lockfile" : "--config.lockfile=false"];
    const run = await runPackageManager(profileDir, manager, tail);
    if (run.exitCode !== 0) {
        throw new InstallError(`package manager exited with ${String(run.exitCode)} while repairing ${basename(profileDir)}`, run.exitCode, run.output, { kind: classifyInstallFailure(run.output), truncated: run.truncated });
    }
    reconcileAllBundles(profileDir);
    const manifest = readProfileManifest(profileDir);
    return {
        packageName: basename(profileDir),
        command: manager.command ?? process.env["DSH_PNPM"] ?? "pnpm",
        args: [...(manager.args ?? []), ...tail],
        exitCode: run.exitCode,
        output: run.output,
        truncated: run.truncated,
        hadLockfile,
        dependencies: directDependencyNames(manifest),
        bundles: profileBundles(manifest),
    };
}
//# sourceMappingURL=plugins.js.map