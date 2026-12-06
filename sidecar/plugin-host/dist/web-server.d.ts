/**
 * The plugin-facing HTTP route host.
 *
 * Plugins such as the third-party market mount Node `http` handlers through
 * the Cordis `webServer` service. The Rust host keeps the browser-facing
 * listener; this loopback server only holds the plugin route table, and the
 * Rust host proxies plugin prefixes here.
 */
import { type IncomingMessage, type ServerResponse } from "node:http";
/** One plugin route, mirroring the oracle webServer `register` shape. */
export interface PluginRoute {
    /** `exact` matches one pathname; anything else is a prefix. */
    kind?: string;
    /** Pathname the route owns. */
    path: string;
    /** Node request handler. */
    handler: (request: IncomingMessage, response: ServerResponse) => void | Promise<void>;
}
/** Loopback HTTP server holding plugin-registered routes. */
export declare class WebServerService {
    readonly host = "127.0.0.1";
    port: number;
    private readonly routes;
    private readonly server;
    /** Bind on an ephemeral loopback port once. */
    start(): Promise<void>;
    /** Register one route and return its disposer. */
    register(route: PluginRoute): () => void;
    /** Close the listener. */
    close(): Promise<void>;
    private dispatch;
}
