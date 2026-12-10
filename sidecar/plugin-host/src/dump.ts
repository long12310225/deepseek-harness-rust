/** Boot-free profile config dump and schema entry point. */
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { applyEntryPatches, stringifyEntryYaml, type PatchOptions } from "@deepseek-ai/cordis-plugin-include";
import { composeProfile, type ComposedProfile } from "./profile.js";

interface Options {
  home: string;
  profile: string;
  dir?: string;
  overlays: string[];
  defaultOnly: boolean;
  schema: boolean;
}

function options(argv: string[]): Options {
  const parsed = parseArgs({
    args: argv,
    allowPositionals: false,
    options: {
      home: { type: "string" },
      profile: { type: "string" },
      dir: { type: "string" },
      overlay: { type: "string", multiple: true },
      "default-only": { type: "boolean", default: false },
      schema: { type: "boolean", default: false },
    },
  });
  const home = parsed.values.home ?? process.env["DSH_HOME"];
  if (home === undefined || home === "") throw new Error("--home or DSH_HOME is required");
  if (parsed.values.profile === undefined || parsed.values.profile === "") throw new Error("--profile is required");
  return {
    home,
    profile: parsed.values.profile,
    ...(parsed.values.dir === undefined ? {} : { dir: parsed.values.dir }),
    overlays: parsed.values.overlay ?? [],
    defaultOnly: parsed.values["default-only"] ?? false,
    schema: parsed.values.schema ?? false,
  };
}

function selectedPatches(composed: ComposedProfile, defaultOnly: boolean): PatchOptions[] {
  if (!defaultOnly) return composed.patches;
  const selected: PatchOptions[] = [];
  let offset = 0;
  for (const layer of composed.info.layers) {
    const slice = composed.patches.slice(offset, offset + layer.entries);
    offset += layer.entries;
    if (layer.label !== "profile" && layer.label !== "home" && layer.label !== "overlay") {
      selected.push(...slice);
    }
  }
  return selected;
}

async function schema(composed: ComposedProfile, options: Options, patches: PatchOptions[]): Promise<unknown> {
  const require = createRequire(join(composed.info.dir, "package.json"));
  let appBoot: Record<string, unknown>;
  try {
    appBoot = (await import(pathToFileURL(require.resolve("@deepseek-ai/dsh-app-boot")).href)) as Record<string, unknown>;
  } catch (error) {
    throw new Error(
      `--dump-config-schema needs @deepseek-ai/dsh-app-boot in ${composed.info.dir}: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
  const loadProfile = appBoot["loadProfile"];
  const generate = appBoot["generateConfigSchema"];
  if (typeof loadProfile !== "function" || typeof generate !== "function") {
    throw new Error("@deepseek-ai/dsh-app-boot does not export loadProfile and generateConfigSchema");
  }
  const installAnchor = require.resolve("@deepseek-ai/dsh/package.json");
  const profile = (loadProfile as (...args: unknown[]) => unknown)(
    "dsh",
    options.profile,
    installAnchor,
    options.home,
    { userLayer: !options.defaultOnly },
  );
  const layers = patches.length === 0 ? [] : [[...patches]];
  return (generate as (...args: unknown[]) => Promise<unknown>)(profile, layers, installAnchor);
}

async function main(): Promise<void> {
  const options = optionsFrom(process.argv.slice(2));
  const request = {
    name: options.profile,
    home: resolve(options.home),
    ...(options.dir === undefined ? {} : { dir: resolve(options.dir) }),
    overlays: options.overlays.map((file) => resolve(file)),
  };
  const composed = composeProfile(request);
  const patches = selectedPatches(composed, options.defaultOnly);
  if (options.schema) {
    const document = await schema(composed, options, patches);
    process.stdout.write(`${JSON.stringify(document, null, 2)}\n`);
    return;
  }
  const entries = applyEntryPatches([], patches).data;
  process.stdout.write(`# profile ${composed.info.name}: ${composed.info.dir}\n`);
  process.stdout.write(stringifyEntryYaml(entries).trimEnd());
  process.stdout.write("\n");
}

function optionsFrom(argv: string[]): Options {
  try {
    return options(argv);
  } catch (error) {
    process.stderr.write(`dsh dump: ${error instanceof Error ? error.message : String(error)}\n`);
    process.exit(1);
  }
}

await main().catch((error: unknown) => {
  process.stderr.write(`dsh dump: ${error instanceof Error ? error.message : String(error)}\n`);
  process.exit(1);
});
