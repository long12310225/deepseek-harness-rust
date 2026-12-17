/**
 * Profile resolution and patch composition.
 *
 * A profile is a directory under `$DSH_HOME/profiles/<name>`; its plugin tree
 * is never written in `cordis.yml`. It is composed as ordered patch layers -
 * the bundles listed in the profile's `package.json` `dsh.profile.bundles`,
 * then the profile's own `cordis.patch.yml`, then the home-level
 * `$DSH_HOME/cordis.patch.yml`, then any launch overlay - applied over an empty
 * entry list. This mirrors `prepareProfile`/`readProfilePatches` in the oracle's
 * `@deepseek-ai/dsh-app-boot`.
 */
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { ensureLinuxCuaProfile } from "./linux-cua.js";
import { assertBundlePlatform } from "./platform.js";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { applyEntryPatches, parseEntryYaml, type PatchOptions } from "@deepseek-ai/cordis-plugin-include";
import type { EntryOptions } from "@deepseek-ai/cordis-plugin-loader";
import type { PatchLayer, ProfileInfo } from "./protocol.js";

/** Root config filename inside a profile directory. */
export const PROFILE_ROOT_FILENAME = "cordis.yml";

/** User patch layer inside a profile directory. */
export const PROFILE_PATCH_FILENAME = "cordis.patch.yml";

const PROFILE_ROOT_CONFIG = "# dsh profile root - an empty entry list. The tree is composed as patches:\n# each bundle in package.json's dsh.profile.bundles, then cordis.patch.yml, then any\n# --patch overlays. Edit cordis.patch.yml, not this file.\n[]\n";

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
export class ProfileError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ProfileError";
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function readJsonFile(file: string): Record<string, unknown> {
  let text: string;
  try {
    text = readFileSync(file, "utf8");
  } catch (error) {
    throw new ProfileError(`cannot read ${file}: ${String(error)}`);
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch (error) {
    throw new ProfileError(`cannot parse ${file}: ${String(error)}`);
  }
  if (!isRecord(parsed)) throw new ProfileError(`${file} must hold a JSON object`);
  return parsed;
}

/** Read one file's text, or `null` when it does not exist. */
function readOptional(file: string): string | null {
  try {
    return readFileSync(file, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
    throw error;
  }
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
export function fingerprintProfile(dir: string, files: readonly string[]): string {
  const bundles = readProfileBundles(dir);
  const contents = files.map(file => [file, readOptional(file)]);
  return JSON.stringify([bundles, contents]);
}

/** Read the bundle list a profile selects, including required plugin bundles. */
export function readProfileBundles(profileDir: string): string[] {
  const manifestPath = join(profileDir, "package.json");
  if (!existsSync(manifestPath)) return [];
  const manifest = readJsonFile(manifestPath);
  const dsh = manifest["dsh"];
  if (!isRecord(dsh)) return [];
  const profile = dsh["profile"];
  if (!isRecord(profile)) return [];
  const bundles = profile["bundles"];
  if (bundles === undefined) return [];
  if (!Array.isArray(bundles) || !bundles.every(entry => typeof entry === "string")) {
    throw new ProfileError(`${manifestPath}: dsh.profile.bundles must be a list of package names`);
  }
  return expandPluginDependencies(profileDir, bundles as string[]);
}

/**
 * Append installed bundles that a selected bundle declares as required plugins.
 *
 * A plugin may ship as a consumer of another bundle (`dsh.pluginDependencies`),
 * for example the memory plugin and its reference-session collector. The host
 * is the only side allowed to mount the dependency, so an installed required
 * bundle is mounted unless the profile already selects it. Missing or
 * non-bundle dependencies are ignored instead of failing the whole profile.
 */
function expandPluginDependencies(profileDir: string, bundles: string[]): string[] {
  const selected = [...bundles];
  const seen = new Set(selected);
  for (let index = 0; index < selected.length; index += 1) {
    const name = selected[index];
    if (name === undefined) continue;
    let declared: unknown;
    try {
      declared = readJsonFile(join(resolveBundleDir(profileDir, name), "package.json"))["dsh"];
    } catch {
      continue;
    }
    if (!isRecord(declared)) continue;
    const dependencies = declared["pluginDependencies"];
    if (!Array.isArray(dependencies)) continue;
    for (const dependency of dependencies) {
      if (typeof dependency !== "string" || seen.has(dependency)) continue;
      try {
        const dependencyManifest = readJsonFile(
          join(resolveBundleDir(profileDir, dependency), "package.json"),
        );
        const bundle = dependencyManifest["dsh"];
        if (!isRecord(bundle) || !isRecord(bundle["bundle"]) || bundle["bundle"]["patch"] === undefined) {
          continue;
        }
        selected.push(dependency);
        seen.add(dependency);
      } catch {
        // An optional or not-yet-installed declared plugin stays absent.
      }
    }
  }
  return selected;
}

/** Resolve a bundle package directory from the profile's own module tree. */
function resolveBundleDir(profileDir: string, packageName: string): string {
  const require = createRequire(join(profileDir, "package.json"));
  try {
    return dirname(require.resolve(`${packageName}/package.json`));
  } catch {
    const fallback = join(profileDir, "node_modules", ...packageName.split("/"));
    if (existsSync(join(fallback, "package.json"))) return fallback;
    throw new ProfileError(`cannot resolve bundle package ${JSON.stringify(packageName)} from ${profileDir}`);
  }
}

/** The patch files a bundle declares, as written. */
function bundlePatchFiles(bundle: Record<string, unknown>, manifestPath: string): string[] {
  const declared = bundle["patch"];
  if (typeof declared === "string") return [declared];
  if (Array.isArray(declared) && declared.every(entry => typeof entry === "string")) {
    return declared as string[];
  }
  throw new ProfileError(`${manifestPath}: dsh.bundle.patch must be a file path or a list of file paths`);
}

/** Convert inserted relative plugin names to file URLs anchored beside the patch file. */
function anchorInsertedNames(patches: PatchOptions[], file: string): PatchOptions[] {
  const base = dirname(resolve(file));
  const visit = (entry: EntryOptions): void => {
    const name = entry.name;
    if (typeof name === "string" && (isAbsolute(name) || name.startsWith("./") || name.startsWith("../"))) {
      entry.name = pathToFileURL(resolve(base, name)).href;
    }
    if (entry.group === true && Array.isArray(entry.config)) {
      for (const child of entry.config as EntryOptions[]) visit(child);
    }
  };
  for (const patch of patches) for (const entry of patch.insert ?? []) visit(entry);
  return patches;
}

/** Parse one patch list file. */
function readPatchFile(file: string, label: string): PatchOptions[] {
  let text: string;
  try {
    text = readFileSync(file, "utf8");
  } catch (error) {
    throw new ProfileError(`cannot read ${label} ${file}: ${String(error)}`);
  }
  let parsed: unknown;
  try {
    parsed = parseEntryYaml(text);
  } catch (error) {
    throw new ProfileError(`cannot parse ${label} ${file}: ${String(error)}`);
  }
  if (!Array.isArray(parsed)) {
    throw new ProfileError(`${label} ${file} must be a top-level YAML array of loader patch entries`);
  }
  for (const [index, entry] of parsed.entries()) {
    if (!isRecord(entry)) {
      throw new ProfileError(`${label} entry ${index + 1} in ${file} must be a mapping (a loader patch entry)`);
    }
  }
  return anchorInsertedNames(parsed as PatchOptions[], file);
}

/** Installed direct dependencies and selected bundles, with versions when readable. */
function profileInstalled(
  dir: string,
  bundles: string[],
): ProfileInfo["installed"] {
  let dependencies: Record<string, unknown> = {};
  try {
    const manifest = readJsonFile(join(dir, "package.json"));
    if (isRecord(manifest["dependencies"])) dependencies = manifest["dependencies"];
  } catch {
    // A profile without a readable manifest has only its selected bundles.
  }
  const names = [...new Set([...Object.keys(dependencies), ...bundles])];
  return names.map(name => {
    let version: string | null = null;
    let plugin = false;
    try {
      const installed = readJsonFile(join(dir, "node_modules", ...name.split("/"), "package.json"));
      version = typeof installed["version"] === "string" ? installed["version"] : null;
      plugin = isRecord(installed["dsh"]);
    } catch {
      version = null;
    }
    const source = typeof dependencies[name] === "string" ? (dependencies[name] as string) : null;
    return { name, version, source, bundle: bundles.includes(name), plugin };
  });
}

/** Exact package-version exemptions recorded beside the profile manifest. */
function profileExemptions(dir: string): Record<string, string[]> {
  try {
    const value = readJsonFile(join(dir, "compatibility.json"));
    if (!isRecord(value)) return {};
    const exemptions: Record<string, string[]> = {};
    for (const [key, versions] of Object.entries(value)) {
      if (Array.isArray(versions) && versions.every(version => typeof version === "string")) {
        exemptions[key] = [...versions];
      }
    }
    return exemptions;
  } catch {
    return {};
  }
}

/** Compose one profile: bundle layers, user layer, home layer, overlays. */
export function composeProfile(request: ProfileRequest): ComposedProfile {
  const dir = request.dir !== undefined ? resolve(request.dir) : join(request.home, "profiles", request.name);
  if (!existsSync(dir)) {
    throw new ProfileError(`profile ${JSON.stringify(request.name)} not found at ${dir}`);
  }
  ensureLinuxCuaProfile(dir);
  const bundles = readProfileBundles(dir);
  const layers: PatchLayer[] = [];
  const patches: PatchOptions[] = [];
  const skippedBundles: { packageName: string; reason: string }[] = [];
  for (const packageName of bundles) {
    let files: string[];
    let packageDir: string;
    try {
      packageDir = resolveBundleDir(dir, packageName);
      const manifest = readJsonFile(join(packageDir, "package.json"));
      const bundle = manifest["dsh"];
      const declaration = isRecord(bundle) ? bundle["bundle"] : undefined;
      if (!isRecord(declaration)) {
        throw new ProfileError(`${packageName}: package.json declares no dsh.bundle`);
      }
      assertBundlePlatform(declaration["platforms"]);
      files = bundlePatchFiles(declaration, join(packageDir, "package.json")).map(file => join(packageDir, file));
    } catch (error) {
      skippedBundles.push({ packageName, reason: error instanceof Error ? error.message : String(error) });
      continue;
    }
    for (const file of files) {
      const layerPatches = readPatchFile(file, `bundle patch ${packageName}`);
      patches.push(...layerPatches);
      layers.push({ label: packageName, file, entries: layerPatches.length });
    }
  }
  const userPatch = join(dir, PROFILE_PATCH_FILENAME);
  if (existsSync(userPatch)) {
    const userPatches = readPatchFile(userPatch, "patches");
    patches.push(...userPatches);
    layers.push({ label: "profile", file: userPatch, entries: userPatches.length });
  }
  const homePatch = join(request.home, PROFILE_PATCH_FILENAME);
  if (existsSync(homePatch)) {
    const homePatches = readPatchFile(homePatch, "home patches");
    patches.push(...homePatches);
    layers.push({ label: "home", file: homePatch, entries: homePatches.length });
  }
  for (const overlay of request.overlays ?? []) {
    const file = resolve(overlay);
    const overlayPatches = readPatchFile(file, "overlay");
    patches.push(...overlayPatches);
    layers.push({ label: "overlay", file, entries: overlayPatches.length });
  }
  const rootConfig = join(dir, PROFILE_ROOT_FILENAME);
  // Rewritten on every boot for the reason the oracle documents: the tree is
  // composed from patches, and a Loader write-back can bake composed rows into
  // this anchor file, which would duplicate every bundle insert on the next boot.
  if (readOptional(rootConfig) !== PROFILE_ROOT_CONFIG) writeFileSync(rootConfig, PROFILE_ROOT_CONFIG);
  const entries = applyEntryPatches([], patches).data;
  // The full input set: the anchor file plus every layer's file, including
  // bundle layers (a recomposition re-reads the complete patch list, so a
  // changed bundle patch is composition input even though it is not watched).
  const files = [...new Set([rootConfig, ...layers.map(layer => resolve(layer.file))])];
  return {
    info: {
      name: request.name,
      dir,
      rootConfig,
      bundles,
      installed: profileInstalled(dir, bundles),
      exemptions: profileExemptions(dir),
      skippedBundles,
      layers,
    },
    patches,
    rootConfig,
    entries,
    files,
    fingerprint: fingerprintProfile(dir, files),
  };
}
