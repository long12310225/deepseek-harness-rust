/**
 * Linux Computer Use profile integration.
 *
 * The published web bundle intentionally disables `ui-cua` on Linux and does
 * not ship a Linux native provider. The Rust port provides its own local
 * `@deepseek-ai/dsh-cua-linux` package; this hook copies that package into the
 * profile, enables the CUA UI on Linux, inserts the Linux provider into the
 * runtime group, and teaches the CUA client to recognize the provider.
 */
import { chmodSync, cpSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";

const PROVIDER_PACKAGE = "@deepseek-ai/dsh-cua-linux";
const LINUX_CUA_PATCH = `- id: ui-cua
  name: '@deepseek-ai/dsh-cua'
  disabled: false
  config:
    enabled: true
    blockSystemInput: false
- id: cua-runtime
  insert:
    - id: cua-linux
      name: '@deepseek-ai/dsh-cua-linux'
      inject: [cuaEnabled]
      config:
        agentPreset: ptc
`;

function disableWindowsOnlyBundles(profileDir: string): void {
  const manifestPath = join(profileDir, "package.json");
  const original = readOptional(manifestPath);
  if (original === null) return;
  let manifest: Record<string, any>;
  try {
    manifest = JSON.parse(original) as Record<string, any>;
  } catch {
    return;
  }
  const bundles: unknown = manifest?.dsh?.profile?.bundles;
  if (!Array.isArray(bundles)) return;
  const next = bundles.filter((bundle) => bundle !== "dsh-windows-mcp");
  if (next.length === bundles.length) return;
  manifest.dsh.profile.bundles = next;
  writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);
}

function readOptional(file: string): string | null {
  try {
    return readFileSync(file, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
    throw error;
  }
}

function copyProvider(profileDir: string): void {
  let source: string;
  try {
    const require = createRequire(import.meta.url);
    source = dirname(require.resolve(`${PROVIDER_PACKAGE}/package.json`));
  } catch {
    return;
  }
  const target = join(profileDir, "node_modules", "@deepseek-ai", "dsh-cua-linux");
  cpSync(source, target, {
    recursive: true,
    force: true,
    filter: (path) => !path.includes("/node_modules/") && !path.endsWith("/.git"),
  });
  for (const arch of ["linux-x64", "linux-arm64"]) {
    const helper = join(target, "native", "bin", arch, "dsh-cua-linux");
    if (existsSync(helper)) {
      try {
        chmodSync(helper, 0o755);
      } catch {}
    }
  }
}

function patchCuaClient(profileDir: string): void {
  const clientFile = join(profileDir, "node_modules", "@deepseek-ai", "dsh-cua", "lib", "client.js");
  const original = readOptional(clientFile);
  if (original === null || original.includes("`@deepseek-ai/dsh-cua-linux`")) return;
  const marker = "PROVIDER_PLATFORMS=new Map([";
  const start = original.indexOf(marker);
  if (start < 0) return;
  const end = original.indexOf("])", start);
  if (end < 0) return;
  // The Linux provider uses Windows-style key names/UI branches in the shared
  // client bundle; mapping it to `windows` keeps key notations and permission
  // views working without forking the whole CUA client.
  const next = `${original.slice(0, end)},[\`${PROVIDER_PACKAGE}\`,\`windows\`]${original.slice(end)}`;
  writeFileSync(clientFile, next);
}

function enablePatch(profileDir: string): void {
  const patchPath = join(profileDir, "cordis.patch.yml");
  const current = readOptional(patchPath) ?? "[]\n";
  if (current.includes("id: cua-linux")) return;
  let next = current;
  if (next.trim() === "[]") next = "[]\n";
  if (!next.endsWith("\n")) next += "\n";
  writeFileSync(patchPath, `${next}${LINUX_CUA_PATCH}`);
}

/**
 * Ensure Linux CUA support is ready for a web profile. Runs before profile
 * composition so the inserted provider is present in the first boot.
 */
export function ensureLinuxCuaProfile(profileDir: string): void {
  if (process.platform !== "linux") return;
  const manifestPath = join(profileDir, "package.json");
  if (!existsSync(manifestPath)) return;
  let bundles: unknown;
  try {
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as Record<string, any>;
    bundles = manifest?.dsh?.profile?.bundles;
  } catch {
    return;
  }
  if (!Array.isArray(bundles) || !bundles.includes("@deepseek-ai/dsh-web-app")) return;
  disableWindowsOnlyBundles(profileDir);
  const clientFile = join(profileDir, "node_modules", "@deepseek-ai", "dsh-cua", "lib", "client.js");
  const clientText = readOptional(clientFile);
  if (clientText === null || !clientText.includes("PROVIDER_PLATFORMS=new Map([")) return;
  copyProvider(profileDir);
  patchCuaClient(profileDir);
  enablePatch(profileDir);
}
