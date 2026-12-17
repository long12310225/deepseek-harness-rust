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
import { basename, isAbsolute, join, resolve } from "node:path";
import { applyEntryPatches, parseEntryYaml, stringifyEntryYaml, type PatchOptions } from "@deepseek-ai/cordis-plugin-include";
import { isMap, isSeq, parseDocument } from "yaml";
import type { EntryOptions } from "@deepseek-ai/cordis-plugin-loader";
import { InvalidInstallSpecError, parseInstallSpec, type ParsedInstallSpec } from "./install-spec.js";
import { approveBuilds, recordPendingBuilds } from "./build-approval.js";
import {
  declaresBundle,
  deleteDependency,
  dependencyValue,
  directDependencyNames,
  initProfile,
  installedManifest,
  manifestVersion,
  PROFILE_LOCKFILE_FILENAME,
  PROFILE_MANIFEST_FILENAME,
  profileBundles,
  readProfileManifest,
  reconcileAllBundles,
  reconcileInstalledBundles,
  recordedDependencySpec,
  setDependency,
  setProfileBundles,
  writeProfileManifest,
} from "./manifest.js";
import { PROFILE_PATCH_FILENAME } from "./profile.js";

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

/** Whether a manifest dependency value is already a complete install spec. */
function looksLikeFullSpec(value: string): boolean {
  return value.startsWith("git+")
    || value.startsWith("github:")
    || value.startsWith("gitlab:")
    || value.startsWith("bitbucket:")
    || value.startsWith("http://")
    || value.startsWith("https://")
    || value.startsWith("file:")
    || value.startsWith("link:")
    || value.startsWith("workspace:")
    || value.startsWith(".")
    || value.startsWith("~")
    || value.startsWith("/")
    || value.includes("#");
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
export class InstallError extends Error {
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

  constructor(
    message: string,
    exitCode: number | null,
    output: string,
    options: { code?: PackageFailureCode; kind?: string | null; truncated?: boolean; pendingBuilds?: string[] } = {},
  ) {
    super(message);
    this.name = "InstallError";
    this.exitCode = exitCode;
    this.output = output;
    this.code = options.code ?? "operation-error";
    this.kind = options.kind ?? null;
    this.truncated = options.truncated ?? false;
    this.pendingBuilds = options.pendingBuilds ?? [];
  }
}

/** Output cap for one captured package-manager run. */
const OUTPUT_CAP = 64 * 1024;

/** Deadline for one package-manager query that produces no progress output. */
const QUERY_TIMEOUT_MS = 120_000;

/** How long an install may stay silent before it is terminated; downloads keep resetting it. */
const OPERATION_SILENCE_MS = 600_000;

/** Patterns in the order they decide a failure kind; the oracle's order. */
const FAILURE_KINDS: readonly [string, RegExp][] = [
  ["build-blocked", /ERR_PNPM_IGNORED_BUILDS|Ignored build scripts|ERR_PNPM_GIT_DEP_PREPARE_NOT_ALLOWED/],
  ["not-found", /ERR_PNPM_FETCH_404|\bE404\b|404 Not Found|Not Found - GET/],
  ["no-matching-version", /ERR_PNPM_NO_MATCHING_VERSION|\bETARGET\b|No matching version/],
  ["disk-full", /\bENOSPC\b|no space left on device/i],
  ["permission", /\bEACCES\b|\bEPERM\b|permission denied/i],
  ["integrity", /ERR_PNPM_TARBALL_INTEGRITY|ERR_PNPM_BAD_TARBALL_SIZE|\bEINTEGRITY\b/],
  ["unknown", /The requested URL returned error: 40[134]\b/],
  ["network", /\bENOTFOUND\b|\bECONNRESET\b|\bETIMEDOUT\b|\bECONNREFUSED\b|\bEAI_AGAIN\b|ERR_PNPM_META_FETCH_FAIL|ERR_PNPM_FETCH_5\d\d|ERR_PNPM_FETCH_TIMEOUT|\bFETCH_ERROR\b|socket hang up|Could not resolve host|unable to access/],
];

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Classify a failed run from how it ended and what it printed.
 * @param log Output tail the failure reports.
 * @param timedOut Whether the run outlived its bound.
 * @param cause Spawn error, when the child never ran.
 * @returns The failure kind, `unknown` when nothing names one.
 */
export function classifyInstallFailure(
  log: string,
  timedOut = false,
  cause?: NodeJS.ErrnoException,
): string {
  if (timedOut) return "timeout";
  if (cause?.code === "ENOENT") return "pnpm-missing";
  for (const [kind, pattern] of FAILURE_KINDS) {
    if (pattern.test(log)) return kind;
  }
  return "unknown";
}

/** Read one install request's package-manager invocation. */
export function readManager(value: unknown): PackageManagerInvocation {
  if (value === undefined || value === null) return {};
  if (!isRecord(value)) throw new TypeError("packageManager must be an object");
  const command = value["command"];
  if (command !== undefined && typeof command !== "string") throw new TypeError("packageManager.command must be a string");
  const args = value["args"];
  if (args !== undefined && (!Array.isArray(args) || !args.every(item => typeof item === "string"))) {
    throw new TypeError("packageManager.args must be a list of strings");
  }
  const env = value["env"];
  if (env !== undefined && !isRecord(env)) throw new TypeError("packageManager.env must be an object");
  if (isRecord(env)) {
    for (const [key, entry] of Object.entries(env)) {
      if (typeof entry !== "string") throw new TypeError(`packageManager.env.${key} must be a string`);
    }
  }
  return {
    ...(typeof command === "string" ? { command } : {}),
    ...(Array.isArray(args) ? { args: args as string[] } : {}),
    ...(isRecord(env) ? { env: env as Record<string, string> } : {}),
  };
}

/** Read the optional registry a run asks. `null` asks the one pnpm's own configuration names. */
function readRegistry(value: unknown): string | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== "string") throw new InstallError("registry must be a string or null", null, "", { code: "invalid-spec" });
  if (!/^https?:\/\/\S+$/.test(value)) {
    throw new InstallError(`plugin-manager: a registry must be an http(s) URL: ${value}`, null, "", { code: "invalid-spec" });
  }
  return value;
}

interface RunResult {
  exitCode: number | null;
  output: string;
  truncated: boolean;
}

/**
 * Resolve the package-manager program and its argument prefix.
 *
 * The Harness runtime ships pnpm as a Node entry script; on Windows (and any
 * host without a `pnpm` shim) that script must run through `process.execPath`
 * rather than being spawned directly.
 */
function resolvePackageManager(manager: PackageManagerInvocation): { command: string; prefix: string[] } {
  const configured = manager.command ?? process.env["DSH_PNPM"] ?? "pnpm";
  if (/\.(?:c|m)?js$/i.test(configured)) {
    return { command: process.execPath, prefix: [configured] };
  }
  return { command: configured, prefix: [] };
}

function runPackageManager(profileDir: string, manager: PackageManagerInvocation, tail: readonly string[]): Promise<RunResult> {
  const { command, prefix } = resolvePackageManager(manager);
  const args = [...prefix, ...(manager.args ?? []), ...tail];
  const rendered = `${command} ${args.join(" ")}`;
  return new Promise<RunResult>((resolve, reject) => {
    const child = spawn(command, args, {
      cwd: profileDir,
      env: { ...process.env, ...manager.env, CI: manager.env?.["CI"] ?? process.env["CI"] ?? "true" },
      windowsHide: true,
      stdio: ["ignore", "pipe", "pipe"],
    });
    let output = "";
    let truncated = false;
    let timer: NodeJS.Timeout | undefined;
    const arm = (): void => {
      if (timer !== undefined) clearTimeout(timer);
      timer = setTimeout(() => {
        child.kill();
        reject(new InstallError(
          `${rendered} produced no output for ${String(OPERATION_SILENCE_MS)}ms`,
          null,
          output,
          { kind: "timeout", truncated },
        ));
      }, OPERATION_SILENCE_MS);
      timer.unref();
    };
    const collect = (chunk: Buffer): void => {
      output += chunk.toString("utf8");
      if (output.length > OUTPUT_CAP) {
        truncated = true;
        output = output.slice(output.length - OUTPUT_CAP);
      }
      arm();
    };
    child.stdout?.on("data", collect);
    child.stderr?.on("data", collect);
    arm();
    child.on("error", (error) => {
      clearTimeout(timer);
      reject(new InstallError(`cannot run ${command}: ${String(error)}`, null, output, {
        kind: classifyInstallFailure(output, false, error as NodeJS.ErrnoException),
        truncated,
      }));
    });
    child.on("close", (code) => {
      clearTimeout(timer);
      resolve({ exitCode: code, output, truncated });
    });
  });
}

/** The profile files a package operation may rewrite, as they are now. */
interface SavedProfileFiles {
  manifest: string | undefined;
  lockfile: string | undefined;
}

function readOptional(path: string): string | undefined {
  try {
    return readFileSync(path, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

function saveProfileFiles(profileDir: string): SavedProfileFiles {
  return {
    manifest: readOptional(join(profileDir, PROFILE_MANIFEST_FILENAME)),
    lockfile: readOptional(join(profileDir, PROFILE_LOCKFILE_FILENAME)),
  };
}

/** Put the files the package manager rewrote back; downloaded files stay in its store. */
function restoreProfileFiles(profileDir: string, saved: SavedProfileFiles): void {
  const restore = (name: string, text: string | undefined): void => {
    const path = join(profileDir, name);
    if (text === undefined) rmSync(path, { force: true });
    else writeFileSync(path, text);
  };
  restore(PROFILE_MANIFEST_FILENAME, saved.manifest);
  restore(PROFILE_LOCKFILE_FILENAME, saved.lockfile);
}

/** Read the profile patch list, if the file exists. */
function readPatchList(file: string): PatchOptions[] {
  if (!existsSync(file)) return [];
  const parsed: unknown = parseEntryYaml(readFileSync(file, "utf8"));
  if (!Array.isArray(parsed)) throw new Error(`${file} must hold a top-level YAML array of loader patch entries`);
  return parsed as PatchOptions[];
}

/** Whether a composed tree already mounts `packageName`. */
function mountsPackage(patches: PatchOptions[], packageName: string): boolean {
  const rows = applyEntryPatches([], patches).data;
  const visit = (entries: EntryOptions[]): boolean =>
    entries.some(entry => entry.name === packageName || entry.id === packageName
      || (entry.group === true && Array.isArray(entry.config) && visit(entry.config as EntryOptions[])));
  return visit(rows);
}

/** Append a row mounting `packageName`, when the composition does not already list it. */
export function ensureMountRow(file: string, packageName: string): boolean {
  const patches = readPatchList(file);
  if (mountsPackage(patches, packageName)) return false;
  patches.push({ insert: [{ id: packageName, name: packageName }] });
  writeFileSync(file, stringifyEntryYaml(patches));
  return true;
}

/** Remove every row that names `packageName`; returns the number removed. */
export function removeMountRows(file: string, packageName: string): number {
  const patches = readPatchList(file);
  let removed = 0;
  const filterList = (entries: EntryOptions[]): EntryOptions[] =>
    entries.filter(entry => {
      const match = entry.name === packageName || entry.id === packageName;
      if (match) removed += 1;
      if (entry.group === true && Array.isArray(entry.config)) {
        entry.config = filterList(entry.config as EntryOptions[]);
      }
      return !match;
    });
  for (const patch of patches) {
    if (Array.isArray(patch.insert)) {
      patch.insert = filterList(patch.insert);
    }
    if (Array.isArray(patch.config)) {
      patch.config = filterList(patch.config as EntryOptions[]);
    }
  }
  const kept = patches.filter(patch => !(patch.insert !== undefined && patch.insert.length === 0 && Object.keys(patch).length === 1));
  if (removed > 0) writeFileSync(file, stringifyEntryYaml(kept));
  return removed;
}

/** Initialize the profile when the host booted a directory that has no manifest yet. */
function ensureProfileManifest(profileDir: string): void {
  if (!existsSync(join(profileDir, PROFILE_MANIFEST_FILENAME))) initProfile(profileDir, []);
}

/** The package name a local install path declares, when its manifest can be read. */
function packageNameAt(directory: string): string | undefined {
  const path = join(directory, "package.json");
  try {
    const parsed: unknown = JSON.parse(readFileSync(path, "utf8"));
    if (isRecord(parsed) && typeof parsed["name"] === "string" && parsed["name"].trim() !== "") return parsed["name"];
  } catch {
    // A path the manifest cannot be read from is left to the package manager.
  }
  return undefined;
}

/** Read the pending build scripts the caller explicitly allowed. */
function readApprovedBuilds(value: unknown): string[] {
  if (value === undefined) return [];
  if (!Array.isArray(value) || !value.every((name) => typeof name === "string" && name.trim() !== "")) {
    throw new InstallError("approvedBuilds must be a list of package names", null, "", { code: "invalid-spec" });
  }
  return [...new Set(value.map((name) => name.trim()))];
}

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
export async function installPlugin(profileDir: string, params: unknown): Promise<InstallReport> {
  if (!isRecord(params)) throw new InstallError("plugins/install params must be an object", null, "", { code: "invalid-spec" });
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
  const approvedBuilds = readApprovedBuilds(params["approvedBuilds"]);
  let parsed: ParsedInstallSpec;
  try {
    parsed = parseInstallSpec(spec);
  } catch (error) {
    if (error instanceof InvalidInstallSpecError) {
      throw new InstallError(error.message, null, "", { code: "invalid-spec" });
    }
    throw new InstallError(error instanceof Error ? error.message : String(error), null, "", { code: "invalid-spec" });
  }
  ensureProfileManifest(profileDir);
  const beforeDependencies = directDependencyNames(readProfileManifest(profileDir));
  const saved = saveProfileFiles(profileDir);
  if (approvedBuilds.length > 0) {
    try {
      approveBuilds(profileDir, approvedBuilds);
    } catch (error) {
      throw new InstallError(
        error instanceof Error ? error.message : String(error),
        null,
        "",
        { kind: "stale-approval" },
      );
    }
  }
  const tail = [
    "add",
    parsed.spec,
    ...(saveExact ? ["--save-exact"] : []),
    ...(registry === undefined ? [] : [`--registry=${registry}`]),
  ];
  let run: RunResult;
  try {
    run = await runPackageManager(profileDir, manager, tail);
  } catch (error) {
    restoreProfileFiles(profileDir, saved);
    throw error;
  }
  if (run.exitCode !== 0) {
    restoreProfileFiles(profileDir, saved);
    const kind = classifyInstallFailure(run.output);
    let pendingBuilds: string[] = [];
    if (kind === "build-blocked") {
      try {
        pendingBuilds = recordPendingBuilds(profileDir, run.output);
      } catch {
        // The original package-manager failure stays authoritative.
      }
    }
    throw new InstallError(
      `package manager exited with ${String(run.exitCode)} while installing ${parsed.spec}`,
      run.exitCode,
      run.output,
      { kind, truncated: run.truncated, pendingBuilds },
    );
  }
  try {
    const after = readProfileManifest(profileDir);
    const added = directDependencyNames(after).filter(name => !beforeDependencies.includes(name));
    let target: string | undefined;
    if (parsed.kind === "registry") target = parsed.name;
    else if (parsed.kind === "path") target = packageNameAt(parsed.path);
    if (target === undefined && added.length === 1) target = added[0];
    if (target === undefined) {
      throw new InstallError(
        "plugin-manager: the installation did not add exactly one package; install it by its package name",
        null,
        run.output,
        { code: "ambiguous-install", truncated: run.truncated },
      );
    }
    if (added.length > 1 && !added.includes(target)) {
      throw new InstallError(
        `plugin-manager: the installation added ${added.join(", ")}; install one package at a time`,
        null,
        run.output,
        { code: "ambiguous-install", truncated: run.truncated },
      );
    }
    const installed = installedManifest(profileDir, target);
    let isBundle = false;
    if (installed !== undefined) {
      try {
        isBundle = declaresBundle(installed);
      } catch (error) {
        throw new InstallError(
          `dsh: installation rejected: Cannot validate installed package ${target}: ${error instanceof Error ? error.message : String(error)}`,
          null,
          run.output,
          { kind: "unknown", truncated: run.truncated },
        );
      }
    }
    const dependencyChanged = setDependency(
      after,
      target,
      recordedDependencySpec(parsed, installed === undefined ? undefined : manifestVersion(installed), saveExact),
    );
    if (dependencyChanged) writeProfileManifest(profileDir, after);
    const warnings: string[] = [];
    reconcileInstalledBundles(profileDir, beforeDependencies, warnings);
    let bundle: string | null = null;
    let mounted = false;
    if (isBundle) {
      bundle = target;
    } else {
      mounted = ensureMountRow(join(profileDir, PROFILE_PATCH_FILENAME), target);
    }
    return {
      packageName: target,
      command: resolvePackageManager(manager).command,
      args: [...resolvePackageManager(manager).prefix, ...(manager.args ?? []), ...tail],
      exitCode: run.exitCode,
      output: run.output,
      truncated: run.truncated,
      rowAdded: mounted,
      bundle,
      version: installed === undefined ? null : (manifestVersion(installed) ?? null),
      approvedBuilds,
      warnings,
      dependencies: directDependencyNames(readProfileManifest(profileDir)),
    };
  } catch (error) {
    // pnpm has exited by now, so the files it rewrote go back as they were.
    restoreProfileFiles(profileDir, saved);
    if (error instanceof InstallError) throw error;
    throw new InstallError(
      `dsh: installation rejected: ${error instanceof Error ? error.message : String(error)}`,
      null,
      run.output,
      { kind: "unknown", truncated: run.truncated },
    );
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
export async function uninstallPlugin(profileDir: string, params: unknown): Promise<UninstallReport> {
  if (!isRecord(params)) throw new InstallError("plugins/uninstall params must be an object", null, "", { code: "invalid-spec" });
  const name = params["name"];
  if (typeof name !== "string" || name.trim() === "") {
    throw new InstallError("plugins/uninstall name must be a non-empty string", null, "", { code: "invalid-spec" });
  }
  const packageName = name.trim();
  const manager = readManager(params["packageManager"]);
  const registry = readRegistry(params["registry"]);
  const saved = saveProfileFiles(profileDir);
  const tail = ["remove", packageName, ...(registry === undefined ? [] : [`--config.registry=${registry}`])];
  let run: RunResult;
  try {
    run = await runPackageManager(profileDir, manager, tail);
  } catch (error) {
    restoreProfileFiles(profileDir, saved);
    throw error;
  }
  if (run.exitCode !== 0) {
    restoreProfileFiles(profileDir, saved);
    throw new InstallError(
      `package manager exited with ${String(run.exitCode)} while removing ${packageName}`,
      run.exitCode,
      run.output,
      { kind: classifyInstallFailure(run.output), truncated: run.truncated },
    );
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
  if (changed) writeProfileManifest(profileDir, manifest);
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
export async function updatePlugin(profileDir: string, params: unknown): Promise<UpdateReport> {
  if (!isRecord(params)) throw new InstallError("plugins/update params must be an object", null, "", { code: "invalid-spec" });
  const name = params["name"];
  if (typeof name !== "string" || name.trim() === "") {
    throw new InstallError("plugins/update name must be a non-empty string", null, "", { code: "invalid-spec" });
  }
  const packageName = name.trim();
  const spec = params["spec"];
  if (typeof spec !== "string" || spec.trim() === "") {
    throw new InstallError("plugins/update spec must be a non-empty string", null, "", { code: "invalid-spec" });
  }
  let parsed: ParsedInstallSpec;
  try {
    parsed = parseInstallSpec(spec);
  } catch (error) {
    if (error instanceof InvalidInstallSpecError) {
      throw new InstallError(error.message, null, "", { code: "invalid-spec" });
    }
    throw new InstallError(error instanceof Error ? error.message : String(error), null, "", { code: "invalid-spec" });
  }
  if (parsed.kind === "registry" && parsed.name !== packageName) {
    throw new InstallError(
      `plugin-manager: update spec ${spec} names ${parsed.name}, not ${packageName}`,
      null,
      "",
      { code: "invalid-spec" },
    );
  }
  const from = dependencyValue(readProfileManifest(profileDir), packageName);
  if (from === undefined) {
    throw new InstallError(
      `plugin-manager: ${packageName} is not installed in this profile`,
      null,
      "",
      { code: "invalid-spec" },
    );
  }
  const common = {
    packageManager: params["packageManager"],
    registry: params["registry"],
  };
  const restoreSpec = looksLikeFullSpec(from) ? from : `${packageName}@${from}`;
  const uninstall = await uninstallPlugin(profileDir, { name: packageName, ...common });
  try {
    const install = await installPlugin(profileDir, {
      spec,
      saveExact: params["saveExact"],
      ...common,
    });
    return { packageName, from, to: spec, install, uninstall };
  } catch (error) {
    try {
      await installPlugin(profileDir, { spec: restoreSpec, ...common });
    } catch (restoreError) {
      const first = error instanceof Error ? error.message : String(error);
      const second = restoreError instanceof Error ? restoreError.message : String(restoreError);
      throw new InstallError(
        `plugin-manager: update of ${packageName} failed and the previous spec could not be restored: ${first}; restore: ${second}`,
        error instanceof InstallError ? error.exitCode : null,
        error instanceof InstallError ? error.output : "",
        {
          code: error instanceof InstallError ? error.code : "operation-error",
          truncated: error instanceof InstallError ? error.truncated : false,
        },
      );
    }
    throw error;
  }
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
export async function repairProfile(profileDir: string, params: unknown): Promise<RepairReport> {
  if (!isRecord(params)) throw new InstallError("plugins/repair params must be an object", null, "", { code: "invalid-spec" });
  const manager = readManager(params["packageManager"]);
  const hadLockfile = existsSync(join(profileDir, PROFILE_LOCKFILE_FILENAME));
  ensureProfileManifest(profileDir);
  const tail = ["install", hadLockfile ? "--frozen-lockfile" : "--config.lockfile=false"];
  const run = await runPackageManager(profileDir, manager, tail);
  if (run.exitCode !== 0) {
    throw new InstallError(
      `package manager exited with ${String(run.exitCode)} while repairing ${basename(profileDir)}`,
      run.exitCode,
      run.output,
      { kind: classifyInstallFailure(run.output), truncated: run.truncated },
    );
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

/** Published versions one package's registry answered. */
export interface VersionList {
  /** Package name. */
  packageName: string;
  /** Published version strings, in the registry's order. */
  versions: string[];
  /** Registry publication times, `version` to ISO 8601, when the registry printed them. */
  publishedAt: Record<string, string>;
  /** Registry dist-tags in registry order, when the registry printed them. */
  distTags: { tag: string; version: string }[];
}

/**
 * Read the version strings, publication times, and dist-tags from a `pnpm view`
 * answer. A package with one version prints a string, and a query for only
 * `versions` prints an array; the multi-field query prints one object.
 * @param parsed - the parsed stdout.
 * @returns the listing, or undefined when no version list is present.
 */
function versionListing(parsed: unknown): Omit<VersionList, "packageName"> | undefined {
  if (typeof parsed === "string") return { versions: [parsed], publishedAt: {}, distTags: [] };
  if (Array.isArray(parsed)) {
    return parsed.every(version => typeof version === "string" && version.trim() !== "")
      ? { versions: parsed as string[], publishedAt: {}, distTags: [] }
      : undefined;
  }
  if (typeof parsed !== "object" || parsed === null) return undefined;
  const fields = parsed as Record<string, unknown>;
  const raw = fields["versions"];
  const versions = typeof raw === "string" ? [raw] : raw;
  if (!Array.isArray(versions) || !versions.every(version => typeof version === "string" && version.trim() !== "")) {
    return undefined;
  }
  const strings = (value: unknown): Record<string, string> => {
    if (typeof value !== "object" || value === null || Array.isArray(value)) return {};
    const answer: Record<string, string> = {};
    for (const [key, entry] of Object.entries(value)) {
      if (typeof entry === "string") answer[key] = entry;
    }
    return answer;
  };
  const distTags: { tag: string; version: string }[] = [];
  const tagged = fields["dist-tags"];
  if (typeof tagged === "object" && tagged !== null && !Array.isArray(tagged)) {
    for (const [tag, version] of Object.entries(tagged)) {
      if (typeof version === "string") distTags.push({ tag, version });
    }
  }
  return {
    versions: versions as string[],
    publishedAt: strings(fields["time"]),
    distTags,
  };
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
export async function readPackageVersionFacts(
  profileDir: string,
  params: unknown,
): Promise<VersionFacts> {
  if (!isRecord(params)) throw new InstallError("plugins/version-facts params must be an object", null, "", { code: "invalid-spec" });
  const nameValue = params["name"];
  const versionValue = params["version"];
  if (typeof nameValue !== "string" || nameValue.trim() === "") {
    throw new InstallError("plugins/version-facts name must be a non-empty string", null, "", { code: "invalid-spec" });
  }
  if (typeof versionValue !== "string" || versionValue.trim() === "") {
    throw new InstallError("plugins/version-facts version must be a non-empty string", null, "", { code: "invalid-spec" });
  }
  const name = nameValue.trim();
  const version = versionValue.trim();
  const manager = readManager(params["packageManager"]);
  const registry = readRegistry(params["registry"]);
  const args = [
    "view", `${name}@${version}`, "name", "version", "engines", "peerDependencies", "deprecated", "dsh", "--json",
    ...(registry === undefined ? [] : ["--registry", registry]),
  ];
  const result = await runPackageManagerQuery(profileDir, manager, args);
  if (result.exitCode !== 0) {
    throw new InstallError(
      `plugin-manager: ${name}@${version} facts failed`,
      result.exitCode,
      result.stderr || result.stdout,
      { kind: classifyInstallFailure(result.stderr || result.stdout) },
    );
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(result.stdout);
  } catch {
    throw new InstallError(`plugin-manager: ${name}@${version} facts did not print JSON`, null, result.stdout, { code: "operation-error" });
  }
  const fields = Array.isArray(parsed) ? parsed.at(-1) : parsed;
  if (!isRecord(fields)) {
    throw new InstallError(`plugin-manager: ${name}@${version} facts are not an object`, null, result.stdout, { code: "operation-error" });
  }
  const dsh = isRecord(fields["dsh"]) ? fields["dsh"] : undefined;
  const deprecated = fields["deprecated"];
  const answer: VersionFacts = {
    name: typeof fields["name"] === "string" ? fields["name"] : name,
    version: typeof fields["version"] === "string" ? fields["version"] : version,
    bundle: isRecord(dsh?.["bundle"]),
  };
  if (Object.hasOwn(fields, "engines")) answer.engines = fields["engines"];
  if (Object.hasOwn(fields, "peerDependencies")) answer.peerDependencies = fields["peerDependencies"];
  if (typeof deprecated === "string" && deprecated !== "") answer.deprecated = deprecated;
  return answer;
}

/** Capture stdout and stderr separately for a structured query. */
async function runPackageManagerQuery(
  profileDir: string,
  manager: PackageManagerInvocation,
  tail: readonly string[],
): Promise<{ exitCode: number | null; stdout: string; stderr: string }> {
  const { command, prefix } = resolvePackageManager(manager);
  const args = [...prefix, ...(manager.args ?? []), ...tail];
  const rendered = `${command} ${args.join(" ")}`;
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, {
      cwd: profileDir,
      env: { ...process.env, ...manager.env, CI: manager.env?.["CI"] ?? process.env["CI"] ?? "true" },
      windowsHide: true,
      stdio: ["ignore", "pipe", "pipe"],
    });
    let stdout = "";
    let stderr = "";
    const collect = (stream: "stdout" | "stderr", chunk: Buffer): void => {
      if (stream === "stdout") stdout += chunk.toString("utf8");
      else stderr += chunk.toString("utf8");
      if (stdout.length > OUTPUT_CAP) stdout = stdout.slice(stdout.length - OUTPUT_CAP);
      if (stderr.length > OUTPUT_CAP) stderr = stderr.slice(stderr.length - OUTPUT_CAP);
    };
    child.stdout?.on("data", (chunk: Buffer) => collect("stdout", chunk));
    child.stderr?.on("data", (chunk: Buffer) => collect("stderr", chunk));
    const timer = setTimeout(() => {
      child.kill();
      reject(new InstallError(`${rendered} timed out after ${String(QUERY_TIMEOUT_MS)}ms`, null, stderr, { kind: "timeout" }));
    }, QUERY_TIMEOUT_MS);
    timer.unref();
    child.on("error", (error) => {
      clearTimeout(timer);
      reject(new InstallError(`cannot run ${command}: ${String(error)}`, null, stderr, {
        kind: classifyInstallFailure(stderr, false, error as NodeJS.ErrnoException),
      }));
    });
    child.on("close", (code) => {
      clearTimeout(timer);
      resolve({ exitCode: code, stdout, stderr });
    });
  });
}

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
export async function listPackageVersions(
  profileDir: string,
  params: unknown,
): Promise<VersionList> {
  if (!isRecord(params)) throw new InstallError("plugins/versions params must be an object", null, "", { code: "invalid-spec" });
  const value = params["name"];
  if (typeof value !== "string" || value.trim() === "") {
    throw new InstallError("plugins/versions name must be a non-empty string", null, "", { code: "invalid-spec" });
  }
  const name = value.trim();
  const manager = readManager(params["packageManager"]);
  const registry = readRegistry(params["registry"]);
  const args = [
    "view", name, "versions", "time", "dist-tags", "--json",
    ...(registry === undefined ? [] : ["--registry", registry]),
  ];
  const result = await runPackageManagerQuery(profileDir, manager, args);
  if (result.exitCode !== 0) {
    throw new InstallError(
      `plugin-manager: ${name} version listing failed`,
      result.exitCode,
      result.stderr || result.stdout,
      { kind: classifyInstallFailure(result.stderr || result.stdout) },
    );
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(result.stdout);
  } catch {
    throw new InstallError(`plugin-manager: ${name} version listing did not print JSON`, null, result.stdout, { code: "operation-error" });
  }
  const listing = versionListing(parsed);
  if (listing === undefined) {
    throw new InstallError(`plugin-manager: ${name} version listing is not a version list`, null, result.stdout, { code: "operation-error" });
  }
  return { packageName: name, ...listing };
}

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
export function setBundleSelection(profileDir: string, params: unknown): BundleChange {
  if (!isRecord(params)) throw new InstallError("plugins/set-bundle-enabled params must be an object", null, "", { code: "invalid-spec" });
  const value = params["name"];
  if (typeof value !== "string" || value.trim() === "") {
    throw new InstallError("plugins/set-bundle-enabled name must be a non-empty string", null, "", { code: "invalid-spec" });
  }
  const name = value.trim();
  const enabled = params["enabled"];
  if (typeof enabled !== "boolean") {
    throw new InstallError("plugins/set-bundle-enabled enabled must be a boolean", null, "", { code: "invalid-spec" });
  }
  const manifest = readProfileManifest(profileDir);
  const bundles = profileBundles(manifest);
  if (enabled) {
    if (bundles.includes(name)) return { name, enabled, changed: false, bundles };
    const installed = installedManifest(profileDir, name);
    if (installed === undefined) {
      throw new InstallError(`plugin-manager: ${name} is not installed`, null, "", { code: "invalid-spec" });
    }
    if (!declaresBundle(installed)) {
      throw new InstallError(`plugin-manager: ${name} declares no dsh.bundle`, null, "", { code: "not-bundle" });
    }
    const selected = [...bundles, name];
    setProfileBundles(manifest, selected);
    writeProfileManifest(profileDir, manifest);
    return { name, enabled, changed: true, bundles: selected };
  }
  if (!bundles.includes(name)) return { name, enabled, changed: false, bundles };
  const selected = bundles.filter(bundle => bundle !== name);
  setProfileBundles(manifest, selected);
  writeProfileManifest(profileDir, manifest);
  return { name, enabled, changed: true, bundles: selected };
}

/** One bundle's detail document. */
export type BundleDocument =
  | { status: "found"; origin: "readme"; path: string; markdown: string }
  | { status: "none" };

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
export function readBundleDocument(profileDir: string, params: unknown): BundleDocument {
  if (!isRecord(params)) throw new InstallError("plugins/bundle-detail params must be an object", null, "", { code: "invalid-spec" });
  const value = params["name"];
  if (typeof value !== "string" || value.trim() === "") {
    throw new InstallError("plugins/bundle-detail name must be a non-empty string", null, "", { code: "invalid-spec" });
  }
  const name = value.trim();
  if (installedManifest(profileDir, name) === undefined) {
    throw new InstallError(`plugin-manager: ${name} is not installed`, null, "", { code: "invalid-spec" });
  }
  const directory = join(profileDir, "node_modules", ...name.split("/"));
  for (const file of ["README.md", "readme.md", "README"]) {
    try {
      const markdown = readFileSync(join(directory, file), "utf8").slice(0, 1_000_000);
      return { status: "found", origin: "readme", path: file, markdown };
    } catch {
      // Try the next conventional README name.
    }
  }
  return { status: "none" };
}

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
export function setPluginSelection(profileDir: string, params: unknown): PluginChange {
  if (!isRecord(params)) throw new InstallError("plugins/set-plugin-enabled params must be an object", null, "", { code: "invalid-spec" });
  const value = params["entryId"];
  if (typeof value !== "string" || value.trim() === "") {
    throw new InstallError("plugins/set-plugin-enabled entryId must be a non-empty string", null, "", { code: "invalid-spec" });
  }
  const entryId = value.trim();
  const enabled = params["enabled"];
  if (typeof enabled !== "boolean") {
    throw new InstallError("plugins/set-plugin-enabled enabled must be a boolean", null, "", { code: "invalid-spec" });
  }
  const filename = join(profileDir, "cordis.patch.yml");
  let text = "[]\n";
  try {
    text = readFileSync(filename, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  const document = parseDocument(text, {
    customTags: [{ tag: "tag:yaml.org,2002:js", resolve: (source: string) => source }],
  });
  const parseError = document.errors[0];
  if (parseError !== undefined) throw new InstallError(`plugin-manager: ${parseError.message}`, null, "", { code: "invalid-spec" });
  if (!isSeq(document.contents)) {
    throw new InstallError("plugin-manager: the profile patch must be a YAML sequence", null, "", { code: "invalid-spec" });
  }
  const items = document.contents.items;
  let target = -1;
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (!isMap(item) || document.getIn([index, "id"]) !== entryId || item.has("insert")) continue;
    const keys = item.items.map(pair => (pair.key as { value?: unknown }).value);
    if (keys.every(key => key === "id" || key === "disabled")) {
      target = index;
      break;
    }
  }
  const desired = !enabled;
  if (target >= 0) {
    if (document.getIn([target, "disabled"]) === desired) {
      return { entryId, enabled, changed: false };
    }
    document.setIn([target, "disabled"], desired);
  } else {
    items.push(document.createNode({ id: entryId, disabled: desired }) as unknown as (typeof items)[number]);
  }
  writeFileSync(filename, document.toString());
  return { entryId, enabled, changed: true };
}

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
export function inspectInstallSpec(profileDir: string, params: unknown): unknown {
  if (!isRecord(params)) throw new InstallError("plugins/inspect params must be an object", null, "", { code: "invalid-spec" });
  const value = params["spec"];
  if (typeof value !== "string" || value.trim() === "") {
    throw new InstallError("plugins/inspect spec must be a non-empty string", null, "", { code: "invalid-spec" });
  }
  const spec = value.trim();
  let parsed: ParsedInstallSpec;
  try {
    parsed = parseInstallSpec(spec);
  } catch (error) {
    if (error instanceof InvalidInstallSpecError) {
      return { status: "refused", problem: "invalid-spec", reason: error.message };
    }
    throw error;
  }
  const manifest = readProfileManifest(profileDir);
  const known = new Set([...profileBundles(manifest), ...directDependencyNames(manifest)]);
  if (parsed.kind === "registry") {
    if (known.has(parsed.name)) {
      return { status: "refused", problem: "already-installed", reason: `${parsed.name} is already installed` };
    }
    return { status: "accepted", kind: "registry", name: parsed.name, bundle: null, registry: null };
  }
  if (parsed.kind === "path") {
    const directory = isAbsolute(parsed.path) ? parsed.path : resolve(profileDir, parsed.path);
    let packageManifest: Record<string, unknown>;
    try {
      packageManifest = JSON.parse(readFileSync(join(directory, "package.json"), "utf8")) as Record<string, unknown>;
    } catch (error) {
      return { status: "refused", problem: "not-a-package", reason: `no readable package.json at the path: ${String(error)}` };
    }
    const name = typeof packageManifest["name"] === "string" ? packageManifest["name"] : undefined;
    if (name === undefined) return { status: "refused", problem: "not-a-package", reason: "the package.json names no package" };
    if (known.has(name)) return { status: "refused", problem: "already-installed", reason: `${name} is already installed` };
    if (!declaresBundle(packageManifest)) {
      return { status: "refused", problem: "not-a-bundle", reason: `${name} declares no dsh.bundle` };
    }
    return {
      status: "accepted",
      kind: "path",
      name,
      ...(typeof packageManifest["version"] === "string" ? { version: packageManifest["version"] } : {}),
      ...(typeof packageManifest["description"] === "string" ? { description: packageManifest["description"] } : {}),
      bundle: true,
      registry: null,
    };
  }
  if (parsed.kind === "git") {
    return { status: "accepted", kind: "git", bundle: null, registry: null, host: parsed.host };
  }
  if (parsed.path !== undefined && !existsSync(parsed.path)) {
    return { status: "refused", problem: "not-a-package", reason: "the tarball does not exist" };
  }
  return {
    status: "accepted",
    kind: "tarball",
    bundle: null,
    registry: null,
    ...(parsed.host === undefined ? {} : { host: parsed.host }),
  };
}
