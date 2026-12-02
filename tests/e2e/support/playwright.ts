// The single place the suite reaches Playwright.
//
// Playwright is installed under `tools/playwright` (git-ignored `node_modules`)
// rather than a workspace dependency, so a spec cannot import the bare
// `@playwright/test` specifier: Node resolves from the importing file, and the
// repository root is not a Playwright install. This module re-exports the same
// package instance the runner loaded, by path.
export { test, expect, defineConfig } from '../../../tools/playwright/node_modules/@playwright/test/index.mjs'
