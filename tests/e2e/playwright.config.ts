// Playwright parity suite for the Rust web host serving the vendored client.
//
// The suite starts one host per test file through `support/host.ts` (the
// `dsh-e2e-host` launcher in `crates/dsh-e2e-host`) and drives the real browser
// against it. The mock LLM server is a shared webServer: every turn-bound host
// points its Messages client at it, exactly like the recorded app cases.
import { defineConfig } from './support/playwright.ts'

/** Port the mock Messages server listens on; one override drives both sides. */
const MOCK_LLM_PORT = Number(process.env.DSH_MOCK_LLM_PORT ?? 8000)

export default defineConfig({
  testDir: '.',
  testMatch: '**/*.spec.ts',
  // Playwright's failure artifacts stay under the already-ignored build tree.
  outputDir: '../../target/e2e/playwright-artifacts',
  timeout: 90_000,
  expect: { timeout: 15_000 },
  fullyParallel: false,
  workers: 1,
  retries: 0,
  forbidOnly: true,
  reporter: [['list']],
  globalSetup: './support/global-setup.ts',
  use: {
    browserName: 'chromium',
    viewport: { width: 1440, height: 960 },
    locale: 'en-US',
    timezoneId: 'Asia/Shanghai',
    trace: 'off',
    screenshot: 'off',
  },
  webServer: {
    command: `"${process.execPath}" ../../tools/mock-llm/serve.mjs`,
    port: MOCK_LLM_PORT,
    env: { ...process.env, DSH_MOCK_LLM_PORT: String(MOCK_LLM_PORT) },
    reuseExistingServer: true,
    timeout: 30_000,
    stdout: 'ignore',
    stderr: 'pipe',
  },
})
