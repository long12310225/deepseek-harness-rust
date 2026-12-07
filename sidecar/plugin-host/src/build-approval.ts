/** Read and update pnpm's `allowBuilds` policy for one profile. */
import { readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { isAlias, isMap, isNode, isScalar, parseDocument, visit } from "yaml";

/** Value pnpm leaves for a build script that still needs a decision. */
const UNDECIDED_BUILD = "set this to true or false";

/** Where a non-interactive run names the build scripts it skipped. */
const IGNORED_BUILDS = /\bIgnored build scripts: (.+)/;

/** The `allowBuilds` key pnpm suggests for a git-hosted package it refused. */
const GIT_DEP_PREPARE = /ERR_PNPM_GIT_DEP_PREPARE_NOT_ALLOWED[\s\S]*?^allowBuilds:\r?\n[ \t]+(.+?): true$/m;

/** Whether an `allowBuilds` key names a git URL that carries a credential. */
function carriesCredential(key: string): boolean {
  const at = key.indexOf("@git+");
  if (at === -1) return false;
  const url = URL.parse(key.slice(at + "@git+".length).replace(/#.*$/s, ""));
  return url !== null && (url.password !== "" || (url.username !== "" && /^https?:$/.test(url.protocol)));
}

interface Policy {
  document: ReturnType<typeof parseDocument>;
  pending: string[];
  keys: string[];
}

/** Read the profile's pnpm policy, rejecting malformed or anchored settings. */
function readPolicy(dir: string): Policy {
  let text: string;
  try {
    text = readFileSync(join(dir, "pnpm-workspace.yaml"), "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    text = "{}\n";
  }
  const document = parseDocument(text);
  if (document.errors[0] !== undefined) throw document.errors[0];
  if (!isMap(document.contents)) throw new Error("pnpm-workspace.yaml must be a YAML mapping");
  const builds = document.get("allowBuilds");
  if (builds !== undefined && !isMap(builds)) throw new Error("allowBuilds must be a YAML mapping");
  visit(builds ?? null, (_key, node) => {
    if (isAlias(node) || (isNode(node) && "anchor" in node && node.anchor)) {
      throw new Error("allowBuilds must not contain YAML anchors or aliases");
    }
  });
  const keys: string[] = [];
  const pending: string[] = [];
  if (isMap(builds)) {
    for (const { key, value } of builds.items) {
      if (!isScalar(key) || typeof key.value !== "string") continue;
      keys.push(key.value);
      if (!/[*?]/.test(key.value) && isScalar(value) && value.value === UNDECIDED_BUILD) {
        pending.push(key.value);
      }
    }
  }
  return { document, pending, keys };
}

/** Replace the policy file without exposing a partially written document. */
function writePolicy(dir: string, text: string): void {
  const file = join(dir, "pnpm-workspace.yaml");
  const temporary = `${file}.tmp`;
  writeFileSync(temporary, text, { mode: 0o600 });
  renameSync(temporary, file);
}

/** Read the exact `allowBuilds` keys a pnpm run reported as blocked. */
export function blockedBuildNames(output: string): string[] {
  const ignored = IGNORED_BUILDS.exec(output)?.[1]?.split(",") ?? [];
  const git = GIT_DEP_PREPARE.exec(output)?.[1];
  return [...ignored, ...(git === undefined ? [] : [git])]
    .map((name) => name.trim())
    .filter((name) => name !== "" && !/[*?]/.test(name) && !carriesCredential(name));
}

/** Record the blocked scripts, then return every key awaiting a decision. */
export function recordPendingBuilds(dir: string, output: string): string[] {
  const { document, pending, keys } = readPolicy(dir);
  const known = new Set(keys);
  const added = blockedBuildNames(output).filter((name) => !known.has(name));
  if (added.length === 0) return pending;
  for (const name of added) document.setIn(["allowBuilds", name], UNDECIDED_BUILD);
  writePolicy(dir, String(document));
  return [...pending, ...added];
}

/** Persist approval for the named pending scripts. */
export function approveBuilds(dir: string, names: readonly string[]): void {
  const { document, pending } = readPolicy(dir);
  if (names.some((name) => !pending.includes(name))) {
    throw new Error("build approval is stale; retry without approvedBuilds");
  }
  if (names.length === 0) return;
  for (const name of names) document.setIn(["allowBuilds", name], true);
  writePolicy(dir, String(document));
}
