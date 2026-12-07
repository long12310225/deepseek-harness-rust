/**
 * The plugin-facing HTTP route host.
 *
 * Plugins such as the third-party market mount Node `http` handlers through
 * the Cordis `webServer` service. The Rust host keeps the browser-facing
 * listener; this loopback server only holds the plugin route table, and the
 * Rust host proxies plugin prefixes here.
 */
import { createServer } from "node:http";
/** Loopback HTTP server holding plugin-registered routes. */
export class WebServerService {
    ctx;
    host = "127.0.0.1";
    port = 0;
    routes = [];
    server = createServer((request, response) => {
        void this.dispatch(request, response);
    });
    constructor(ctx) {
        this.ctx = ctx;
    }
    /** Bind on an ephemeral loopback port once. */
    async start() {
        if (this.port !== 0)
            return;
        await new Promise((resolve, reject) => {
            this.server.once("error", reject);
            this.server.listen(0, this.host, () => resolve());
        });
        this.port = this.server.address().port;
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
    getOrigin() {
        if (this.port === 0)
            throw new Error("webserver: origin read before the listener bound a port");
        return `http://${this.host}:${String(this.port)}`;
    }
    /** Register one route and return its disposer. */
    register(route) {
        this.routes.push(route);
        return () => {
            const index = this.routes.indexOf(route);
            if (index >= 0)
                this.routes.splice(index, 1);
        };
    }
    /** Close the listener. */
    async close() {
        if (this.port === 0)
            return;
        await new Promise((resolve) => this.server.close(() => resolve()));
        this.port = 0;
    }
    async dispatch(request, response) {
        const next = async () => this.route(request, response);
        if (this.ctx === undefined) {
            await next();
            return;
        }
        try {
            await this.ctx.waterfall(this.ctx, "webserver/request", request, response, next);
        }
        catch (error) {
            if (!response.headersSent) {
                response.writeHead(500, { "content-type": "application/json; charset=utf-8" });
            }
            if (!response.writableEnded) {
                response.end(JSON.stringify({ error: error instanceof Error ? error.message : String(error) }));
            }
        }
    }
    async route(request, response) {
        let pathname = "/";
        try {
            pathname = new URL(request.url ?? "/", `http://${request.headers.host ?? this.host}`).pathname;
        }
        catch {
            // A malformed target keeps the root path; the 404 below answers it.
        }
        const route = [...this.routes].reverse().find(candidate => (candidate.kind ?? "exact") === "exact" ? candidate.path === pathname : pathname.startsWith(candidate.path));
        if (route === undefined) {
            response.writeHead(404, { "content-type": "application/json; charset=utf-8" });
            response.end(JSON.stringify({ error: "no plugin route owns this path" }));
            return;
        }
        try {
            await route.handler(request, response);
        }
        catch (error) {
            if (!response.headersSent) {
                response.writeHead(500, { "content-type": "application/json; charset=utf-8" });
            }
            if (!response.writableEnded) {
                response.end(JSON.stringify({ error: error instanceof Error ? error.message : String(error) }));
            }
        }
    }
}
//# sourceMappingURL=web-server.js.map