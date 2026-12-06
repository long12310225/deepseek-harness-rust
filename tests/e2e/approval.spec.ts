// Approval round-trip over the host's forwarded-event channel.
//
// The oracle's approval prompt is a session-scoped `approval/request` waterfall:
// the host opens it, the UI answers with a decision, the caller resumes
// (`packages/client/ui-approval` + `API_REMOTE_FORWARDED_EVENTS`). This host
// composes the forwarded-event hub but no agent approval gate, so the suite
// drives the channel itself: the test writes a request file, the launcher
// publishes it as a waterfall frame, the browser answers through
// `$events/result`, and the launcher records the resolved decision. That is the
// transport the dialog sits on, with the same frames and the same fail-closed
// behaviour when no client is attached.
import { readFile, writeFile } from 'node:fs/promises'
import { homedir } from 'node:os'
import { join } from 'node:path'
import { test, expect } from './support/playwright.ts'
import { startHost, type Host } from './support/host.ts'
import { openStream, muxItems, waitForFrame, lastValueOfType } from './support/mux.ts'
import { rpcFailure, rpcValue } from './support/rpc.ts'

/** The forwarded event name the client's approval waterfall listens on. */
const APPROVAL_EVENT = 'approval/request'

/** File the launcher watches for one forwarded-event request. */
const REQUEST_FILE = 'approval-request.json'

/** File the launcher writes with the browser's answer. */
const RESULT_FILE = 'approval-result.json'

/** One published request. */
async function requestApproval(host: Host, agentId: string): Promise<void> {
  await writeFile(
    join(host.home, REQUEST_FILE),
    JSON.stringify({
      event: APPROVAL_EVENT,
      agentId,
      request: {
        sessionId: 'approval-session',
        callId: 'call-1',
        toolName: 'bash',
        reason: 'bash needs a decision',
      },
    }),
    'utf8',
  )
}

/** Wait for the launcher's result document. */
async function approvalResult(host: Host): Promise<Record<string, unknown>> {
  await expect.poll(async () => {
    try {
      const text = await readFile(join(host.home, RESULT_FILE), 'utf8')
      return text.length > 0
    } catch {
      return false
    }
  }, { timeout: 30_000 }).toBe(true)
  return JSON.parse(await readFile(join(host.home, RESULT_FILE), 'utf8')) as Record<string, unknown>
}

test.describe('approval channel', () => {
  let host: Host

  test.beforeAll(async () => {
    host = await startHost({ clientModules: false })
  })

  test.afterAll(async () => {
    await host?.close()
  })

  test('without a connected client the request fails closed as unavailable', async () => {
    // Runs first: no page has opened `$events` yet, so the hub has no generation
    // to ask and the caller sees the documented fail-closed outcome instead of a
    // hang.
    await requestApproval(host, 'agent-unattended')
    const result = await approvalResult(host)
    expect(result['unavailable']).toBe(true)
  })

  test('the forwarded-event stream announces a client generation', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    await openStream(page, { streamId: 'events', endpoint: '$events', payload: { args: {} } })
    await waitForFrame(page, 'events', '"type":"ready"')

    const ready = await lastValueOfType(page, 'events', 'ready')
    expect(typeof ready?.['clientId']).toBe('string')
    expect(ready?.['clientId']).toMatch(/^client-/)
    // The host publishes the account home it was launched under, exactly as the
    // oracle's `$events` ready frame does.
    expect((ready?.['host'] as Record<string, unknown>)?.['home']).toBe(homedir())
  })

  test('an approval request round-trips through the browser decision', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    await openStream(page, { streamId: 'events', endpoint: '$events', payload: { args: {} } })
    await waitForFrame(page, 'events', '"type":"ready"')
    const ready = await lastValueOfType(page, 'events', 'ready')
    const clientId = ready?.['clientId'] as string

    await requestApproval(host, 'agent-approval')
    await waitForFrame(page, 'events', `"event":"${APPROVAL_EVENT}"`)

    const waterfall = await lastValueOfType(page, 'events', 'waterfall')
    expect(waterfall?.['event']).toBe(APPROVAL_EVENT)
    expect(waterfall?.['agentId']).toBe('agent-approval')
    expect((waterfall?.['request'] as Record<string, unknown>)?.['toolName']).toBe('bash')
    const eventId = waterfall?.['eventId'] as string
    expect(eventId).toMatch(/^event-/)

    expect(await rpcValue(page, '$events/result', {
      clientId,
      eventId,
      outcome: { kind: 'result', value: { decision: 'allow' } },
    })).toBeNull()

    const result = await approvalResult(host)
    expect(result['eventId']).toBe(eventId)
    expect(result['outcome']).toEqual({ kind: 'result', value: { decision: 'allow' } })

    // The browser can also decline; the channel reports the rejection verbatim.
    await requestApproval(host, 'agent-approval')
    await expect
      .poll(async () => (await muxItems(page)).filter(
        (item) => item.value?.type === 'waterfall',
      ).length)
      .toBe(2)
    const second = (await muxItems(page))
      .filter((item) => item.value?.type === 'waterfall')
      .at(-1)?.value
    expect(await rpcValue(page, '$events/result', {
      clientId,
      eventId: second?.['eventId'],
      outcome: { kind: 'rejected', error: { code: 'APPROVAL_REJECTED', message: 'the user rejected tool "bash"' } },
    })).toBeNull()
    const rejected = await approvalResult(host)
    expect(rejected['outcome']).toEqual({
      kind: 'rejected',
      error: {
        code: 'APPROVAL_REJECTED',
        message: 'the user rejected tool "bash"',
        details: {},
      },
    })
  })

  test('creates and renames a Session', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const created = (await rpcValue(page, 'session/create', {})) as { sessionId: string }
    expect(created.sessionId).not.toBe('')

    const renamed = (await rpcValue(page, 'session/rename', {
      request: { sessionId: created.sessionId, title: 'y' },
    })) as { title: string; seq: number }
    expect(renamed).toEqual({ title: 'y', seq: 0 })

    const unknown = await rpcFailure(page, 'session/rename', {
      request: { sessionId: 'unknown-session', title: 'y' },
    })
    expect(unknown.code).toBe('session/conflict')
  })
})
