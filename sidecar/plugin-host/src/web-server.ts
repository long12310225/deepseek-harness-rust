/**
 * The plugin-facing HTTP route host.
 *
 * Plugins such as the third-party market mount Node `http` handlers through
 * the Cordis `webServer` service. The Rust host keeps the browser-facing
 * listener; this loopback server only holds the plugin route table, and the
 * Rust host proxies plugin prefixes here.
 */
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import type { Context } from "@deepseek-ai/cordis";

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
export class WebServerService {
  readonly host = "127.0.0.1";
  port = 0;
  private readonly routes: PluginRoute[] = [];
  private readonly server = createServer((request, response) => {
    void this.dispatch(request, response);
  });

  constructor(private readonly ctx?: Context) {}

  /** Bind on an ephemeral loopback port once. */
  async start(): Promise<void> {
    if (this.port !== 0) return;
    await new Promise<void>((resolve, reject) => {
      this.server.once("error", reject);
      this.server.listen(0, this.host, () => resolve());
    });
    this.port = (this.server.address() as AddressInfo).port;
  }

  /**
   * The loopback origin this route table listens on.
   *
   * MCP OAuth builds its redirect URI from this origin and answers the
   * callback through the `webserver/request` waterfall, so a plugin server that
   * only offered `register` failed every authorization attempt.
   *
   * @throws before the listener binds a port.
   */
  getOrigin(): string {
    if (this.port === 0) throw new Error("webserver: origin read before the listener bound a port");
    return `http://${this.host}:${String(this.port)}`;
  }

  /** Register one route and return its disposer. */
  register(route: PluginRoute): () => void {
    this.routes.push(route);
    return () => {
      const index = this.routes.indexOf(route);
      if (index >= 0) this.routes.splice(index, 1);
    };
  }

  /** Close the listener. */
  async close(): Promise<void> {
    if (this.port === 0) return;
    await new Promise<void>((resolve) => this.server.close(() => resolve()));
    this.port = 0;
  }

  private async dispatch(request: IncomingMessage, response: ServerResponse): Promise<void> {
    const next = async (): Promise<void> => this.route(request, response);
    if (this.ctx === undefined) {
      await next();
      return;
    }
    try {
      await this.ctx.waterfall(this.ctx, "webserver/request", request, response, next);
    } catch (error) {
      if (!response.headersSent) {
        response.writeHead(500, { "content-type": "application/json; charset=utf-8" });
      }
      if (!response.writableEnded) {
        response.end(JSON.stringify({ error: error instanceof Error ? error.message : String(error) }));
      }
    }
  }

  private async route(request: IncomingMessage, response: ServerResponse): Promise<void> {
    let pathname = "/";
    try {
      pathname = new URL(request.url ?? "/", `http://${request.headers.host ?? this.host}`).pathname;
    } catch {
      // A malformed target keeps the root path; the 404 below answers it.
    }
    const route = [...this.routes].reverse().find(candidate =>
      (candidate.kind ?? "exact") === "exact" ? candidate.path === pathname : pathname.startsWith(candidate.path),
    );
    if (route === undefined) {
      response.writeHead(404, { "content-type": "application/json; charset=utf-8" });
      response.end(JSON.stringify({ error: "no plugin route owns this path" }));
      return;
    }
    try {
      await route.handler(request, response);
    } catch (error) {
      if (!response.headersSent) {
        response.writeHead(500, { "content-type": "application/json; charset=utf-8" });
      }
      if (!response.writableEnded) {
        response.end(JSON.stringify({ error: error instanceof Error ? error.message : String(error) }));
      }
    }
  }
}
