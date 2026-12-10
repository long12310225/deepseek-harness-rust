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
export declare const LOOPBACK_HOSTS: readonly ["127.0.0.1", "localhost", "::1"];
/**
 * Return the HTTP status a host should reject with, or `undefined` to admit.
 *
 * The Rust host already authenticated the browser request; this fence keeps a
 * proxied cross-origin or DNS-rebinding request from driving a plugin route.
 */
export declare function requestRejection(facts: TrustFacts | undefined, trustedHosts?: readonly string[]): number | undefined;
