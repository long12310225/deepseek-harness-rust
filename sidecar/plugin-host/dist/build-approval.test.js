import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { approveBuilds, blockedBuildNames, recordPendingBuilds } from "./build-approval.js";
function policy(dir) {
    return join(dir, "pnpm-workspace.yaml");
}
test("records and approves blocked build scripts", () => {
    const dir = mkdtempSync(join(tmpdir(), "dsh-build-approval-"));
    writeFileSync(policy(dir), "packages:\n  - .\n\nallowBuilds:\n  koffi: true\n");
    const output = "Ignored build scripts: @larksuite/cli@1.0.97, node-pty@1.0.0\n";
    assert.deepEqual(blockedBuildNames(output), ["@larksuite/cli@1.0.97", "node-pty@1.0.0"]);
    const pending = recordPendingBuilds(dir, output);
    assert.deepEqual(pending, ["@larksuite/cli@1.0.97", "node-pty@1.0.0"]);
    const recorded = readFileSync(policy(dir), "utf8");
    assert.match(recorded, /@larksuite\/cli@1\.0\.97["']?: set this to true or false/);
    assert.match(recorded, /node-pty@1\.0\.0["']?: set this to true or false/);
    approveBuilds(dir, pending);
    const approved = readFileSync(policy(dir), "utf8");
    assert.match(approved, /@larksuite\/cli@1\.0\.97["']?: true/);
    assert.match(approved, /node-pty@1\.0\.0["']?: true/);
    assert.doesNotMatch(approved, /set this to true or false/);
    assert.throws(() => approveBuilds(dir, ["not-pending"]), /stale/);
});
test("reads the git-hosted package pnpm refused to prepare", () => {
    const output = "ERR_PNPM_GIT_DEP_PREPARE_NOT_ALLOWED\nallowBuilds:\n  some-repo: true\n";
    assert.deepEqual(blockedBuildNames(output), ["some-repo"]);
});
//# sourceMappingURL=build-approval.test.js.map