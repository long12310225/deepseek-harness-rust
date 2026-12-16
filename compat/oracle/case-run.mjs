#!/usr/bin/env node
// Runs the command named by `DSH_CASE_BIN` (a JSON array: executable plus
// leading arguments) with this case's arguments, then re-emits its output with
// Node crash framing removed from stderr.
//
// Why: `rust-anything app record` captured the oracle's uncaught-exception
// output verbatim, so those cases assert `file:///…` source headers, stack
// frames with build-specific line numbers, and the `Node.js vX` trailer. None
// of that is product behavior, none of it can be reproduced by a Rust binary,
// and the paths are specific to the recording machine. Both the oracle (at
// record time) and the Rust build (at replay time) run through this same
// filter, so the comparison keeps the product-level diagnostic and drops the
// carrier's crash format.
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const spec = process.env.DSH_CASE_BIN;
if (spec === undefined || spec.trim() === "") {
  process.stderr.write("case-run: DSH_CASE_BIN must name the command to run (JSON array)\n");
  process.exit(2);
}
const [command, ...prefix] = JSON.parse(spec);

// Keep cases that rely on the default DSH_HOME independent from the host's
// real profile and session history. Explicit DSH_HOME values from inputs win.
let isolatedHome;
let env = process.env;
if (env.DSH_HOME === undefined || env.DSH_HOME === "") {
  isolatedHome = mkdtempSync(join(tmpdir(), "dsh-app-case-"));
  env = { ...env, DSH_HOME: isolatedHome };
}

const child = spawnSync(command, [...prefix, ...process.argv.slice(2)], {
  stdio: ["inherit", "pipe", "pipe"],
  env,
});

if (isolatedHome !== undefined) {
  rmSync(isolatedHome, { recursive: true, force: true });
}
process.stdout.write(child.stdout ?? Buffer.alloc(0));
process.stderr.write(filterStderr((child.stderr ?? Buffer.alloc(0)).toString("utf8")));
process.exit(child.status ?? 1);

/**
 * Drop Node's uncaught-exception framing and carrier line endings while keeping
 * the diagnostic text.
 * @param {string} text - the child's stderr.
 * @returns {string} the product-level stderr.
 */
function filterStderr(text) {
  const kept = [];
  for (const line of text.split(/\r?\n/)) {
    if (/^file:\/\//.test(line)) continue;
    if (/^\t/.test(line)) continue;
    if (/^\s*\^+\s*$/.test(line)) continue;
    if (/^\s+at\s/.test(line)) continue;
    if (/^Node\.js v/.test(line)) continue;
    kept.push(line);
  }
  while (kept.length > 0 && kept[0] === "") kept.shift();
  while (kept.length > 0 && kept[kept.length - 1] === "") kept.pop();
  return kept.length === 0 ? "" : `${kept.join("\n")}\n`;
}
