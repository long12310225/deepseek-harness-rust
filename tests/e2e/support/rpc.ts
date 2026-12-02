// Browser-side Remote calls: the page posts the oracle's `client-request`
// envelope to `/api/<namespace>/<method>` on its own origin, so each call rides
// the launch-token cookie exactly like the client bundle does.
import type { Page } from '@playwright/test'

/** One carrier failure. */
export interface RpcError {
  code: string
  message: string
  details: unknown
}

/** One `server-response` body. */
export interface ServerResponse {
  type: string
  rpcId: string
  result: { ok: boolean; value?: unknown; error?: RpcError }
}

/** One call's outcome. */
export type RpcOutcome =
  | { ok: true; value: unknown }
  | { ok: false; error: RpcError }

let nextRpcId = 0

/**
 * Call one Remote endpoint from inside the page.
 * @param page - page already on the host origin.
 * @param endpoint - `<namespace>/<method>`.
 * @param args - the method's `args` object.
 * @returns the decoded response body.
 */
export async function callRpc(page: Page, endpoint: string, args: unknown): Promise<ServerResponse> {
  nextRpcId += 1
  const rpcId = `e2e-${String(nextRpcId)}`
  return page.evaluate(
    async ({ endpoint, args, rpcId }) => {
      const response = await fetch(`/api/${endpoint}`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({
          type: 'client-request',
          rpcId,
          method: endpoint,
          payload: { args },
        }),
      })
      return (await response.json()) as ServerResponse
    },
    { endpoint, args, rpcId },
  )
}

/**
 * Call one endpoint and require success.
 * @param page - page already on the host origin.
 * @param endpoint - `<namespace>/<method>`.
 * @param args - the method's `args` object.
 * @returns the business value.
 */
export async function rpcValue(page: Page, endpoint: string, args: unknown): Promise<unknown> {
  const body = await callRpc(page, endpoint, args)
  if (body.result.ok !== true) {
    throw new Error(`${endpoint} failed: ${JSON.stringify(body.result.error)}`)
  }
  return body.result.value
}

/**
 * Call one endpoint and require the failure.
 * @param page - page already on the host origin.
 * @param endpoint - `<namespace>/<method>`.
 * @param args - the method's `args` object.
 * @returns the carrier failure.
 */
export async function rpcFailure(page: Page, endpoint: string, args: unknown): Promise<RpcError> {
  const body = await callRpc(page, endpoint, args)
  if (body.result.ok !== false || body.result.error === undefined) {
    throw new Error(`${endpoint} unexpectedly succeeded: ${JSON.stringify(body.result.value)}`)
  }
  return body.result.error
}
