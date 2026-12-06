#!/usr/bin/env node
/**
 * Stand-in package manager for the install/uninstall/repair tests.
 *
 * It records the invocation in `<cwd>/pm-log.jsonl` and materializes minimal
 * plugin packages, so the tests exercise the sidecar's package semantics
 * (profile-directory cwd, dependency merge, bundle selection or patch-row
 * mounting, repair arguments, failure restoration) without a registry,
 * network, or a real pnpm.
 */
import { appendFileSync, existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const args = process.argv.slice(2);
const cwd = process.cwd();
appendFileSync(join(cwd, "pm-log.jsonl"), `${JSON.stringify({ cwd, args })}\n`);

const command = args[0];
const target = args[1] === undefined ? undefined : args[1].replace(/^file:/, "");

/** The package name one install spec names. */
function packageNameOf(spec) {
  const trimmed = spec.trim();
  if (trimmed.startsWith("@")) {
    const slash = trimmed.indexOf("/");
    if (slash < 0) return trimmed;
    const version = trimmed.indexOf("@", slash);
    return version < 0 ? trimmed : trimmed.slice(0, version);
  }
  const version = trimmed.indexOf("@");
  return version <= 0 ? trimmed : trimmed.slice(0, version);
}

/** Write one installed plugin package; a name ending in `-bundle` also declares a bundle layer. */
function materialize(name) {
  const packageDir = join(cwd, "node_modules", ...name.split("/"));
  mkdirSync(packageDir, { recursive: true });
  const manifest = { name, version: "1.0.0", private: true, type: "module", main: "index.js" };
  if (name === "bad-bundle-plugin") manifest.dsh = { bundle: { patch: 42 } };
  else if (name.endsWith("-bundle")) manifest.dsh = { bundle: { patch: "cordis.patch.yml" } };
  writeFileSync(join(packageDir, "package.json"), `${JSON.stringify(manifest, null, 2)}\n`);
  const constants = name.endsWith("-bundle")
    ? ["bundled_tool", "Tool contributed by an installed bundle layer."]
    : ["installed_tool", "Tool contributed by an installed plugin package."];
  writeFileSync(join(packageDir, "index.js"), [
    "export const inject = ['tools']",
    "export function apply(ctx) {",
    "  ctx.tools.register({",
    `    name: '${constants[0]}',`,
    `    description: '${constants[1]}',`,
    "    parameters: { type: 'object', properties: {}, additionalProperties: false },",
    `    execute: () => ({ plugin: '${name}' }),`,
    "  })",
    "}",
    "",
  ].join("\n"));
  if (name.endsWith("-bundle")) {
    writeFileSync(join(packageDir, "cordis.patch.yml"), [
      "- insert:",
      `    - id: ${name}-tool`,
      "      name: ./index.js",
      "",
    ].join("\n"));
  }
}

if (command === "add") {
  if (target === undefined) {
    process.stderr.write("fake-pm: a package argument is required\n");
    process.exit(2);
  }
  const name = packageNameOf(target);
  if (name === "broken-plugin" || target.includes("@9.9.9")) {
    process.stderr.write(`ERR_PNPM_FETCH_404  ${name} is not in the registry\n`);
    process.exit(1);
  }
  materialize(name);
} else if (command === "remove") {
  if (target === undefined) {
    process.stderr.write("fake-pm: a package argument is required\n");
    process.exit(2);
  }
  rmSync(join(cwd, "node_modules", ...packageNameOf(target).split("/")), { recursive: true, force: true });
} else if (command === "view") {
  const name = target === undefined ? "" : packageNameOf(target);
  const versions = name === "broken-plugin" ? [] : ["1.0.0", "1.1.0", "2.0.0"];
  const fields = args.slice(2);
  if (fields.includes("engines") || fields.includes("dsh")) {
    const at = (target ?? "").lastIndexOf("@");
    const exact = at > 0 ? (target ?? "").slice(at + 1) : "2.0.0";
    process.stdout.write(`${JSON.stringify({
      name,
      version: exact,
      engines: { dsh: "^0.2.3-alpha.3" },
      peerDependencies: { "@deepseek-ai/dsh": "^0.2.3-alpha.3" },
      dsh: { bundle: {} },
      ...(exact === "1.1.0" ? { deprecated: "use 2.0.0" } : {}),
    })}\n`);
    process.exit(0);
  }
  if (fields.includes("time")) {
    process.stdout.write(`${JSON.stringify({
      versions,
      time: { "1.0.0": "2024-01-01T00:00:00.000Z", "1.1.0": "2024-02-01T00:00:00.000Z", "2.0.0": "2024-03-01T00:00:00.000Z" },
      "dist-tags": { latest: "2.0.0", beta: "1.1.0" },
    })}\n`);
  } else {
    process.stdout.write(`${JSON.stringify(versions)}\n`);
  }
  process.exit(0);
} else if (command === "install") {
  if (existsSync(join(cwd, ".fail-install"))) {
    process.stderr.write("ERR_PNPM_META_FETCH_FAIL  GET https://registry.example.test/pnpm: network error\n");
    process.exit(3);
  }
} else {
  process.stderr.write(`fake-pm: unsupported command ${command}\n`);
  process.exit(2);
}
process.stdout.write(`fake-pm ${command} ${args.slice(1).join(" ")}\n`);
