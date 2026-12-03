/** Bundle platform admission matches the oracle's Node-platform and WSL rules. */
import assert from "node:assert/strict";
import { test } from "node:test";
import { assertBundlePlatform, isWsl } from "./platform.js";
test("admits WSL independently of ordinary Linux and native Windows", () => {
    assert.equal(isWsl("linux", {}, "6.6.87.2-microsoft-standard-WSL2"), true);
    assert.equal(isWsl("linux", { WSL_DISTRO_NAME: "Ubuntu" }, "6.8.0-generic"), true);
    assert.equal(isWsl("linux", { WSL_INTEROP: "/run/WSL/1_interop" }, "6.8.0-generic"), true);
    assert.equal(isWsl("linux", { WSL_DISTRO_NAME: "", WSL_INTEROP: "" }, "6.8.0-generic"), false);
    assert.equal(isWsl("linux", {}, "6.8.0-generic"), false);
    assert.equal(isWsl("win32", { WSL_DISTRO_NAME: "Ubuntu" }, "microsoft"), false);
    assert.equal(isWsl("darwin", { WSL_INTEROP: "x" }, "Darwin"), false);
});
test("allows undeclared and explicit Hosts", () => {
    for (const platform of ["darwin", "win32", "linux"]) {
        assert.doesNotThrow(() => { assertBundlePlatform(undefined, platform); });
        assert.doesNotThrow(() => { assertBundlePlatform([platform], platform); });
        assert.doesNotThrow(() => { assertBundlePlatform(["darwin", "win32", "linux"], platform); });
    }
});
test("rejects a macOS-only bundle elsewhere with the oracle message", () => {
    for (const platform of ["win32", "linux"]) {
        assert.throws(() => { assertBundlePlatform(["darwin"], platform); }, new Error(`Bundle supports Host platforms darwin; the DSH Host is running ${platform}`));
    }
});
test("rejects malformed platform metadata", () => {
    for (const platforms of [null, true, "darwin", [], [1], [""], ["Darwin"], [" darwin"], ["macos"], ["darwin", "linxu"], ["darwin", false]]) {
        assert.throws(() => { assertBundlePlatform(platforms, "darwin"); }, /dsh\.bundle\.platforms/, String(platforms));
    }
});
import { declaresBundle } from "./manifest.js";
test("rejects selecting a bundle whose platforms exclude the Host", () => {
    const other = process.platform === "win32" ? "darwin" : "win32";
    assert.throws(() => declaresBundle({ dsh: { bundle: { platforms: [other], patch: "cordis.patch.yml" } } }), /Bundle supports Host platforms/);
    assert.throws(() => declaresBundle({ dsh: { bundle: { platforms: [], patch: "cordis.patch.yml" } } }), /dsh\.bundle\.platforms/);
});
//# sourceMappingURL=platform.test.js.map