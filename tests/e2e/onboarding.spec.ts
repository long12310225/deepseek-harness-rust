// Onboarding and settings parity: the host serves the two RPC namespaces the
// first-run Models page reads, and the API-key gate opens and closes over the
// credential write the page performs.
//
// The oracle asserts the same state through the settings dialog's ARIA tree
// (`onboarding-native.e2e.ts`, `onboarding-usable-provider.e2e.ts`). That
// dialog belongs to the `@deepseek-ai/dsh-client-ui-settings` client module,
// which this host does not serve yet (see the boot case), so the assertions pin
// the namespace/schema and gate answers the dialog is built from.
import { test, expect } from './support/playwright.ts'
import { startHost, type Host } from './support/host.ts'
import { rpcValue } from './support/rpc.ts'

/** The reference the Models page reads and writes. */
const REFERENCE = 'DEEPSEEK_API_KEY'

/** The DeepSeek route's settings namespace. */
const SETTINGS_NS = 'llm-deepseek'

interface NamespaceView {
  ns: string
  writable?: boolean
  revision: number
  schema: { type?: string; dict?: Record<string, unknown> }
  value: unknown
}

test.describe('onboarding and settings', () => {
  let host: Host

  test.beforeAll(async () => {
    host = await startHost()
  })

  test.afterAll(async () => {
    await host?.close()
  })

  test('settings/describe serves the models namespace schema', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const describe = (await rpcValue(page, 'settings/describe', {})) as {
      writable: boolean
      hasDocument: boolean
      namespaces: NamespaceView[]
    }
    expect(describe.writable).toBe(true)
    expect(describe.hasDocument).toBe(true)

    const namespace = describe.namespaces.find((candidate) => candidate.ns === SETTINGS_NS)
    expect(namespace, 'the DeepSeek namespace is projected').toBeDefined()
    expect(namespace?.schema.type).toBe('object')
    // The projection is the provider's schemastery document, not JSON Schema:
    // object members live under `dict`.
    expect(Object.keys(namespace?.schema.dict ?? {}).sort()).toEqual(['apiKeyEnv', 'models'])
    expect(typeof namespace?.revision).toBe('number')
  })

  test('the API-key gate opens and closes over credentials/set and unset', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })

    const before = (await rpcValue(page, 'credentials/describe', { refs: [REFERENCE] })) as Record<string, Record<string, unknown>>
    expect(before[REFERENCE]).toMatchObject({ configured: false, writable: true })
    expect(before[REFERENCE]?.['masked']).toBeUndefined()

    expect(await rpcValue(page, 'credentials/set', { ref: REFERENCE, value: 'sk-playwright-parity' })).toBeNull()

    const after = (await rpcValue(page, 'credentials/describe', { refs: [REFERENCE] })) as Record<string, Record<string, unknown>>
    expect(after[REFERENCE]).toMatchObject({ configured: true, writable: true })
    const masked = after[REFERENCE]?.['masked'] as string
    expect(typeof masked).toBe('string')
    expect(masked).not.toBe('sk-playwright-parity')

    expect(await rpcValue(page, 'credentials/unset', { ref: REFERENCE })).toBeNull()
    const cleared = (await rpcValue(page, 'credentials/describe', { refs: [REFERENCE] })) as Record<string, Record<string, unknown>>
    expect(cleared[REFERENCE]).toMatchObject({ configured: false, writable: true })
  })

  test('settings/update writes the namespace the page edits', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const updated = (await rpcValue(page, 'settings/update', {
      ns: SETTINGS_NS,
      patch: { models: ['deepseek-chat', 'mock-model'] },
    })) as NamespaceView
    expect(updated.ns).toBe(SETTINGS_NS)
    expect(updated.revision).toBeGreaterThan(0)

    const describe = (await rpcValue(page, 'settings/describe', {})) as { namespaces: NamespaceView[] }
    const namespace = describe.namespaces.find((candidate) => candidate.ns === SETTINGS_NS)
    expect(JSON.stringify(namespace?.value)).toContain('mock-model')
  })

  test('session/modelCatalog serves the groups and default the model picker renders', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const catalog = (await rpcValue(page, 'session/modelCatalog', {})) as {
      default: { provider: string; model: string }
      routableProviders: string[]
      groups: { id: string; name: string; models: { provider: string; id: string; name: string }[] }[]
      failures: unknown[]
    }

    expect(catalog.failures).toEqual([])
    expect(catalog.groups.length).toBeGreaterThan(0)
    for (const group of catalog.groups) {
      expect(typeof group.id).toBe('string')
      expect(typeof group.name).toBe('string')
      expect(group.models.length).toBeGreaterThan(0)
    }
    expect(catalog.routableProviders).toContain(catalog.default.provider)
    // The picker offers the two DeepSeek models; the OpenAI-compatible
    // `deepseek` twin is not shipped (the oracle registers it only when a
    // settings section supplies providers).
    const offered = catalog.groups.flatMap((group) => group.models)
    expect(offered).toHaveLength(2)
    expect(catalog.default.model).toBe('deepseek-flash')
    expect(catalog.routableProviders).not.toContain('deepseek')
    const selected = catalog.groups
      .flatMap((group) => group.models)
      .find((model) => model.provider === catalog.default.provider && model.id === catalog.default.model)
    expect(selected, 'the default selection is one of the offered models').toBeDefined()
    expect(selected?.name).not.toBe('')
  })
})
