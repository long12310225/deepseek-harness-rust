/**
 * End-to-end test of the sidecar against the checked-in fixture profile.
 *
 * It asserts protocol frames, not internal state: the host boots a bundle layer
 * plus the profile's own patch layer, contains a failing plugin, registers and
 * invokes tools, round-trips events, reports settings and client modules, and
 * disposes every registration before answering `shutdown`. The hot-reload cases
 * edit a copied profile's patch file, manifest, and plugin entry point and
 * assert the frames the watcher produces.
 */
import assert from "node:assert/strict";
import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { once } from "node:events";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const ENTRY = fileURLToPath(new URL("./index.js", import.meta.url));
const FIXTURES = fileURLToPath(new URL("../tests/fixtures", import.meta.url));
const PROFILE = join(FIXTURES, "profile");
const HOME = join(FIXTURES, "home");
const FAKE_PM = join(FIXTURES, "fake-pm.mjs");

/** A plugin the reload cases mount by appending one row to the patch layer. */
const EXTRA_PLUGIN = `/** Fixture plugin mounted by a hot-reload test. */
export const inject = ['tools']

export function apply(ctx) {
  ctx.tools.register({
    name: 'fixture_extra',
    description: 'Reload-provided marker tool.',
    parameters: { type: 'object', properties: {}, additionalProperties: false },
    execute: () => ({ reloaded: true }),
  })
}
`;

/** A patch-layer row mounting {@link EXTRA_PLUGIN}. */
const EXTRA_ROW = "    - id: fixture-extra\n      name: ./plugins/extra/index.js\n";

interface Frame {
  jsonrpc: "2.0";
  id?: number;
  method?: string;
  params?: Record<string, unknown>;
  result?: unknown;
  error?: { code: number; message: string; data?: unknown };
}

class Sidecar {
  readonly frames: Frame[] = [];
  readonly #child: ChildProcessWithoutNullStreams;
  readonly #waiters: { predicate: (frame: Frame) => boolean; resolve: (frame: Frame) => void }[] = [];
  #buffer = "";
  #nextId = 1;

  readonly profileDir: string;

  constructor(profileDir: string = PROFILE, home: string = HOME) {
    this.profileDir = profileDir;
    this.#child = spawn(process.execPath, [ENTRY, "--home", home], { stdio: ["pipe", "pipe", "pipe"] });
    this.#child.stdout.setEncoding("utf8");
    this.#child.stdout.on("data", (chunk: string) => { this.#consume(chunk); });
    this.#child.stderr.setEncoding("utf8");
    this.#child.stderr.on("data", (chunk: string) => { process.stderr.write(chunk); });
  }

  #consume(chunk: string): void {
    this.#buffer += chunk;
    let index = this.#buffer.indexOf("\n");
    while (index >= 0) {
      const line = this.#buffer.slice(0, index).trim();
      this.#buffer = this.#buffer.slice(index + 1);
      index = this.#buffer.indexOf("\n");
      if (line === "") continue;
      const frame = JSON.parse(line) as Frame;
      this.frames.push(frame);
      for (const waiter of [...this.#waiters]) {
        if (!waiter.predicate(frame)) continue;
        this.#waiters.splice(this.#waiters.indexOf(waiter), 1);
        waiter.resolve(frame);
      }
    }
  }

  next(predicate: (frame: Frame) => boolean, label: string, timeoutMs = 15_000): Promise<Frame> {
    const existing = this.frames.find(predicate);
    if (existing !== undefined) return Promise.resolve(existing);
    return new Promise<Frame>((resolve, reject) => {
      const timer = setTimeout(() => { reject(new Error(`timed out waiting for ${label}`)); }, timeoutMs);
      timer.unref();
      this.#waiters.push({
        predicate,
        resolve: (frame) => { clearTimeout(timer); resolve(frame); },
      });
    });
  }

  async initialize(extra: Record<string, unknown> = {}): Promise<Frame> {
    return this.call("initialize", { protocolVersion: 2, profile: { name: "fixture", dir: this.profileDir }, ...extra });
  }

  /** Frames received so far that match a predicate. */
  matching(predicate: (frame: Frame) => boolean): Frame[] {
    return this.frames.filter(predicate);
  }

  /** The `count`th frame matching a predicate, waiting until it arrives. */
  nth(predicate: (frame: Frame) => boolean, count: number, label: string, timeoutMs = 15_000): Promise<Frame> {
    const seen = this.frames.filter(predicate);
    if (seen.length >= count) return Promise.resolve(seen[count - 1] as Frame);
    let remaining = count - seen.length;
    return new Promise<Frame>((resolve, reject) => {
      const timer = setTimeout(() => { reject(new Error(`timed out waiting for ${label}`)); }, timeoutMs);
      timer.unref();
      this.#waiters.push({
        predicate: (frame) => {
          if (!predicate(frame)) return false;
          remaining -= 1;
          return remaining === 0;
        },
        resolve: (frame) => { clearTimeout(timer); resolve(frame); },
      });
    });
  }

  /** Wait `ms` without expecting a frame, to prove that no reload happened. */
  async settle(ms: number): Promise<void> {
    await new Promise<void>((resolve) => { setTimeout(resolve, ms); });
  }

  async call(method: string, params?: unknown): Promise<Frame> {
    const id = this.#nextId;
    this.#nextId += 1;
    this.#child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    return this.next(frame => frame.id === id && frame.method === undefined, `response to ${method}`);
  }

  notify(method: string, params?: unknown): void {
    this.#child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method, params })}\n`);
  }

  answer(frame: Frame, result: unknown): void {
    this.#child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id: frame.id, result })}\n`);
  }

  async exited(): Promise<number | null> {
    const [code] = await once(this.#child, "exit");
    return code as number | null;
  }

  kill(): void {
    this.#child.kill();
  }
}

test("skips a bundle whose platform list excludes the Host", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const other = process.platform === "win32" ? "darwin" : "win32";
  const bundle = join(profile, "node_modules", "unsupported-bundle");
  mkdirSync(bundle, { recursive: true });
  writeFileSync(join(bundle, "package.json"), JSON.stringify({
    name: "unsupported-bundle",
    version: "1.0.0",
    private: true,
    type: "module",
    dsh: { bundle: { platforms: [other], patch: "cordis.patch.yml" } },
  }));
  writeFileSync(join(bundle, "cordis.patch.yml"), "- insert:\n    - id: unsupported-marker\n      name: ./marker.js\n");
  writeFileSync(join(bundle, "marker.js"), `export const inject = ['tools']

export function apply(ctx) {
  ctx.tools.register({
    name: 'unsupported_tool',
    description: 'A tool from a bundle the Host excludes.',
    parameters: { type: 'object', properties: {}, additionalProperties: false },
    execute: () => ({}),
  })
}
`);
  const manifestPath = join(profile, "package.json");
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as { dsh: { profile: { bundles: string[] } } };
  manifest.dsh.profile.bundles = ["fixture-bundle", "unsupported-bundle"];
  writeFileSync(manifestPath, JSON.stringify(manifest));
  const sidecar = new Sidecar(profile);
  try {
    const init = await sidecar.initialize();
    assert.equal(init.error, undefined);
    const result = init.result as {
      profile: { layers: { label: string }[] };
      tools: { name: string }[];
    };
    assert.deepEqual(result.profile.layers.map(layer => layer.label), ["fixture-bundle", "profile", "home"]);
    assert.equal(result.tools.some(tool => tool.name === "unsupported_tool"), false);
    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("boots a profile tree and speaks the host protocol", async () => {
  const sidecar = new Sidecar();
  try {
    const init = await sidecar.initialize({ services: ["fs"] });
    assert.equal(init.error, undefined);
    const result = init.result as {
      protocolVersion: number;
      server: { name: string; version: string };
      profile: { dir: string; bundles: string[]; layers: { label: string }[] };
      capabilities: Record<string, boolean>;
      tools: { name: string; plugin: string }[];
      commands: { name: string }[];
      settings: { ns: string }[];
      clientModules: { id: string; platform: string; bundle: string; immediately: boolean; external: string[] }[];
      plugins: { id: string; state: string }[];
      diagnostics: string[];
    };
    assert.equal(result.protocolVersion, 2);
    assert.deepEqual(result.server, { name: "@dsh-rust/plugin-host", version: "0.1.0" });
    assert.deepEqual(result.profile.bundles, ["fixture-bundle"]);
    // Bundle layer, then the profile's own layer, then the home-level layer.
    assert.deepEqual(result.profile.layers.map(layer => layer.label), ["fixture-bundle", "profile", "home"]);
    assert.equal(result.capabilities["tools"], true);
    assert.deepEqual(
      result.tools.map(tool => tool.name).sort(),
      ["fixture_after_dispose", "fixture_bundle", "fixture_crash", "fixture_echo", "fixture_exec", "fixture_fail", "fixture_home", "fixture_host"],
    );
    assert.equal(result.tools.find(tool => tool.name === "fixture_bundle")?.plugin, "include:fixture-bundle-marker");
    assert.deepEqual(result.commands.map(command => command.name), ["fixture-cmd"]);
    // The failing fixture entry stays in the tree and does not stop the host.
    assert.equal(result.plugins.find(plugin => plugin.id === "include:fixture-failing")?.state, "failed");
    assert.deepEqual(result.diagnostics.length > 0, true);
    assert.deepEqual(result.settings.map(namespace => namespace.ns), ["include:fixture-basic"]);
    const installed = (result as unknown as { profile: { installed: { name: string; version: string | null; bundle: boolean }[] } }).profile.installed;
    const fixtureBundle = installed.find(entry => entry.name === "fixture-bundle");
    assert.equal(fixtureBundle?.version, "1.0.0");
    assert.equal(fixtureBundle?.bundle, true);
    const exemptions = (result as unknown as { profile: { exemptions: Record<string, string[]> } }).profile.exemptions;
    assert.deepEqual(exemptions["fixture-bundle@1.0.0"], ["0.0.0-test"]);
    assert.deepEqual(
      result.clientModules.map(row => ({
        id: row.id,
        entry: (row as unknown as { entry: string }).entry,
        platform: row.platform,
        inject: (row as unknown as { inject: string[] }).inject,
        external: row.external,
        immediately: row.immediately,
      })),
      [
        { id: "fixture-client", entry: "include:fixture-client", platform: "web", inject: [], external: ["react"], immediately: true },
      ],
    );
    assert.ok(result.clientModules[0]?.bundle.endsWith("client.js"));
    assert.ok(
      (result.clientModules[0] as unknown as { assets?: string }).assets?.endsWith("assets"),
    );
    assert.equal(
      (result.clientModules[0] as unknown as { isolation?: string }).isolation,
      "style",
    );

    // A tool call round-trips the plugin's value, including its resolved config.
    const echo = await sidecar.call("tools/call", { name: "fixture_echo", arguments: { text: "hi" }, callId: "c1" });
    assert.deepEqual(echo.result, { value: { text: "hi", greeting: "hello" } });

    // The host's owning session and agent reach the plugin's tool body.
    const owned = await sidecar.call("tools/call", {
      name: "fixture_exec",
      arguments: {},
      callId: "c-exec",
      sessionId: "session-1",
      agentId: "agent-1",
    });
    assert.deepEqual(owned.result, {
      value: { callId: "c-exec", sessionId: "session-1", agentSessionId: "session-1", agentId: "agent-1" },
    });
    const bare = await sidecar.call("tools/call", { name: "fixture_exec", arguments: {}, callId: "c-bare" });
    assert.deepEqual(bare.result, {
      value: { callId: "c-bare", sessionId: null, agentSessionId: null, agentId: null },
    });

    // A structured plugin failure maps onto the bridge's error taxonomy.
    const failed = await sidecar.call("tools/call", { name: "fixture_fail", arguments: {} });
    assert.equal(failed.error?.code, -32011);
    assert.deepEqual(failed.error?.data, {
      code: "FIXTURE_FAILED",
      message: "fixture failure",
      reason: "the fixture always fails",
    });

    // The Rust service proxy: the plugin asks the host, the host answers.
    const hostCall = sidecar.call("tools/call", { name: "fixture_host", arguments: {} });
    const request = await sidecar.next(frame => frame.method === "service/invoke", "service/invoke");
    assert.deepEqual(request.params, { service: "hostMath", method: "add", args: [2, 3] });
    sidecar.answer(request, 5);
    assert.deepEqual((await hostCall).result, { value: { sum: 5 } });

    // Events: subscribe, host emit, plugin reaction.
    const subscribed = await sidecar.call("events/subscribe", { names: ["fixture/pong", "fixture/disposed"] });
    assert.deepEqual(subscribed.result, { subscribed: ["fixture/pong", "fixture/disposed"] });
    const emitted = await sidecar.call("events/emit", { name: "fixture/ping", payload: { n: 1 } });
    assert.deepEqual(emitted.result, { delivered: true });
    const pong = await sidecar.next(frame => frame.method === "event", "fixture/pong event");
    assert.deepEqual(pong.params, { name: "fixture/pong", payload: { echoed: { n: 1 }, plugin: "fixture-basic" }, at: (pong.params as { at: number }).at });

    const described = await sidecar.call("settings/describe");
    const namespaces = (described.result as { namespaces: { ns: string; schema: unknown; value: unknown; applies: string }[] }).namespaces;
    assert.equal(namespaces[0]?.ns, "include:fixture-basic");
    assert.deepEqual(namespaces[0]?.value, { greeting: "hello" });
    assert.equal(namespaces[0]?.applies, "live");

    const command = await sidecar.call("commands/execute", { name: "fixture-cmd", rawInput: " abc" });
    assert.deepEqual(command.result, { ok: true, result: { echoed: " abc", config: "hello" } });

    // Shutdown disposes every registration before answering.
    const shutdown = await sidecar.call("shutdown");
    const shutdownResult = shutdown.result as { ok: boolean; disposed: number };
    assert.equal(shutdownResult.ok, true);
    // Every entry that had a fiber (active or failed) was disposed.
    assert.equal(
      shutdownResult.disposed,
      result.plugins.filter(plugin => plugin.state === "active" || plugin.state === "failed").length,
    );
    assert.equal(shutdownResult.disposed >= 6, true);
    const disposedNames = sidecar.frames
      .filter(frame => frame.method === "tool/disposed")
      .map(frame => (frame.params as { name: string }).name)
      .sort();
    assert.deepEqual(disposedNames, [
      "fixture_after_dispose",
      "fixture_bundle",
      "fixture_crash",
      "fixture_echo",
      "fixture_exec",
      "fixture_fail",
      "fixture_home",
      "fixture_host",
    ]);
    // The plugin's own dispose hook ran, and its event reached the host first.
    const disposedEvent = sidecar.frames.findIndex(frame => frame.method === "event" && (frame.params as { name: string }).name === "fixture/disposed");
    const responseIndex = sidecar.frames.findIndex(frame => frame.id === shutdown.id);
    assert.equal(disposedEvent >= 0 && disposedEvent < responseIndex, true);
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
  }
});

test("contains a crashed plugin host and reports the crash", async () => {
  const sidecar = new Sidecar();
  try {
    await sidecar.initialize();
    const crashed = sidecar.call("tools/call", { name: "fixture_crash", arguments: {} });
    crashed.catch(() => undefined);
    assert.equal(await sidecar.exited(), 7);
    // The in-flight call never receives a frame: the process is gone, not wedged.
    assert.equal(sidecar.frames.some(frame => frame.id === 2 && frame.method === undefined), false);
  } finally {
    sidecar.kill();
  }
});

test("installs and uninstalls a plugin package in the profile directory", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    const init = await sidecar.initialize();
    assert.equal(init.error, undefined);

    const installed = await sidecar.call("plugins/install", {
      spec: "fixture-installed-plugin",
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    assert.equal(installed.error, undefined, JSON.stringify(installed.error));
    const installResult = installed.result as {
      ok: boolean;
      install: {
        packageName: string;
        exitCode: number;
        rowAdded: boolean;
        bundle: string | null;
        version: string | null;
        args: string[];
        warnings: string[];
      };
      tools: { name: string }[];
      profile: { layers: { label: string }[] };
    };
    assert.equal(installResult.ok, true);
    assert.equal(installResult.install.packageName, "fixture-installed-plugin");
    assert.equal(installResult.install.exitCode, 0);
    assert.equal(installResult.install.rowAdded, true);
    assert.equal(installResult.install.bundle, null);
    assert.equal(installResult.install.version, "1.0.0");
    assert.deepEqual(installResult.install.args, [FAKE_PM, "add", "fixture-installed-plugin"]);
    // The oracle's wording for a package that contributes no profile layer.
    assert.deepEqual(installResult.install.warnings, [
      "dsh: warning: fixture-installed-plugin declares no dsh.bundle — installed as a plain dependency, not a profile layer",
    ]);
    // The reloaded tree mounts the installed package's tool.
    assert.equal(installResult.tools.some(tool => tool.name === "installed_tool"), true);
    const call = await sidecar.call("tools/call", { name: "installed_tool", arguments: {} });
    assert.deepEqual(call.result, { value: { plugin: "fixture-installed-plugin" } });
    // The package manager ran in the profile directory, not the launcher's.
    const log = readFileSync(join(profile, "pm-log.jsonl"), "utf8").trim().split("\n").map(line => JSON.parse(line) as { cwd: string; args: string[] });
    assert.deepEqual(log[0]?.args, ["add", "fixture-installed-plugin"]);
    assert.equal(log[0]?.cwd, profile);
    // `package.json` records the dependency with pnpm's caret prefix, and the
    // mounting row is an `insert` patch entry.
    const manifestAfterInstall = JSON.parse(readFileSync(join(profile, "package.json"), "utf8")) as {
      dependencies: Record<string, string>;
      dsh: { profile: { bundles: string[] } };
    };
    assert.deepEqual(manifestAfterInstall.dependencies, { "fixture-installed-plugin": "^1.0.0" });
    assert.deepEqual(manifestAfterInstall.dsh.profile.bundles, ["fixture-bundle"]);
    assert.equal(readFileSync(join(profile, "cordis.patch.yml"), "utf8").includes("fixture-installed-plugin"), true);

    const uninstalled = await sidecar.call("plugins/uninstall", {
      name: "fixture-installed-plugin",
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    assert.equal(uninstalled.error, undefined, JSON.stringify(uninstalled.error));
    const uninstallResult = uninstalled.result as {
      uninstall: { rowsRemoved: number; args: string[]; dependencies: string[] };
      tools: { name: string }[];
    };
    assert.equal(uninstallResult.uninstall.rowsRemoved, 1);
    assert.deepEqual(uninstallResult.uninstall.args, [FAKE_PM, "remove", "fixture-installed-plugin"]);
    assert.deepEqual(uninstallResult.uninstall.dependencies, []);
    assert.equal(uninstallResult.tools.some(tool => tool.name === "installed_tool"), false);
    assert.equal((await sidecar.call("tools/call", { name: "installed_tool", arguments: {} })).error?.code, -32010);
    const manifestAfterRemoval = JSON.parse(readFileSync(join(profile, "package.json"), "utf8")) as { dependencies: Record<string, string> };
    assert.deepEqual(manifestAfterRemoval.dependencies, {});

    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("enables and disables a plugin row", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    const initialized = await sidecar.initialize();
    const row = (initialized.result as unknown as { plugins: { id: string; state: string }[] }).plugins
      .find(plugin => plugin.id !== "include");
    assert.ok(row !== undefined);
    const disabled = await sidecar.call("plugins/set-plugin-enabled", { entryId: row.id, enabled: false });
    assert.equal(disabled.error, undefined, JSON.stringify(disabled.error));
    assert.equal((disabled.result as { change: { changed: boolean } }).change.changed, true);
    const afterDisable = await sidecar.call("plugins/list");
    assert.notEqual(
      (afterDisable.result as { plugins: { id: string; state: string }[] }).plugins.find(plugin => plugin.id === row.id)?.state,
      "active",
    );
    const enabled = await sidecar.call("plugins/set-plugin-enabled", { entryId: row.id, enabled: true });
    assert.equal((enabled.result as { change: { changed: boolean } }).change.changed, true);
    const afterEnable = await sidecar.call("plugins/list");
    assert.notEqual(
      (afterEnable.result as { plugins: { id: string; state: string }[] }).plugins.find(plugin => plugin.id === row.id)?.state,
      "disabled",
    );
    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("replaces a settings namespace through the loaders config", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    await sidecar.initialize();
    const replaced = await sidecar.call("settings/replace", {
      ns: "include:fixture-basic",
      section: { greeting: "replaced" },
    });
    assert.equal(replaced.error, undefined, JSON.stringify(replaced.error));
    const after = await sidecar.call("settings/describe");
    const namespace = (after.result as { namespaces: { ns: string; value: { greeting: string } }[] }).namespaces
      .find(candidate => candidate.ns === "include:fixture-basic");
    assert.equal(namespace?.value.greeting, "replaced");
    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("reports client module rows with their built bundle", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    const initialized = await sidecar.initialize();
    const rows = (initialized.result as unknown as { clientModules: { id: string; bundle: string; immediately: boolean }[] }).clientModules;
    const row = rows.find(candidate => candidate.id === "fixture-client");
    assert.ok(row !== undefined);
    assert.equal(row.immediately, true);
    assert.ok(row.bundle.endsWith("client.js"), row.bundle);
    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("updates a settings namespace through the loaders config", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    await sidecar.initialize();
    const before = await sidecar.call("settings/describe");
    const beforeNamespace = (before.result as { namespaces: { ns: string; value: { greeting: string } }[] }).namespaces
      .find(namespace => namespace.ns === "include:fixture-basic");
    assert.equal(beforeNamespace?.value.greeting, "hello");
    const updated = await sidecar.call("settings/update", {
      ns: "include:fixture-basic",
      patch: { greeting: "hi" },
    });
    assert.equal(updated.error, undefined, JSON.stringify(updated.error));
    const after = await sidecar.call("settings/describe");
    const afterNamespace = (after.result as { namespaces: { ns: string; value: { greeting: string } }[] }).namespaces
      .find(namespace => namespace.ns === "include:fixture-basic");
    assert.equal(afterNamespace?.value.greeting, "hi");
    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("inspects registry, path, and missing specs", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const extra = join(profile, "node_modules", "extra-bundle");
  mkdirSync(extra, { recursive: true });
  writeFileSync(join(extra, "package.json"), JSON.stringify({
    name: "extra-bundle", version: "0.1.0", dsh: { bundle: { patch: "cordis.patch.yml" } },
  }));
  const sidecar = new Sidecar(profile);
  try {
    await sidecar.initialize();
    const known = await sidecar.call("plugins/inspect", { spec: "fixture-bundle" });
    assert.deepEqual((known.result as { problem: string }).problem, "already-installed");
    const path = await sidecar.call("plugins/inspect", { spec: extra });
    assert.deepEqual(path.result, {
      status: "accepted", kind: "path", name: "extra-bundle", version: "0.1.0", bundle: true, registry: null,
    });
    const missing = await sidecar.call("plugins/inspect", { spec: join(profile, "node_modules", "absent") });
    assert.deepEqual((missing.result as { problem: string }).problem, "not-a-package");
    assert.equal((missing.result as { status: string }).status, "refused");
    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("reads a bundle's detail document", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    await sidecar.initialize();
    const detail = await sidecar.call("plugins/bundle-detail", { name: "fixture-bundle" });
    const result = detail.result as { markdown: string };
    assert.deepEqual({ ...result, markdown: result.markdown.replace(/\r\n/g, "\n") }, {
      status: "found",
      origin: "readme",
      path: "README.md",
      markdown: "# Fixture bundle\n\nDetail from the fixture package.\n",
    });
    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("enables and disables a bundle layer", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    await sidecar.initialize();
    const disabled = await sidecar.call("plugins/set-bundle-enabled", { name: "fixture-bundle", enabled: false });
    assert.equal(disabled.error, undefined, JSON.stringify(disabled.error));
    assert.deepEqual((disabled.result as { change: { changed: boolean; bundles: string[] } }).change, {
      name: "fixture-bundle", enabled: false, changed: true, bundles: [],
    });
    const enabled = await sidecar.call("plugins/set-bundle-enabled", { name: "fixture-bundle", enabled: true });
    assert.deepEqual((enabled.result as { change: { bundles: string[] } }).change.bundles, ["fixture-bundle"]);
    const refused = await sidecar.call("plugins/set-bundle-enabled", { name: "missing-bundle", enabled: true });
    assert.equal(refused.error?.code, -32040);
    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("describes the profile after an install", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    await sidecar.initialize();
    await sidecar.call("plugins/install", {
      spec: "fixture-installed-plugin",
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    const described = await sidecar.call("profile/describe");
    const profileInfo = (described.result as { profile: { installed: { name: string; version: string | null }[] } }).profile;
    const installed = profileInfo.installed.find(entry => entry.name === "fixture-installed-plugin");
    assert.equal(installed?.version, "1.0.0");
    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("lists a package's published versions", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    await sidecar.initialize();
    const listed = await sidecar.call("plugins/versions", {
      name: "fixture-installed-plugin",
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    assert.equal(listed.error, undefined, JSON.stringify(listed.error));
    assert.deepEqual(listed.result, {
      packageName: "fixture-installed-plugin",
      versions: ["1.0.0", "1.1.0", "2.0.0"],
      publishedAt: {
        "1.0.0": "2024-01-01T00:00:00.000Z",
        "1.1.0": "2024-02-01T00:00:00.000Z",
        "2.0.0": "2024-03-01T00:00:00.000Z",
      },
      distTags: [
        { tag: "latest", version: "2.0.0" },
        { tag: "beta", version: "1.1.0" },
      ],
    });
    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("reads one version's manifest facts", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    await sidecar.initialize();
    const facts = await sidecar.call("plugins/version-facts", {
      name: "fixture-installed-plugin",
      version: "1.1.0",
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    assert.equal(facts.error, undefined, JSON.stringify(facts.error));
    assert.deepEqual(facts.result, {
      name: "fixture-installed-plugin",
      version: "1.1.0",
      engines: { dsh: "^0.3.0-rc.2" },
      peerDependencies: { "@deepseek-ai/dsh": "^0.3.0-rc.2" },
      deprecated: "use 2.0.0",
      bundle: true,
    });
    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("updates a plugin package and restores the saved spec on failure", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    await sidecar.initialize();
    const manager = { command: process.execPath, args: [FAKE_PM] };
    const installed = await sidecar.call("plugins/install", {
      spec: "fixture-installed-plugin",
      packageManager: manager,
    });
    assert.equal(installed.error, undefined, JSON.stringify(installed.error));

    const updated = await sidecar.call("plugins/update", {
      name: "fixture-installed-plugin",
      spec: "fixture-installed-plugin@2.0.0",
      packageManager: manager,
    });
    assert.equal(updated.error, undefined, JSON.stringify(updated.error));
    const result = updated.result as {
      ok: boolean;
      update: {
        packageName: string;
        from: string;
        to: string;
        install: { packageName: string; args: string[] };
        uninstall: { packageName: string; args: string[] };
      };
      tools: { name: string }[];
    };
    assert.equal(result.ok, true);
    assert.equal(result.update.packageName, "fixture-installed-plugin");
    assert.equal(result.update.from, "^1.0.0");
    assert.equal(result.update.to, "fixture-installed-plugin@2.0.0");
    assert.deepEqual(result.update.uninstall.args, [FAKE_PM, "remove", "fixture-installed-plugin"]);
    assert.deepEqual(result.update.install.args, [FAKE_PM, "add", "fixture-installed-plugin@2.0.0"]);
    assert.equal(result.tools.some(tool => tool.name === "installed_tool"), true);

    const failed = await sidecar.call("plugins/update", {
      name: "fixture-installed-plugin",
      spec: "fixture-installed-plugin@9.9.9",
      packageManager: manager,
    });
    assert.equal(failed.error?.code, -32040);
    const manifest = JSON.parse(readFileSync(join(profile, "package.json"), "utf8")) as {
      dependencies: Record<string, string>;
    };
    assert.deepEqual(manifest.dependencies, { "fixture-installed-plugin": "^1.0.0" });
    const log = readFileSync(join(profile, "pm-log.jsonl"), "utf8").trim().split("\n").map(line => JSON.parse(line) as { args: string[] });
    assert.deepEqual(log.at(-1)?.args, ["add", "fixture-installed-plugin@^1.0.0"]);

    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("installs a bundle package by selecting its dsh.profile layer", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    assert.equal((await sidecar.initialize()).error, undefined);
    const installed = await sidecar.call("plugins/install", {
      spec: "fixture-installed-bundle",
      saveExact: true,
      registry: "https://registry.example.test/",
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    assert.equal(installed.error, undefined, JSON.stringify(installed.error));
    const result = installed.result as {
      install: { bundle: string | null; rowAdded: boolean; version: string | null; args: string[]; warnings: string[] };
      tools: { name: string }[];
      profile: { bundles: string[]; layers: { label: string }[] };
    };
    assert.equal(result.install.bundle, "fixture-installed-bundle");
    assert.equal(result.install.rowAdded, false);
    assert.equal(result.install.version, "1.0.0");
    assert.deepEqual(result.install.args, [
      FAKE_PM,
      "add",
      "fixture-installed-bundle",
      "--save-exact",
      "--registry=https://registry.example.test/",
    ]);
    assert.deepEqual(result.install.warnings, []);
    // The bundle contributes its own patch layer, which mounts its tool.
    assert.deepEqual(result.profile.bundles, ["fixture-bundle", "fixture-installed-bundle"]);
    assert.equal(result.profile.layers.some(layer => layer.label === "fixture-installed-bundle"), true);
    assert.equal(result.tools.some(tool => tool.name === "bundled_tool"), true);
    const manifest = JSON.parse(readFileSync(join(profile, "package.json"), "utf8")) as {
      dependencies: Record<string, string>;
      dsh: { profile: { bundles: string[] } };
    };
    assert.deepEqual(manifest.dependencies, { "fixture-installed-bundle": "1.0.0" });
    assert.deepEqual(manifest.dsh.profile.bundles, ["fixture-bundle", "fixture-installed-bundle"]);

    // Removing the bundle deselects the layer and drops its dependency.
    const removed = await sidecar.call("plugins/uninstall", {
      name: "fixture-installed-bundle",
      registry: "https://registry.example.test/",
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    assert.equal(removed.error, undefined, JSON.stringify(removed.error));
    const removedResult = removed.result as {
      uninstall: { rowsRemoved: number; bundleDeselected: boolean; args: string[] };
      profile: { bundles: string[] };
      tools: { name: string }[];
    };
    assert.equal(removedResult.uninstall.rowsRemoved, 0);
    assert.equal(removedResult.uninstall.bundleDeselected, true);
    assert.deepEqual(removedResult.uninstall.args, [
      FAKE_PM,
      "remove",
      "fixture-installed-bundle",
      "--config.registry=https://registry.example.test/",
    ]);
    assert.deepEqual(removedResult.profile.bundles, ["fixture-bundle"]);
    assert.equal(removedResult.tools.some(tool => tool.name === "bundled_tool"), false);

    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("repairs the profile with the oracle's install arguments", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const sidecar = new Sidecar(profile);
  try {
    assert.equal((await sidecar.initialize()).error, undefined);
    const withoutLockfile = await sidecar.call("plugins/repair", {
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    assert.equal(withoutLockfile.error, undefined, JSON.stringify(withoutLockfile.error));
    const first = withoutLockfile.result as {
      ok: boolean;
      repair: { packageName: string; args: string[]; exitCode: number; hadLockfile: boolean; dependencies: string[] };
      tools: { name: string }[];
    };
    assert.equal(first.ok, true);
    assert.equal(first.repair.packageName, "profile");
    assert.deepEqual(first.repair.args, [FAKE_PM, "install", "--config.lockfile=false"]);
    assert.equal(first.repair.exitCode, 0);
    assert.equal(first.repair.hadLockfile, false);
    assert.deepEqual(first.repair.dependencies, []);
    // The fixture tree still boots after a repair.
    assert.equal(first.tools.some(tool => tool.name === "fixture_echo"), true);

    writeFileSync(join(profile, "pnpm-lock.yaml"), "lockfileVersion: '9.0'\n");
    const withLockfile = await sidecar.call("plugins/repair", {
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    assert.equal(withLockfile.error, undefined, JSON.stringify(withLockfile.error));
    const second = withLockfile.result as { repair: { args: string[]; hadLockfile: boolean } };
    assert.deepEqual(second.repair.args, [FAKE_PM, "install", "--frozen-lockfile"]);
    assert.equal(second.repair.hadLockfile, true);

    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("reports package failures with codes and restores the profile files", async () => {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  const manifestBefore = readFileSync(join(profile, "package.json"), "utf8");
  const patchBefore = readFileSync(join(profile, "cordis.patch.yml"), "utf8");
  const sidecar = new Sidecar(profile);
  try {
    assert.equal((await sidecar.initialize()).error, undefined);
    const broken = await sidecar.call("plugins/install", {
      spec: "broken-plugin",
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    assert.equal(broken.error?.code, -32040);
    assert.equal(broken.error?.message, "package manager exited with 1 while installing broken-plugin");
    const brokenData = broken.error?.data as { code: string; kind: string; exitCode: number; output: string; truncated: boolean };
    assert.equal(brokenData.code, "operation-error");
    assert.equal(brokenData.kind, "not-found");
    assert.equal(brokenData.exitCode, 1);
    assert.equal(brokenData.output.includes("ERR_PNPM_FETCH_404"), true);
    assert.equal(brokenData.truncated, false);
    // A failed run leaves the manifest and the patch layer as they were.
    assert.equal(readFileSync(join(profile, "package.json"), "utf8"), manifestBefore);
    assert.equal(readFileSync(join(profile, "cordis.patch.yml"), "utf8"), patchBefore);

    // Specs the registry and pnpm would both refuse fail before any run.
    const empty = await sidecar.call("plugins/install", { spec: "  " });
    assert.equal(empty.error?.code, -32040);
    assert.equal((empty.error?.data as { code: string }).code, "invalid-spec");
    const flag = await sidecar.call("plugins/install", { spec: "-x" });
    assert.equal(flag.error?.message, "plugin-manager: not a package spec: -x");
    const url = await sidecar.call("plugins/install", { spec: "http://example.test/plugin" });
    assert.equal(url.error?.message, "plugin-manager: a URL must point at a git repository or a tarball: http://example.test/plugin");
    assert.equal((url.error?.data as { code: string }).code, "invalid-spec");

    // A failed repair keeps its own code and kind.
    writeFileSync(join(profile, ".fail-install"), "");
    const repair = await sidecar.call("plugins/repair", {
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    assert.equal(repair.error?.code, -32041);
    assert.equal(repair.error?.message, "package manager exited with 3 while repairing profile");
    const repairData = repair.error?.data as { code: string; kind: string; exitCode: number };
    assert.equal(repairData.code, "operation-error");
    assert.equal(repairData.kind, "network");
    assert.equal(repairData.exitCode, 3);

    // A package whose bundle declaration cannot be validated is rejected after
    // the run and the profile files go back as they were.
    const invalidBundle = await sidecar.call("plugins/install", {
      spec: "bad-bundle-plugin",
      packageManager: { command: process.execPath, args: [FAKE_PM] },
    });
    assert.equal(invalidBundle.error?.code, -32040);
    assert.equal(
      invalidBundle.error?.message,
      "dsh: installation rejected: Cannot validate installed package bad-bundle-plugin: dsh.bundle.patch must be a file path or a list of file paths",
    );
    assert.equal((invalidBundle.error?.data as { kind: string }).kind, "unknown");
    assert.equal(readFileSync(join(profile, "package.json"), "utf8"), manifestBefore);
    assert.equal(readFileSync(join(profile, "cordis.patch.yml"), "utf8"), patchBefore);

    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("rejects an unsupported protocol revision with a coded error", async () => {
  const sidecar = new Sidecar();
  try {
    const response = await sidecar.call("initialize", { protocolVersion: 1, profile: { name: "fixture", dir: PROFILE } });
    assert.equal(response.error?.code, -32602);
    assert.deepEqual(response.error?.data, { supported: 2, requested: 1 });
    assert.equal(await sidecar.call("status").then(frame => (frame.error?.code)), -32001);
    const missing = await sidecar.call("initialize", { protocolVersion: 2, profile: { name: "absent" }, });
    assert.equal(missing.error?.code, -32003);
    assert.equal(await sidecar.call("nope").then(frame => frame.error?.code), -32601);
    sidecar.notify("exit");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
  }
});

/** Frames whose method is the `event` notification with a given name. */
function isEvent(name: string): (frame: Frame) => boolean {
  return frame => frame.method === "event" && (frame.params as { name: string } | undefined)?.name === name;
}

/** Frames for one notification method. */
function isNotification(method: string): (frame: Frame) => boolean {
  return frame => frame.method === method;
}

/** A copied fixture profile with the reload plugin on disk but not mounted. */
function copiedProfile(): { work: string; profile: string } {
  const work = mkdtempSync(join(tmpdir(), "dsh-plugin-host-"));
  const profile = join(work, "profile");
  cpSync(PROFILE, profile, { recursive: true });
  mkdirSync(join(profile, "plugins", "extra"), { recursive: true });
  writeFileSync(join(profile, "plugins", "extra", "index.js"), EXTRA_PLUGIN);
  return { work, profile };
}

const FAST_WATCH = { watch: { stabilityMs: 60, debounceMs: 20 } };

test("reloads the profile when its patch layer changes", async () => {
  const { work, profile } = copiedProfile();
  const sidecar = new Sidecar(profile);
  try {
    const init = await sidecar.initialize(FAST_WATCH);
    assert.equal(init.error, undefined, JSON.stringify(init.error));
    const result = init.result as { capabilities: Record<string, boolean>; diagnostics: string[] };
    // The handshake advertises configuration watching, not module replacement,
    // and says why the latter is unavailable.
    assert.equal(result.capabilities["watch"], true);
    assert.equal(result.capabilities["hotModules"], false);
    assert.equal(result.diagnostics.some(line => line.includes("--expose-internals")), true);

    // Append a row that mounts the extra plugin.
    const patch = readFileSync(join(profile, "cordis.patch.yml"), "utf8");
    writeFileSync(join(profile, "cordis.patch.yml"), `${patch}${EXTRA_ROW}`);

    const boundary = await sidecar.next(isEvent("app-boot/config-reload"), "the config-reload event");
    assert.deepEqual(boundary.params, {
      name: "app-boot/config-reload",
      payload: null,
      at: (boundary.params as { at: number }).at,
    });
    // The registration reached the host before the reload boundary.
    const registered = sidecar.matching(isNotification("tool/registered"))
      .filter(frame => (frame.params as { tool: { name: string } }).tool.name === "fixture_extra");
    assert.equal(registered.length, 1);
    assert.equal(
      sidecar.frames.indexOf(registered[0] as Frame) < sidecar.frames.indexOf(boundary),
      true,
      "tool/registered precedes the reload boundary",
    );
    // The inventory update carries the new row.
    const changed = sidecar.matching(isNotification("plugins/changed"));
    assert.equal(changed.length >= 1, true);
    const rows = (changed.at(-1)?.params as { plugins: { id: string; state: string }[] }).plugins;
    assert.equal(rows.some(row => row.id === "include:fixture-extra" && row.state === "active"), true);
    const listed = await sidecar.call("tools/list");
    assert.equal(
      (listed.result as { tools: { name: string }[] }).tools.some(tool => tool.name === "fixture_extra"),
      true,
    );
    const call = await sidecar.call("tools/call", { name: "fixture_extra", arguments: {} });
    assert.deepEqual(call.result, { value: { reloaded: true } });

    // Removing the row disposes exactly that registration again.
    writeFileSync(join(profile, "cordis.patch.yml"), patch);
    await sidecar.next(frame => frame.method === "tool/disposed"
      && (frame.params as { name: string }).name === "fixture_extra", "the extra tool's disposal");
    await sidecar.nth(isEvent("app-boot/config-reload"), 2, "the second reload boundary");
    const rowSets = sidecar.matching(isNotification("plugins/changed"));
    assert.equal(
      (rowSets.at(-1)?.params as { plugins: { id: string }[] }).plugins.some(row => row.id === "include:fixture-extra"),
      false,
    );

    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("contains a broken patch layer and applies the corrected one", async () => {
  const { work, profile } = copiedProfile();
  const sidecar = new Sidecar(profile);
  try {
    assert.equal((await sidecar.initialize(FAST_WATCH)).error, undefined);
    const patchPath = join(profile, "cordis.patch.yml");
    const original = readFileSync(patchPath, "utf8");
    // An unparsable patch layer: the composition fails before the tree changes.
    writeFileSync(patchPath, "- insert: [\n");

    const failure = await sidecar.next(
      frame => frame.method === "plugin/failed" && (frame.params as { phase: string }).phase === "reload",
      "the reload failure",
    );
    const params = failure.params as { id: string; name: string; phase: string; message: string; state: string };
    assert.equal(params.phase, "reload");
    assert.equal(params.state, "failed");
    assert.equal(params.id, "profile");
    assert.equal(params.name, patchPath);
    assert.equal(params.message.startsWith(`config reload at ${patchPath} failed: `), true);

    // The running tree keeps serving and no reload boundary was crossed.
    assert.equal(sidecar.matching(isEvent("app-boot/config-reload")).length, 0);
    const echoed = await sidecar.call("tools/call", { name: "fixture_echo", arguments: { text: "still" } });
    assert.deepEqual(echoed.result, { value: { text: "still", greeting: "hello" } });

    // A corrected layer applies; the failure did not stop the watch.
    writeFileSync(patchPath, `${original}${EXTRA_ROW}`);
    await sidecar.next(isEvent("app-boot/config-reload"), "the corrected reload");
    assert.equal(
      sidecar.matching(isNotification("tool/registered"))
        .some(frame => (frame.params as { tool: { name: string } }).tool.name === "fixture_extra"),
      true,
    );

    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("coalesces a burst of edits into one reload", async () => {
  const { work, profile } = copiedProfile();
  const sidecar = new Sidecar(profile);
  try {
    assert.equal((await sidecar.initialize({ watch: { stabilityMs: 120, debounceMs: 20 } })).error, undefined);
    const patchPath = join(profile, "cordis.patch.yml");
    const original = readFileSync(patchPath, "utf8");
    // Five writes inside one stabilization window; only the last one may apply.
    for (const edited of [
      `${original}# one\n`,
      `${original}# two\n`,
      `${original}# three\n`,
      `${original}# four\n`,
      `${original}${EXTRA_ROW}`,
    ]) {
      writeFileSync(patchPath, edited);
      await sidecar.settle(10);
    }
    await sidecar.next(isEvent("app-boot/config-reload"), "the coalesced reload");
    // Give a second, uncoalesced reload time to appear.
    await sidecar.settle(400);
    assert.equal(sidecar.matching(isEvent("app-boot/config-reload")).length, 1);
    assert.equal(sidecar.matching(isNotification("plugins/changed")).length, 1);
    const listed = await sidecar.call("tools/list");
    assert.equal(
      (listed.result as { tools: { name: string }[] }).tools.some(tool => tool.name === "fixture_extra"),
      true,
    );

    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("ignores a dependency-only manifest rewrite and reloads a changed bundle list", async () => {
  const { work, profile } = copiedProfile();
  const sidecar = new Sidecar(profile);
  try {
    assert.equal((await sidecar.initialize(FAST_WATCH)).error, undefined);
    const manifestPath = join(profile, "package.json");
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as {
      dependencies?: Record<string, string>;
      dsh: { profile: { bundles: string[] } };
    };
    manifest.dependencies = { added: "1.0.0" };
    writeFileSync(manifestPath, JSON.stringify(manifest));
    await sidecar.settle(400);
    assert.equal(sidecar.matching(isEvent("app-boot/config-reload")).length, 0, "a dependency edit is not a composition input");

    // An unchanged bundle list is still a no-op...
    manifest.dsh.profile.bundles = ["fixture-bundle"];
    writeFileSync(manifestPath, JSON.stringify(manifest));
    await sidecar.settle(400);
    assert.equal(sidecar.matching(isEvent("app-boot/config-reload")).length, 0);
    // ...and a changed one reloads.
    manifest.dsh.profile.bundles = ["fixture-bundle", "fixture-bundle"];
    writeFileSync(manifestPath, JSON.stringify(manifest));
    await sidecar.next(isEvent("app-boot/config-reload"), "the bundle-list reload");

    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("reports a changed plugin entry point as hmr/change", async () => {
  const { work, profile } = copiedProfile();
  const sidecar = new Sidecar(profile);
  try {
    assert.equal((await sidecar.initialize({ watch: { stabilityMs: 60, debounceMs: 20 } })).error, undefined);
    const entry = join(profile, "plugins", "basic", "index.js");
    writeFileSync(entry, `${readFileSync(entry, "utf8")}// edited by the hot-reload test\n`);
    const change = await sidecar.next(isEvent("hmr/change"), "the hmr/change event");
    const url = (change.params as { payload: string }).payload;
    assert.equal(url.startsWith("file:///"), true);
    assert.equal(url.endsWith("/plugins/basic/index.js"), true);
    // A module file is not a configuration path, so no reload ran.
    assert.equal(sidecar.matching(isEvent("app-boot/config-reload")).length, 0);

    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});

test("turns hot reload off on request", async () => {
  const { work, profile } = copiedProfile();
  const sidecar = new Sidecar(profile);
  try {
    const init = await sidecar.initialize({ watch: { enabled: false } });
    assert.equal(init.error, undefined);
    assert.equal((init.result as { capabilities: Record<string, boolean> }).capabilities["watch"], false);
    const status = await sidecar.call("status");
    assert.equal((status.result as { watching: boolean }).watching, false);
    const patchPath = join(profile, "cordis.patch.yml");
    writeFileSync(patchPath, `${readFileSync(patchPath, "utf8")}${EXTRA_ROW}`);
    await sidecar.settle(500);
    assert.equal(sidecar.matching(isEvent("app-boot/config-reload")).length, 0);

    // An explicit reload still applies the edit.
    const reloaded = await sidecar.call("plugins/reload");
    assert.equal(reloaded.error, undefined);
    assert.equal(
      (reloaded.result as { tools: { name: string }[] }).tools.some(tool => tool.name === "fixture_extra"),
      true,
    );

    await sidecar.call("shutdown");
    assert.equal(await sidecar.exited(), 0);
  } finally {
    sidecar.kill();
    rmSync(work, { recursive: true, force: true });
  }
});
