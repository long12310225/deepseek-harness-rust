/**
 * Reading an install spec before the package manager sees it: which of pnpm's
 * spec forms it takes, and for a registry name whether the registry can accept
 * it. Mirrors `parseInstallSpec` in the oracle's
 * `@deepseek-ai/dsh-plugin-manager/install-spec`, including its refusal texts.
 */
import { isAbsolute } from "node:path";

/**
 * One spec read into its form. A git spec and a tarball URL carry the `host`
 * the package manager fetches them from, which no registry stands in for.
 */
export type ParsedInstallSpec =
  | { readonly kind: "registry"; readonly spec: string; readonly name: string; readonly range?: string }
  | { readonly kind: "path"; readonly spec: string; readonly path: string }
  | { readonly kind: "tarball"; readonly spec: string; readonly path?: string; readonly host?: string }
  | { readonly kind: "git"; readonly spec: string; readonly host: string };

/** The forms pnpm resolves through a git host: a host shorthand, a git URL, or a hosted repository URL. */
const GIT_SHORTHAND = /^(?:github|gitlab|bitbucket|gist):/i;
const GIT_URL = /^git(?:\+[a-z]+)?:\/\/|^git@[^:]+:/i;
const HOSTED_REPOSITORY_URL = /^https?:\/\/[^/]+\/[^/]+\/[^/#]+(?:\.git)?(?:#.*)?$/i;

/** The hosts pnpm's shorthands stand for. */
const GIT_SHORTHAND_HOSTS: Readonly<Record<string, string>> = {
  github: "github.com",
  gitlab: "gitlab.com",
  bitbucket: "bitbucket.org",
  gist: "gist.github.com",
};

/** A tarball, on disk or over HTTP. */
const TARBALL_SPEC = /\.(?:tgz|tar\.gz)(?:#.*)?$/i;

/** An npm package name: lowercase URL-safe segments, an optional scope, no leading dot or underscore. */
const PACKAGE_NAME = /^(?:@[a-z0-9][a-z0-9._~-]*\/)?[a-z0-9][a-z0-9._~-]*$/;

/** npm refuses a package name longer than this. */
const PACKAGE_NAME_MAX_LENGTH = 214;

/** A spec neither the package manager nor the registry would take; `reason` is what the person reads. */
export class InvalidInstallSpecError extends Error {
  readonly spec: string;
  readonly reason: string;

  constructor(spec: string, reason: string) {
    super(`plugin-manager: ${reason}: ${spec}`);
    this.name = "InvalidInstallSpecError";
    this.spec = spec;
    this.reason = reason;
  }
}

function invalid(spec: string, reason: string): InvalidInstallSpecError {
  return new InvalidInstallSpecError(spec, reason);
}

/** The host a git spec is cloned from: the shorthand's host, the scp-like user@host, or the URL's host with its port. */
function gitHost(spec: string): string {
  const shorthand = /^([a-z]+):/i.exec(spec)?.[1]?.toLowerCase();
  if (shorthand !== undefined && Object.hasOwn(GIT_SHORTHAND_HOSTS, shorthand)) return GIT_SHORTHAND_HOSTS[shorthand] as string;
  const scp = /^git@([^:]+):/i.exec(spec)?.[1];
  if (scp !== undefined) return scp.toLowerCase();
  return new URL(spec.replace(/^git\+/i, "")).host;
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
export function parseInstallSpec(raw: string): ParsedInstallSpec {
  const spec = raw.trim();
  if (spec === "") throw invalid(spec, "the package spec must not be empty");
  const path = spec.replace(/^(?:file|link):/, "");
  if (path !== spec || isAbsolute(path)) {
    if (!isAbsolute(path)) throw invalid(spec, "a local path must be absolute");
    return TARBALL_SPEC.test(path) ? { kind: "tarball", spec, path } : { kind: "path", spec, path };
  }
  if (/^\.{1,2}(?:[\\/]|$)/.test(spec)) throw invalid(spec, "a local path must be absolute");
  const git = GIT_SHORTHAND.test(spec) || GIT_URL.test(spec) || HOSTED_REPOSITORY_URL.test(spec);
  if (git && !TARBALL_SPEC.test(spec)) return { kind: "git", spec, host: gitHost(spec) };
  if (/^https?:\/\//i.test(spec)) {
    if (TARBALL_SPEC.test(spec)) return { kind: "tarball", spec, host: new URL(spec).host };
    throw invalid(spec, "a URL must point at a git repository or a tarball");
  }
  const at = spec.indexOf("@", 1);
  const name = at === -1 ? spec : spec.slice(0, at);
  const range = at === -1 ? undefined : spec.slice(at + 1);
  if (name.length > PACKAGE_NAME_MAX_LENGTH || !PACKAGE_NAME.test(name)) {
    throw invalid(spec, "not a package name the registry accepts");
  }
  if (range === "") throw invalid(spec, "a version after @ must not be empty");
  return range === undefined ? { kind: "registry", spec, name } : { kind: "registry", spec, name, range };
}

/**
 * The package name a spec names before the package manager runs.
 * @param spec A parsed registry spec's name, or the trimmed spec itself.
 * @returns The package name, for `registry` and `path` specs only.
 */
export function packageNameOf(spec: string): string {
  const trimmed = spec.trim();
  if (trimmed === "") throw new TypeError("package spec must not be empty");
  if (trimmed.startsWith("@")) {
    const slash = trimmed.indexOf("/");
    if (slash < 0) return trimmed;
    const version = trimmed.indexOf("@", slash);
    return version < 0 ? trimmed : trimmed.slice(0, version);
  }
  const version = trimmed.indexOf("@");
  return version <= 0 ? trimmed : trimmed.slice(0, version);
}
