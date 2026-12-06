import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { readProfileBundles } from "./profile.js";
/** Write one package manifest under a temp profile's node_modules. */
function packageAt(root, name, manifest) {
    const dir = join(root, "node_modules", name);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, "package.json"), `${JSON.stringify(manifest, null, 2)}\n`);
}
test("readProfileBundles mounts an installed required plugin dependency", () => {
    const root = mkdtempSync(join(tmpdir(), "dsh-profile-deps-"));
    try {
        writeFileSync(join(root, "package.json"), `${JSON.stringify({ name: "profile", dsh: { profile: { bundles: ["memory"] } } }, null, 2)}\n`);
        packageAt(root, "memory", {
            name: "memory",
            dsh: { bundle: { patch: "./cordis.patch.yml" }, pluginDependencies: ["collector", "absent"] },
        });
        packageAt(root, "collector", {
            name: "collector",
            dsh: { bundle: { patch: "./cordis.patch.yml" } },
        });
        assert.deepEqual(readProfileBundles(root), ["memory", "collector"]);
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});
test("readProfileBundles ignores a dependency that is not a mountable bundle", () => {
    const root = mkdtempSync(join(tmpdir(), "dsh-profile-deps-"));
    try {
        writeFileSync(join(root, "package.json"), `${JSON.stringify({ name: "profile", dsh: { profile: { bundles: ["memory"] } } }, null, 2)}\n`);
        packageAt(root, "memory", { name: "memory", dsh: { pluginDependencies: ["plain"] } });
        packageAt(root, "plain", { name: "plain" });
        assert.deepEqual(readProfileBundles(root), ["memory"]);
    }
    finally {
        rmSync(root, { recursive: true, force: true });
    }
});
//# sourceMappingURL=profile.test.js.map