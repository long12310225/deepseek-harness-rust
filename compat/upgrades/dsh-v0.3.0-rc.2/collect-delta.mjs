#!/usr/bin/env node
// Generates the incremental dsh-v0.3.0-rc.2 delta inventory from the read-only
// oracle checkout. The hand-maintained status/evidence lives in ledger.json.
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = resolve(join(HERE, "..", "..", ".."));
const ORACLE = process.env.DSH_ORACLE_REPO ?? "/home/long/work/github/deepseek-harness";
const FROM = "841f76d3c51966375ebed9b25512ebce4ac02079";
const TO = "5cbf6b8d614020bb10f4c1343b0f26c61a40767f";

const git = (args) => {
  const result = spawnSync("git", ["-C", ORACLE, ...args], { encoding: "utf8" });
  if (result.status !== 0) throw new Error(result.stderr || `git ${args.join(" ")} failed`);
  return result.stdout;
};

const changed = git(["diff", "--name-only", `${FROM}..${TO}`, "--", "packages", "apps"])
  .split("\n")
  .filter(Boolean);

const packageCache = new Map();
const readManifest = (dir) => {
  const targetPath = join(ORACLE, dir, "package.json");
  if (existsSync(targetPath)) return JSON.parse(readFileSync(targetPath, "utf8"));
  const old = spawnSync("git", ["-C", ORACLE, "show", `${FROM}:${dir}/package.json`], {
    encoding: "utf8",
  });
  if (old.status === 0) return JSON.parse(old.stdout);
  return null;
};
const packageAt = (oracleRelative) => {
  let dir = dirname(oracleRelative);
  while (dir !== ".") {
    if (packageCache.has(dir)) return packageCache.get(dir);
    const manifest = readManifest(dir);
    if (manifest !== null) {
      const entry = { name: manifest.name ?? dir, path: dir };
      packageCache.set(dir, entry);
      return entry;
    }
    dir = dirname(dir);
  }
  return { name: "(root)", path: "." };
};

const rustMap = [
  [/dsh-llm-pi-ai|llm-pi-ai/, "crates/dsh-llm-openai + crates/dsh-llm"],
  [/dsh-llm-deepseek|llm-deepseek$/, "crates/dsh-llm-deepseek"],
  [/session-format|session-persistence|session-query|session-log|session$/, "crates/dsh-session + crates/dsh-session-query"],
  [/agent-loop|agent$|agent-testing/, "crates/dsh-agent-loop + crates/dsh-agent"],
  [/system-prompt|persona|time-context/, "crates/dsh-system-prompt"],
  [/^@deepseek-ai\/dsh-cli$|^@deepseek-ai\/dsh-(sdk-app|sdk-minimal|headless)$|^@deepseek-ai\/dsh-command-/, "crates/dsh-cli"],
  [/profile|app-boot|official-bundles|plugin-manager|plugin-market/, "crates/dsh-host + crates/dsh-plugin-*"],
  [/web-app|host-webserver|host-frontend|api\/remotes|api\/session-controller|api\/job-controller/, "crates/dsh-web + crates/dsh-host"],
  [/model-catalog|models/, "crates/dsh-model-catalog"],
  [/workspace|working-directory|worktree/, "crates/dsh-working-directory + crates/dsh-worktree + crates/dsh-host"],
  [/terminal/, "crates/dsh-terminal"],
  [/tool-bash|shell/, "crates/dsh-shell"],
  [/tool-fs|fs-local|fs-sandbox|fs-observation|fs-patch/, "crates/dsh-fs + crates/dsh-sandbox"],
  [/sandbox|bwrap/, "crates/dsh-sandbox + crates/dsh-permissions"],
  [/mcp/, "crates/dsh-mcp"],
  [/subagent|team/, "crates/dsh-subagent + crates/dsh-team"],
  [/goal|plan-mode/, "crates/dsh-goal + crates/dsh-plan"],
  [/compaction|spill/, "crates/dsh-compaction + crates/dsh-spill"],
  [/read-aloud|text-to-speech|speech-to-text/, "crates/dsh-read-aloud + crates/dsh-speech-to-text + crates/dsh-text-to-speech"],
  [/connector|feishu|wecom|dingtalk/, "crates/dsh-connector-* + crates/dsh-host"],
  [/forge/, "crates/dsh-forge*"],
  [/lsp/, "crates/dsh-lsp + crates/dsh-tool-lsp"],
  [/office|document/, "crates/dsh-office-kit + crates/dsh-tool-document"],
  [/plugin-market|plugin-detail/, "crates/dsh-plugin-market* + crates/dsh-plugin-detail"],
  [/schedule/, "crates/dsh-schedule"],
  [/settings/, "crates/dsh-settings"],
  [/credentials|account|authentication/, "crates/dsh-credentials + crates/dsh-account"],
  [/skill/, "crates/dsh-skill + crates/dsh-upstream-skills"],
  [/web-fetch|web-search|web-deepseek|tool-web/, "crates/dsh-web"],
  [/jobs|tool-jobs/, "crates/dsh-jobs"],
  [/ptc|workflow/, "crates/dsh-ptc"],
  [/browser-use|computer-use|cua/, "crates/dsh-browser (native CUA helpers out of scope)"],
  [/desktop/, "desktop/src-tauri + crates/dsh-desktop"],
];

const classify = (pkg, file) => {
  const base = file.slice(pkg.path.length + 1);
  if (/(^|\/)(tests?|snapshots?|fixtures)\//.test(base)) return "test-only";
  if (/\.(spec|test|e2e)\.[cm]?[jt]sx?$/.test(base)) return "test-only";
  if (/\.(md|i18n\.yaml)$/.test(base) || /(^|\/)locale\//.test(base)) return "metadata";
  if (base === "package.json" || base === "tsconfig.json" || /config\.[cm]?[jt]s$/.test(base)) return "metadata";
  if (/\.generated-|api-catalog\.ts$|slot-catalog\.ts$|cordis-catalog\.ts$/.test(base)) return "generated";
  if (/(^|\/)src\/client\//.test(base) || pkg.path.startsWith("packages/client/")) return "frontend";
  if (/(^|\/)src\//.test(base) || /\.(ts|tsx|mjs|cjs)$/.test(base)) return "source";
  return "other";
};

const packages = new Map();
for (const oraclePath of changed) {
  const pkg = packageAt(oraclePath);
  if (!packages.has(pkg.name)) {
    const frontendPackage =
      pkg.path.startsWith("packages/client/") ||
      pkg.name.includes("dsh-client") ||
      pkg.path.includes("/client-ui-") ||
      pkg.name.includes("client-ui-");
    let rustArea = null;
    if (!frontendPackage) {
      for (const [pattern, area] of rustMap) {
        if (pattern.test(`${pkg.name} ${pkg.path}`)) {
          rustArea = area;
          break;
        }
      }
    }
    let classification = "needs-review";
    if (frontendPackage) {
      classification = "frontend-vendored";
    } else if (/cua|computer-use/.test(`${pkg.name} ${pkg.path}`)) {
      classification = "out-of-scope-native-cua";
    } else if (pkg.path.startsWith("apps/")) {
      classification = "needs-review";
    } else if (rustArea !== null) {
      classification = "rust-area";
    }
    packages.set(pkg.name, {
      package: pkg.name,
      path: pkg.path,
      rustArea,
      classification,
      status: "open",
      changedFiles: 0,
      counts: { source: 0, frontend: 0, testOnly: 0, metadata: 0, generated: 0, other: 0 },
      hostFiles: [],
      clientFiles: [],
    });
  }
  const entry = packages.get(pkg.name);
  const kind = classify(pkg, oraclePath);
  entry.changedFiles += 1;
  entry.counts[kind === "test-only" ? "testOnly" : kind] += 1;
  if (kind === "source") entry.hostFiles.push(relative(pkg.path, oraclePath));
  if (kind === "frontend") entry.clientFiles.push(relative(pkg.path, oraclePath));
}

const list = [...packages.values()].sort((a, b) =>
  a.package < b.package ? -1 : a.package > b.package ? 1 : 0,
);
for (const entry of list) {
  entry.hostFiles.sort();
  entry.clientFiles.sort();
  const nativeCua = /cua|computer-use/.test(`${entry.package} ${entry.path}`);
  if (entry.counts.source === 0 && entry.counts.frontend === 0) {
    entry.classification = "metadata-or-test-only";
    entry.status = "skipped";
  } else if (nativeCua) {
    entry.classification = "out-of-scope-native-cua";
    entry.status = "skipped";
  } else if (entry.counts.source > 0 && entry.counts.frontend > 0) {
    entry.classification = "mixed-host-client";
    entry.status = "needs-review";
  } else if (entry.counts.source > 0) {
    entry.classification = entry.rustArea === null ? "needs-review" : "rust-area";
    entry.status = "open";
  } else {
    entry.classification = "frontend-vendored";
    entry.status = "verified-only";
  }
}

const inventory = {
  schema: "dsh-upstream-delta/1",
  upstreamFrom: { version: "0.2.3-alpha.3", commit: FROM },
  upstreamTo: { version: "0.3.0-rc.2", commit: TO },
  oraclePath: ORACLE,
  command: "node compat/upgrades/dsh-v0.3.0-rc.2/collect-delta.mjs",
  totals: {
    changedProductFiles: changed.length,
    packages: list.length,
    sourceFiles: list.reduce((sum, entry) => sum + entry.counts.source, 0),
    frontendFiles: list.reduce((sum, entry) => sum + entry.counts.frontend, 0),
    testFiles: list.reduce((sum, entry) => sum + entry.counts.testOnly, 0),
    metadataFiles: list.reduce((sum, entry) => sum + entry.counts.metadata, 0),
    generatedFiles: list.reduce((sum, entry) => sum + entry.counts.generated, 0),
  },
  packages: list,
};
writeFileSync(join(HERE, "delta.json"), `${JSON.stringify(inventory, null, 2)}\n`, "utf8");
console.log(
  `wrote delta.json: ${inventory.totals.changedProductFiles} changed files, ${list.length} packages, ${inventory.totals.sourceFiles} source files`,
);
