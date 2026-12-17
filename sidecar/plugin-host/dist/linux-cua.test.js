import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { ensureLinuxCuaProfile } from "./linux-cua.js";
test("ensureLinuxCuaProfile installs, patches and enables the Linux CUA provider", { skip: process.platform !== "linux" }, () => {
    const root = mkdtempSync(join(tmpdir(), "dsh-linux-cua-"));
    try {
        writeFileSync(join(root, "package.json"), `${JSON.stringify({ name: "web", dsh: { profile: { bundles: ["@deepseek-ai/dsh-web-app", "dsh-windows-mcp"] } } })}\n`);
        const cuaDir = join(root, "node_modules", "@deepseek-ai", "dsh-cua", "lib");
        mkdirSync(cuaDir, { recursive: true });
        writeFileSync(join(cuaDir, "client.js"), "const PROVIDER_PLATFORMS=new Map([[`@deepseek-ai/dsh-cua-macos`,`macos`],[`@deepseek-ai/dsh-cua-windows`,`windows`]]);\n");
        writeFileSync(join(root, "cordis.patch.yml"), "- id: tools\n  disabled: true\n");
        ensureLinuxCuaProfile(root);
        ensureLinuxCuaProfile(root);
        const patch = readFileSync(join(root, "cordis.patch.yml"), "utf8");
        assert.equal(patch.match(/id: cua-linux/g)?.length, 1);
        assert.match(patch, /id: ui-cua/);
        assert.match(patch, /name: '@deepseek-ai\/dsh-cua-linux'/);
        const manifest = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
        assert.equal(manifest.dsh.profile.bundles.includes("dsh-windows-mcp"), false);
        const client = readFileSync(join(cuaDir, "client.js"), "utf8");
        assert.equal(client.match(/@deepseek-ai\/dsh-cua-linux/g)?.length, 1);
        const helper = join(root, "node_modules", "@deepseek-ai", "dsh-cua-linux", "native", "bin", "linux-x64", "dsh-cua-linux");
        assert.ok(readFileSync(helper).length > 1000);
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});
test("ensureLinuxCuaProfile ignores non-web profiles", () => {
    const root = mkdtempSync(join(tmpdir(), "dsh-linux-cua-skip-"));
    try {
        writeFileSync(join(root, "package.json"), `${JSON.stringify({ name: "headless", dsh: { profile: { bundles: ["@deepseek-ai/dsh-headless"] } } })}\n`);
        ensureLinuxCuaProfile(root);
        assert.throws(() => readFileSync(join(root, "cordis.patch.yml")));
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});
//# sourceMappingURL=linux-cua.test.js.map