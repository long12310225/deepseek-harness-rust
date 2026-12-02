// One-shot preparation for the whole run: prove the host launcher exists.
//
// The launcher is a workspace binary (`crates/dsh-e2e-host`), so the suite
// builds it on demand instead of assuming a previous cargo invocation.
import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { HOST_BIN, REPO_ROOT } from './host.ts'

export default function globalSetup(): void {
  if (process.env.DSH_E2E_BIN !== undefined) {
    if (!existsSync(process.env.DSH_E2E_BIN)) {
      throw new Error(`DSH_E2E_BIN does not exist: ${process.env.DSH_E2E_BIN}`)
    }
    return
  }
  if (existsSync(HOST_BIN)) return
  const build = spawnSync('cargo', ['build', '-p', 'dsh-e2e-host'], {
    cwd: REPO_ROOT,
    stdio: 'inherit',
    shell: false,
  })
  if (build.status !== 0) {
    throw new Error(
      `cannot build the host launcher (cargo build -p dsh-e2e-host exited ${String(build.status)})`,
    )
  }
  if (!existsSync(HOST_BIN)) {
    throw new Error(`cargo reported success but ${HOST_BIN} is missing (antivirus quarantine?)`)
  }
}
