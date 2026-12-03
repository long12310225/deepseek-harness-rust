/**
 * Profile manifest (`package.json`) reads, dependency merges, and bundle
 * selection.
 *
 * The oracle lets the package manager write `dependencies` and then merges the
 * selected bundle layers into `dsh.profile.bundles`; these helpers reproduce
 * that merge with unrelated manifest fields retained, writing the same 2-space
 * JSON with one trailing newline. A profile is initialized the way
 * `initProfile` in `@deepseek-ai/dsh-app-boot` does it.
 */
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import type { ParsedInstallSpec } from "./install-spec.js";
import { assertBundlePlatform } from "./platform.js";
import { PROFILE_PATCH_FILENAME, ProfileError } from "./profile.js";

/** Root manifest filename inside a profile directory. */
export const PROFILE_MANIFEST_FILENAME = "package.json";

/** Lockfile the package manager owns next to the profile manifest. */
export const PROFILE_LOCKFILE_FILENAME = "pnpm-lock.yaml";

/** The patch template `initProfile` writes when a profile has no patch layer. */
const PROFILE_PATCH_TEMPLATE = `# Your patch layer for this dsh profile, applied after every bundle layer:
# a top-level YAML array of loader patch entries (id-targeted config
# overrides, disables, and insert lists; \`!!js\` expressions allowed).
[]
`;

/** The pnpm settings out-of-tree plugins need; pnpm ≥10 reads them from here, not `.npmrc`. */
const PROFILE_PNPM_WORKSPACE = `packages:
  - .

nodeLinker: hoisted
autoInstallPeers: false
`;

/** One profile manifest document; unrelated fields are retained verbatim. */
export type ProfileManifest = Record<string, unknown>;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Read the profile manifest.
 * @param profileDir Absolute profile directory.
 * @returns The parsed manifest document.
 * @throws {ProfileError} When the file is missing, unreadable, or not a JSON object.
 */
export function readProfileManifest(profileDir: string): ProfileManifest {
  const path = join(profileDir, PROFILE_MANIFEST_FILENAME);
  let raw: string;
  try {
    raw = readFileSync(path, "utf8");
  } catch (error) {
    throw new ProfileError(`dsh: failed to read profile manifest ${path}: ${String(error)}`);
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (error) {
    throw new ProfileError(`dsh: profile manifest ${path} is not valid JSON: ${error instanceof Error ? error.message : String(error)}`);
  }
  if (!isRecord(parsed)) throw new ProfileError(`dsh: profile manifest ${path} must hold a JSON object`);
  return parsed;
}

/** Write a profile manifest the way the oracle does: 2-space JSON and one trailing newline.
 * @param profileDir Absolute profile directory.
 * @param manifest Document to persist.
 */
export function writeProfileManifest(profileDir: string, manifest: ProfileManifest): void {
  writeFileSync(join(profileDir, PROFILE_MANIFEST_FILENAME), `${JSON.stringify(manifest, undefined, 2)}\n`);
}

/**
 * Initialize a profile that has no manifest yet: manifest, empty patch layer,
 * and the pnpm settings out-of-tree plugins need. Existing files are never
 * touched, so re-running is a no-op on an initialized profile.
 * @param profileDir Absolute profile directory.
 * @param bundles Initial `dsh.profile.bundles` selection.
 */
export function initProfile(profileDir: string, bundles: readonly string[]): void {
  mkdirSync(profileDir, { recursive: true });
  const manifestPath = join(profileDir, PROFILE_MANIFEST_FILENAME);
  if (!existsSync(manifestPath)) {
    const manifest: ProfileManifest = {
      name: `dsh-profile-${basename(profileDir)}`,
      private: true,
      dependencies: {},
      dsh: { profile: { bundles: [...bundles] } },
    };
    writeProfileManifest(profileDir, manifest);
  }
  const patchPath = join(profileDir, PROFILE_PATCH_FILENAME);
  if (!existsSync(patchPath)) writeFileSync(patchPath, PROFILE_PATCH_TEMPLATE);
  const workspacePath = join(profileDir, "pnpm-workspace.yaml");
  if (!existsSync(workspacePath)) writeFileSync(workspacePath, PROFILE_PNPM_WORKSPACE);
}

/** Dependency sections the package manager can install a plugin through. */
const DEPENDENCY_SECTIONS = ["dependencies", "devDependencies", "optionalDependencies"] as const;

/** Every direct dependency name across the three dependency sections. */
export function directDependencyNames(manifest: ProfileManifest): string[] {
  const names: string[] = [];
  for (const section of DEPENDENCY_SECTIONS) {
    const value = manifest[section];
    if (!isRecord(value)) continue;
    for (const name of Object.keys(value)) {
      if (!names.includes(name)) names.push(name);
    }
  }
  return names;
}

/** The recorded spec for one direct dependency, in section order. */
export function dependencyValue(manifest: ProfileManifest, name: string): string | undefined {
  for (const section of DEPENDENCY_SECTIONS) {
    const value = manifest[section];
    if (isRecord(value) && typeof value[name] === "string") return value[name] as string;
  }
  return undefined;
}

/** Record a dependency spec when no section already lists the package.
 * @returns Whether the manifest changed.
 */
export function setDependency(manifest: ProfileManifest, name: string, spec: string): boolean {
  if (dependencyValue(manifest, name) !== undefined) return false;
  const dependencies = isRecord(manifest["dependencies"]) ? { ...manifest["dependencies"] } : {};
  dependencies[name] = spec;
  manifest["dependencies"] = dependencies;
  return true;
}

/** Remove a package from every dependency section.
 * @returns Whether the manifest changed.
 */
export function deleteDependency(manifest: ProfileManifest, name: string): boolean {
  let changed = false;
  for (const section of DEPENDENCY_SECTIONS) {
    const value = manifest[section];
    if (!isRecord(value) || !Object.hasOwn(value, name)) continue;
    const next = { ...value };
    delete next[name];
    manifest[section] = next;
    changed = true;
  }
  return changed;
}

/** The selected bundle layers, in application order. */
export function profileBundles(manifest: ProfileManifest): string[] {
  const dsh = manifest["dsh"];
  if (!isRecord(dsh)) return [];
  const profile = dsh["profile"];
  if (!isRecord(profile)) return [];
  const bundles = profile["bundles"];
  if (bundles === undefined) return [];
  if (!Array.isArray(bundles) || !bundles.every(entry => typeof entry === "string")) {
    throw new ProfileError("dsh.profile.bundles must be a list of package names");
  }
  return [...bundles];
}

/** Replace the selected bundle list, retaining every other manifest field. */
export function setProfileBundles(manifest: ProfileManifest, bundles: readonly string[]): void {
  const dsh = isRecord(manifest["dsh"]) ? manifest["dsh"] : {};
  const profile = isRecord(dsh["profile"]) ? dsh["profile"] : {};
  manifest["dsh"] = { ...dsh, profile: { ...profile, bundles: [...bundles] } };
}

/** The package version a manifest declares, when it is a non-empty string. */
export function manifestVersion(manifest: ProfileManifest): string | undefined {
  const version = manifest["version"];
  return typeof version === "string" && version.trim() !== "" ? version : undefined;
}

/** Read one installed package's manifest from the profile's module tree.
 * @param profileDir Absolute profile directory.
 * @param name Package name (scoped names include their scope).
 * @returns The installed manifest, or undefined when the package is not on disk.
 */
export function installedManifest(profileDir: string, name: string): ProfileManifest | undefined {
  const path = join(profileDir, "node_modules", ...name.split("/"), "package.json");
  let raw: string;
  try {
    raw = readFileSync(path, "utf8");
  } catch {
    return undefined;
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    return isRecord(parsed) ? parsed : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Whether an installed manifest declares a bundle layer: a `dsh.bundle.patch`
 * file path or list of them.
 * @param manifest Installed package manifest.
 * @returns True for a usable bundle declaration.
 * @throws {ProfileError} When the declaration is present but malformed.
 */
export function declaresBundle(manifest: ProfileManifest): boolean {
  const dsh = manifest["dsh"];
  if (!isRecord(dsh)) return false;
  const bundle = dsh["bundle"];
  if (bundle === undefined) return false;
  if (!isRecord(bundle)) throw new ProfileError("dsh.bundle must be an object");
  assertBundlePlatform(bundle["platforms"]);
  const patch = bundle["patch"];
  if (typeof patch === "string") return true;
  if (Array.isArray(patch) && patch.every(entry => typeof entry === "string")) return true;
  throw new ProfileError("dsh.bundle.patch must be a file path or a list of file paths");
}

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
export function recordedDependencySpec(parsed: ParsedInstallSpec, version: string | undefined, saveExact: boolean): string {
  if (parsed.kind === "registry") {
    if (version === undefined) return "*";
    return saveExact ? version : `^${version}`;
  }
  return parsed.spec;
}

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
export function reconcileInstalledBundles(
  profileDir: string,
  beforeDependencyNames: readonly string[],
  warnings: string[],
): BundleReconciliation | undefined {
  const manifest = readProfileManifest(profileDir);
  const dependencies = directDependencyNames(manifest);
  const before = new Set(beforeDependencyNames);
  const previous = profileBundles(manifest);
  const bundles = previous.filter(name => !before.has(name) || dependencies.includes(name));
  const added: string[] = [];
  for (const name of dependencies) {
    if (before.has(name)) continue;
    const installed = installedManifest(profileDir, name);
    if (installed === undefined) continue;
    if (!declaresBundle(installed)) {
      warnings.push(`dsh: warning: ${name} declares no dsh.bundle — installed as a plain dependency, not a profile layer`);
      continue;
    }
    if (!bundles.includes(name)) {
      bundles.push(name);
      added.push(name);
    }
  }
  if (added.length === 0 && bundles.length === previous.length && bundles.every((name, index) => name === previous[index])) {
    return undefined;
  }
  setProfileBundles(manifest, bundles);
  writeProfileManifest(profileDir, manifest);
  return { bundles, added, warnings };
}

/**
 * Select every installed dependency that declares a bundle layer and drop a
 * selected layer whose package is neither a dependency nor installed. Used by
 * `plugins/repair`, where the manifest and lockfile, not one spec, are the
 * source of truth.
 * @param profileDir Absolute profile directory.
 * @returns The merged selection, or undefined when the manifest did not change.
 */
export function reconcileAllBundles(profileDir: string): BundleReconciliation | undefined {
  const manifest = readProfileManifest(profileDir);
  const dependencies = directDependencyNames(manifest);
  const previous = profileBundles(manifest);
  const warnings: string[] = [];
  const bundles = previous.filter(name => dependencies.includes(name) || installedManifest(profileDir, name) !== undefined);
  const added: string[] = [];
  for (const name of dependencies) {
    const installed = installedManifest(profileDir, name);
    if (installed === undefined || !declaresBundle(installed) || bundles.includes(name)) continue;
    bundles.push(name);
    added.push(name);
  }
  if (added.length === 0 && bundles.length === previous.length && bundles.every((name, index) => name === previous[index])) {
    return undefined;
  }
  setProfileBundles(manifest, bundles);
  writeProfileManifest(profileDir, manifest);
  return { bundles, added, warnings };
}
