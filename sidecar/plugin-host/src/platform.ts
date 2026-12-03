/**
 * Host operating-system admission for optional bundle layers.
 *
 * Ports `packages/boot/app-boot/src/bundle-platform.ts` and the WSL detection
 * of `packages/util/native-command/src/host-environment.ts`.
 */
import { release } from "node:os";

/** Node's platform names, plus `wsl` as the one virtual platform a bundle may declare. */
export const NODE_PLATFORMS: readonly string[] = [
  "aix", "android", "darwin", "freebsd", "haiku", "linux", "openbsd", "sunos", "win32", "cygwin", "netbsd",
];

/**
 * Identify a Linux process running under Windows Subsystem for Linux.
 * @param platform - Node platform name.
 * @param env - process environment.
 * @param kernelRelease - kernel release string.
 * @returns true for a WSL Linux process.
 */
export function isWsl(
  platform: string = process.platform,
  env: NodeJS.ProcessEnv = process.env,
  kernelRelease: string = release(),
): boolean {
  if (platform !== "linux") return false;
  return Boolean(env.WSL_DISTRO_NAME) || Boolean(env.WSL_INTEROP)
    || kernelRelease.toLowerCase().includes("microsoft");
}

function malformed(): Error {
  return new Error("dsh.bundle.platforms must be a nonempty list of Node platform names or wsl");
}

/**
 * Validate `dsh.bundle.platforms` against the Host before selecting a bundle.
 * @param platforms - the declaration, or undefined to admit every platform.
 * @param platform - Node platform name of the Host.
 * @returns nothing when the Host is admitted.
 * @throws Error for malformed metadata or a Host the bundle excludes.
 */
export function assertBundlePlatform(platforms: unknown, platform: string = process.platform): void {
  if (platforms === undefined) return;
  if (!Array.isArray(platforms) || platforms.length === 0) throw malformed();
  if (!platforms.every(entry => typeof entry === "string" && (entry === "wsl" || NODE_PLATFORMS.includes(entry)))) {
    throw malformed();
  }
  if (platforms.includes(platform) || (platforms.includes("wsl") && isWsl(platform))) return;
  throw new Error(`Bundle supports Host platforms ${platforms.join(", ")}; the DSH Host is running ${platform}`);
}
