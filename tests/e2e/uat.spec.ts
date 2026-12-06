// Web UAT: install a plugin from the fixture registry, then use the running
// product (create a Session, run a real mock-model turn, read the history, and
// keep the settings and plugin inventory services healthy).
//
// The install -> invoke half of the lifecycle is exercised at the bridge level
// by `crates/dsh-plugin-bridge/tests/install_lifecycle.rs`, which calls the
// installed `fixture_bundle_hello` tool. This file proves the browser-facing
// product still boots, installs, and runs turns after that install.
import { expect, test } from './support/playwright.ts'
import { startHost, type Host } from './support/host.ts'
import { openStream, waitForFrame, streamedEvents } from './support/mux.ts'
import { rpcValue } from './support/rpc.ts'

const SESSION_ID = 'd7f3c1a2-9b44-4e02-8b61-2f5c4d7e9a10'
const MOCK_REPLY = 'Hello from mock.'

test.describe('web UAT', () => {
  let host: Host

  test.beforeAll(async () => {
    host = await startHost({ fixtureRegistry: true, turns: true })
  })

  test.afterAll(async () => {
    await host?.close()
  })

  test('installs a market plugin, then creates and runs a Session', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    expect(host.marketIndex).toBeTruthy()
    const indexUrl = host.marketIndex as string

    await rpcValue(page, 'pluginMarket/setIndexes', { urls: [indexUrl] })
    const search = (await rpcValue(page, 'pluginMarket/search', {
      url: indexUrl,
      query: { sort: { kind: 'index' }, offset: 0, limit: 10 },
    })) as {
      entries: {
        name: string
        versions: { version: string; install: { spec: string; registry?: string | null } }[]
      }[]
    }
    const entry = search.entries.find((candidate) => candidate.name === 'dsh-fixture-bundle')
    expect(entry).toBeTruthy()
    const target = entry?.versions.find((version) => version.version === '1.0.0')?.install
    expect(target?.spec).toBe('dsh-fixture-bundle@1.0.0')

    const installed = (await rpcValue(page, 'pluginManager/installBundle', {
      spec: target?.spec,
      options: { registry: target?.registry, enabled: true },
    })) as { application: string; target: string; version?: string | null }
    expect(installed.application).toBe('applied')
    expect(installed.target).toBe('dsh-fixture-bundle')
    expect(installed.version).toBe('1.0.0')

    // The installed plugin is live in the loader and its tool is registered.
    await expect
      .poll(async () => {
        const inventory = (await rpcValue(page, 'pluginInventory/list', {})) as {
          entries: { entryId: string; fiberPhase?: string | null }[]
        }
        return inventory.entries.some(
          (row) => row.entryId.includes('fixture-bundle-tool') && row.fiberPhase === 'active',
        )
      })
      .toBe(true)

    const created = (await rpcValue(page, 'session/create', {
      request: { cwd: host.home },
    })) as { sessionId: string }
    expect(created.sessionId).not.toBe('')

    const followPayload = { args: { request: { address: { kind: 'session', sessionId: created.sessionId } } } }
    await openStream(page, { streamId: 'uat-follow', endpoint: 'session/follow', payload: followPayload })
    await waitForFrame(page, 'uat-follow', '"type":"snapshot"')

    const accepted = await rpcValue(page, 'session/prompt', {
      request: {
        requestId: 'uat-prompt',
        sessionId: created.sessionId,
        mode: 'queue',
        content: [{ type: 'text', text: 'Say hello after the plugin install' }],
      },
    })
    expect(accepted).toEqual({ accepted: true })
    await waitForFrame(page, 'uat-follow', MOCK_REPLY)

    const events = await streamedEvents(page, 'uat-follow')
    expect(events.map((event) => event['type'])).toEqual(
      expect.arrayContaining(['user/message', 'assistant/message']),
    )

    const list = (await rpcValue(page, 'session/list', {})) as { items: { sessionId: string; blank: boolean }[] }
    expect(list.items.find((item) => item.sessionId === created.sessionId)?.blank).toBe(false)

    const settings = (await rpcValue(page, 'settings/describe', {})) as { namespaces: unknown[] }
    expect(Array.isArray(settings.namespaces)).toBe(true)
    expect(settings.namespaces.length).toBeGreaterThan(0)

    // The Model picker and account gate stay available after the plugin reload.
    const catalog = (await rpcValue(page, 'session/modelCatalog', {})) as { groups?: unknown[] }
    expect(Array.isArray(catalog.groups)).toBe(true)
  })
})
