/**
 * Host trust check for plugin HTTP routes.
 *
 * The Rust host owns browser authentication and proxies admitted requests to
 * this loopback plugin server. Plugins such as the third-party `dsh-m` market
 * still read the official `connection.requestRejection` gate, so this shim
 * performs the same loopback/same-origin fence for the requests the Rust host
 * forwards. A missing or untrusted authority is rejected (the plugin treats a
 * rejection as fail-closed).
 */

/** Header values Node hands a plugin route. */
export type HeaderValue = string | string[] | undefined;

/** One request's headers, as `dsh-m` passes them to `requestRejection`. */
export interface TrustFacts {
  headers?: Record<string, HeaderValue>;
}

/** Authorities that count as the local desktop host. */
export const LOOPBACK_HOSTS = ["127.0.0.1", "localhost", "::1"] as const;

function first(value: HeaderValue): string | undefined {
  return Array.isArray(value) ? value[0] : value;
}

/** The hostname of an authority (`host:port`, `[::1]:port`). */
function hostname(authority: string): string | undefined {
  const trimmed = authority.trim().toLowerCase();
  if (trimmed === "") return undefined;
  if (trimmed.startsWith("[")) {
    const end = trimmed.indexOf("]");
    return end >= 0 ? trimmed.slice(1, end) : undefined;
  }
  const colon = trimmed.lastIndexOf(":");
  return colon >= 0 ? trimmed.slice(0, colon) : trimmed;
}

/** The explicit port of an authority (`host:port`, `[::1]:port`). */
function portOf(authority: string): string | undefined {
  const trimmed = authority.trim().toLowerCase();
  if (trimmed.startsWith("[")) {
    const end = trimmed.indexOf("]");
    if (end < 0) return undefined;
    const rest = trimmed.slice(end + 1);
    return rest.startsWith(":") ? rest.slice(1) : undefined;
  }
  const colon = trimmed.lastIndexOf(":");
  return colon >= 0 ? trimmed.slice(colon + 1) : undefined;
}

/** Whether a `Host` header and an origin URL name the same authority. */
function sameAuthority(host: string, origin: URL): boolean {
  if (hostname(host) !== hostname(origin.host)) return false;
  const hostPort = portOf(host);
  const originPort = origin.port;
  if (originPort === "") {
    const defaultPort = origin.protocol === "https:" ? "443" : origin.protocol === "http:" ? "80" : undefined;
    return hostPort === undefined || hostPort === defaultPort;
  }
  return hostPort === originPort;
}

/**
 * Return the HTTP status a host should reject with, or `undefined` to admit.
 *
 * The Rust host already authenticated the browser request; this fence keeps a
 * proxied cross-origin or DNS-rebinding request from driving a plugin route.
 */
export function requestRejection(
  facts: TrustFacts | undefined,
  trustedHosts: readonly string[] = LOOPBACK_HOSTS,
): number | undefined {
  const headers = facts?.headers ?? {};
  const trusted = new Set(trustedHosts.map((host) => host.toLowerCase()));
  const host = first(headers["host"] ?? headers["Host"]);
  const origin = first(headers["origin"] ?? headers["Origin"]);
  if (host !== undefined) {
    const name = hostname(host);
    if (name === undefined || !trusted.has(name)) return 403;
  }
  if (origin !== undefined) {
    let parsed: URL;
    try {
      parsed = new URL(origin);
    } catch {
      return 403;
    }
    const name = hostname(parsed.host);
    if (name === undefined || !trusted.has(name)) return 403;
    if (host !== undefined && !sameAuthority(host, parsed)) return 403;
  }
  return undefined;
}
