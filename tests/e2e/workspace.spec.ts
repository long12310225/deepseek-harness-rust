// Workspace + Session creation against the real Rust web host.
//
// This is the host half of Choose Workspace → New Session: the client creates
// or resolves a Workspace over the picked directory, then creates a Session in
// it, which the host attaches after validating the Session cwd.
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, join } from 'node:path'

import { expect, test } from './support/playwright.ts'
import { startHost, type Host } from './support/host.ts'
import { rpcFailure, rpcValue } from './support/rpc.ts'

/** Remove a test directory, retrying while a freshly closed ConPTY releases it. */
async function removeDir(path: string): Promise<void> {
  for (let attempt = 0; ; attempt += 1) {
    try {
      await rm(path, { recursive: true, force: true })
      return
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code
      if ((code !== 'EBUSY' && code !== 'EPERM' && code !== 'ENOTEMPTY') || attempt >= 20) {
        throw error
      }
      await new Promise((resolve) => setTimeout(resolve, 100))
    }
  }
}

/** The terminal test's cwd stays held by ConPTY until the shared host exits. */
async function removeDirBestEffort(path: string): Promise<void> {
  try {
    await removeDir(path)
  } catch {
    // Left for the OS temp cleaner; the assertions already ran.
  }
}

interface WorkspaceView {
  workspaceId: string
  path: string
  title: string
  sessionIds: string[]
  createdAt: string
  updatedAt: string
}

interface CreateWorkspaceValue {
  workspace: WorkspaceView
  created: boolean
}

interface SessionSummary {
  sessionId: string
  cwd?: string
  blank: boolean
}

test.describe('workspace and session creation', () => {
  let host: Host
  let directory: string

  test.beforeAll(async () => {
    host = await startHost()
    directory = await mkdtemp(join(tmpdir(), 'dsh-workspace-'))
  })

  test.afterAll(async () => {
    await host?.close()
    if (directory !== undefined) await rm(directory, { recursive: true, force: true })
  })

  test('initializes the Documents workspace when it exists', async ({ page }) => {
    const documents = join(host.home, 'Documents')
    await mkdir(documents, { recursive: true })
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const first = (await rpcValue(page, 'workspace/initializeDefault', {})) as {
      workspace: WorkspaceView
    }
    expect(first.workspace.title).toBe('default-workspace')
    expect(first.workspace.path).toBe(await realpath(join(documents, 'deepseek-harness/default-workspace')))
    const again = (await rpcValue(page, 'workspace/initializeDefault', {})) as {
      workspace: WorkspaceView
    }
    expect(again.workspace.workspaceId).toBe(first.workspace.workspaceId)
  })

  test('creates a workspace, a session, and renames both', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })

    const first = (await rpcValue(page, 'workspace/create', {
      request: { path: directory },
    })) as CreateWorkspaceValue
    const canonical = await realpath(directory)
    expect(first.created).toBe(true)
    expect(first.workspace.path).toBe(canonical)
    expect(first.workspace.title).toBe(basename(canonical))
    expect(first.workspace.sessionIds).toEqual([])
    expect(first.workspace.createdAt).toMatch(/^\d{4}-\d{2}-\d{2}T/)

    const again = (await rpcValue(page, 'workspace/create', {
      request: { path: directory },
    })) as CreateWorkspaceValue
    expect(again.created).toBe(false)
    expect(again.workspace.workspaceId).toBe(first.workspace.workspaceId)

    const renamed = (await rpcValue(page, 'workspace/rename', {
      request: { workspaceId: first.workspace.workspaceId, title: 'Renamed workspace' },
    })) as { workspace: WorkspaceView }
    expect(renamed.workspace.title).toBe('Renamed workspace')

    const created = (await rpcValue(page, 'session/create', {
      request: { workspaceId: first.workspace.workspaceId },
    })) as { sessionId: string }
    expect(created.sessionId).not.toBe('')

    const list = (await rpcValue(page, 'session/list', {})) as { items: SessionSummary[] }
    const summary = list.items.find((item) => item.sessionId === created.sessionId)
    expect(summary).toBeDefined()
    expect(summary?.cwd).toBe(canonical)
    expect(summary?.blank).toBe(true)

    const titled = (await rpcValue(page, 'session/rename', {
      request: { sessionId: created.sessionId, title: '  Session\u001b[31m  One  ' },
    })) as { title: string; seq: number }
    expect(titled.title).toBe('Session One')
    expect(titled.seq).toBe(0)

    const projections = (await rpcValue(page, 'session/projections', {
      request: { sessionId: created.sessionId },
    })) as { kind: string; asOfSeq: number; values: { title?: string; workingDirectory?: string } }
    expect(projections.kind).toBe('sequenced')
    expect(projections.values.title).toBe('Session One')
    expect(projections.values.workingDirectory).toBe(canonical)

    const wait = (await rpcValue(page, 'session/wait', {
      request: { sessionId: created.sessionId },
    })) as { reason: string; state: { cursor: number } }
    expect(wait.reason).toBe('idle')
    expect(wait.state.cursor).toBe(0)

    const forked = (await rpcValue(page, 'session/fork', {
      request: { sessionId: created.sessionId },
    })) as { sessionId: string }
    expect(forked.sessionId).not.toBe(created.sessionId)
    const childProjections = (await rpcValue(page, 'session/projections', {
      request: { sessionId: forked.sessionId },
    })) as { values: { title?: string } }
    expect(childProjections.values.title).toBe('Session One')

    const archived = (await rpcValue(page, 'workspace/archiveSession', {
      request: { sessionId: created.sessionId },
    })) as { archivedSessionIds: string[] }
    expect(archived.archivedSessionIds).toContain(created.sessionId)

    const deleted = (await rpcValue(page, 'workspace/delete', {
      request: { workspaceId: first.workspace.workspaceId },
    })) as { deleted: boolean }
    expect(deleted.deleted).toBe(true)
  })

  test('lists, stats, and reads workspace files for a Session', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-files-'))
    try {
      await mkdir(join(root, 'src'))
      await writeFile(join(root, 'notes.txt'), 'alpha\nbeta\n')
      await writeFile(join(root, 'src/code.ts'), 'export const x = 1\n')
      await writeFile(join(root, 'bin.dat'), Buffer.from([0, 1, 2]))
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }
      const scope = session.sessionId
      const canonical = await realpath(root)

      const listing = (await rpcValue(page, 'workspaceFiles/list', {
        workspaceFileScopeId: scope,
        path: canonical,
      })) as {
        path: string
        entries: { name: string; type: string; size?: number }[]
        truncated: boolean
      }
      expect(listing.path).toBe('')
      expect(listing.entries.map((entry) => entry.name)).toEqual([
        'bin.dat',
        'notes.txt',
        'src',
      ])
      expect(listing.entries.find((entry) => entry.name === 'src')?.type).toBe('directory')
      expect(listing.entries.find((entry) => entry.name === 'notes.txt')?.size).toBe(11)
      expect(listing.truncated).toBe(false)

      const nested = (await rpcValue(page, 'workspaceFiles/list', {
        workspaceFileScopeId: scope,
        path: 'src',
      })) as { path: string; entries: { name: string }[] }
      expect(nested.path).toBe('src')
      expect(nested.entries.map((entry) => entry.name)).toEqual(['code.ts'])

      const stat = (await rpcValue(page, 'workspaceFiles/stat', {
        workspaceFileScopeId: scope,
        path: 'notes.txt',
      })) as { absolutePath: string; version: string; bytes: number }
      expect(stat.absolutePath).toBe(canonical + '/notes.txt')
      expect(stat.bytes).toBe(11)
      expect(stat.version).toContain(':')

      const page2 = (await rpcValue(page, 'workspaceFiles/read', {
        workspaceFileScopeId: scope,
        path: 'notes.txt',
        range: { offset: 2, limit: 1 },
      })) as { text: string; lines: number; offset: number; eof: boolean }
      expect(page2).toMatchObject({ text: 'beta', lines: 1, offset: 2, eof: true })

      const binary = await rpcFailure(page, 'workspaceFiles/read', {
        workspaceFileScopeId: scope,
        path: 'bin.dat',
      })
      expect(binary.code).toBe('workspace-file/not-text')

      const searched = (await rpcValue(page, 'workspaceFiles/search', {
        workspaceFileScopeId: scope,
        request: {
          query: 'notes',
          excludedPaths: [],
          includeHidden: false,
          respectGitignore: true,
        },
      })) as { matches: { path: string; type: string }[]; truncated: boolean; incomplete: boolean }
      expect(searched.matches).toEqual([{ path: 'notes.txt', type: 'file' }])
      expect(searched.truncated).toBe(false)
      expect(searched.incomplete).toBe(false)

      const pathSearch = (await rpcValue(page, 'workspaceFiles/search', {
        workspaceFileScopeId: scope,
        request: {
          query: 'src/',
          excludedPaths: [],
          includeHidden: false,
          respectGitignore: true,
        },
      })) as { matches: { path: string; type: string }[] }
      expect(pathSearch.matches).toEqual([
        { path: 'src', type: 'directory' },
        { path: 'src/code.ts', type: 'file' },
      ])

      const references = (await rpcValue(page, 'fileReferences/list', {
        agentId: scope,
        query: 'notes',
      })) as { path: string; kind: string }[]
      expect(references).toEqual([{ path: 'notes.txt', kind: 'file' }])

      const directoryRefs = (await rpcValue(page, 'fileReferences/list', {
        agentId: scope,
        query: 'src/',
      })) as { path: string; kind: string }[]
      expect(directoryRefs).toEqual([{ path: 'src/code.ts', kind: 'file' }])

      const rootRefs = (await rpcValue(page, 'fileReferences/list', {
        agentId: scope,
        query: '',
      })) as { path: string; kind: string }[]
      expect(rootRefs).toEqual([
        { path: 'src', kind: 'directory' },
        { path: 'bin.dat', kind: 'file' },
        { path: 'notes.txt', kind: 'file' },
      ])

      const excluded = (await rpcValue(page, 'workspaceFiles/search', {
        workspaceFileScopeId: scope,
        request: {
          query: 'code',
          excludedPaths: ['src'],
          includeHidden: false,
          respectGitignore: true,
        },
      })) as { matches: unknown[] }
      expect(excluded.matches).toEqual([])
    } finally {
      await removeDir(root)
    }
  })

  test('uploads a file and resolves its receipt in a prompt', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-upload-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }

      const upload = (await rpcValue(page, 'fileUploads/upload', {
        agentId: session.sessionId,
        request: {
          data: Buffer.from('hello').toString('base64'),
          name: '../notes.txt',
        },
      })) as {
        receiptId: string
        file: { attachmentId: string; name: string; bytes: number }
      }
      expect(upload.file.name).toBe('notes.txt')
      expect(upload.file.bytes).toBe(5)
      const object = join(host.home, 'attachments/objects', upload.file.attachmentId)
      expect(await readFile(object, 'utf8')).toBe('hello')

      const attachment = (await rpcValue(page, 'session/attachment', {
        request: {
          sessionId: session.sessionId,
          attachment: {
            attachmentId: upload.file.attachmentId,
            name: upload.file.name,
            bytes: upload.file.bytes,
          },
        },
      })) as { data: string; attachment: { attachmentId: string } }
      expect(attachment.data).toBe(Buffer.from('hello').toString('base64'))
      expect(attachment.attachment.attachmentId).toBe(upload.file.attachmentId)

      const prompted = (await rpcValue(page, 'session/prompt', {
        request: {
          sessionId: session.sessionId,
          requestId: 'req-upload-1',
          mode: 'queue',
          content: [{ type: 'file', receiptId: upload.receiptId }],
        },
      })) as { accepted: boolean }
      expect(prompted.accepted).toBe(true)
      const state = (await rpcValue(page, 'session/state', {
        request: { sessionId: session.sessionId },
      })) as { cursor: number }
      expect(state.cursor).toBe(0)

      const unknown = await rpcFailure(page, 'session/prompt', {
        request: {
          sessionId: session.sessionId,
          requestId: 'req-upload-2',
          mode: 'queue',
          content: [{ type: 'file', receiptId: 'missing-receipt' }],
        },
      })
      expect(unknown.code).toBe('session/attachment-invalid')
    } finally {
      await removeDir(root)
    }
  })

  test('reports no connector accounts and refuses subagent control', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const accounts = await page.evaluate(async () => {
      const state = { value: undefined as unknown, ws: undefined as WebSocket | undefined }
      ;(globalThis as unknown as { __dshConnectors: typeof state }).__dshConnectors = state
      const ws = new WebSocket(`ws://${location.host}/api/remote.mux`)
      state.ws = ws
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('connectors timeout')), 8000)
        ws.onerror = () => reject(new Error('connectors socket error'))
        ws.onopen = () => {
          ws.send(JSON.stringify({
            type: 'open',
            streamId: 'connectors-1',
            endpoint: 'connectorAccounts/watch',
            payload: { args: {} },
          }))
        }
        ws.onmessage = (event) => {
          const frame = JSON.parse(String(event.data)) as { type: string; value?: unknown }
          if (frame.type === 'item') {
            state.value = frame.value
            clearTimeout(timer)
            resolve()
          }
        }
      })
      return state.value
    })
    expect(accounts).toEqual({ accounts: [] })
    await page.evaluate(() => {
      const state = (globalThis as unknown as { __dshConnectors: { ws: WebSocket } }).__dshConnectors
      state.ws.send(JSON.stringify({ type: 'cancel', streamId: 'connectors-1' }))
      state.ws.close()
    })

    const start = await rpcFailure(page, 'connectorAccounts/start', {
      key: 'github',
      operation: 'oauth',
    })
    expect(start.code).toBe('gateway/bad-request')
    expect(start.details).toEqual({ key: 'github' })

    const prompt = await rpcFailure(page, 'subagents/prompt', { request: {} })
    expect(prompt.code).toBe('gateway/bad-request')

    expect(
      await rpcValue(page, 'userQuestions/answer', {
        agentId: 's-1',
        callId: 'c-1',
        answer: {},
      }),
    ).toBe(false)
    const office = await rpcFailure(page, 'officeKit/generation', {})
    expect(office.code).toBe('gateway/bad-request')
    const card = await rpcFailure(page, 'actionCards/act', {
      agentId: 's-1',
      cardId: 'card-1',
      verb: 'open',
    })
    expect(card.code).toBe('gateway/bad-request')
    expect(card.details).toEqual({ cardId: 'card-1' })
  })

  test('reports no dynamic Cordis runtime', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    expect(await rpcValue(page, 'dynamicCordisRunner/inventory', {})).toEqual([])
    expect(
      await rpcValue(page, 'dynamicCordisRunner/resolveRequestRun', {
        requestId: 'r-1',
        resolution: { ok: false },
      }),
    ).toEqual({ accepted: false })
    const invoked = (await rpcValue(page, 'dynamicCordisRunner/invoke', {
      pluginId: 'p-1',
      pluginRunId: 'run-1',
      method: 'ping',
      args: {},
    })) as { ok: boolean; code: string }
    expect(invoked.ok).toBe(false)
    expect(invoked.code).toBe('plugin-not-running')
    const stopped = (await rpcValue(page, 'dynamicCordisRunner/stopFromPanel', {
      agentId: 's-1',
      pluginId: 'p-1',
    })) as { ok: boolean; reason: string }
    expect(stopped.ok).toBe(false)
    expect(stopped.reason).toBe('plugin-missing')
    expect(
      await rpcValue(page, 'dynamicCordisRunner/syncInspectManifest', {
        providers: [],
      }),
    ).toBeNull()
    const code = await rpcFailure(page, 'dynamicCordisRunner/getClientCode', {
      agentId: 's-1',
      pluginId: 'p-1',
      pluginRunId: 'run-1',
    })
    expect(code.code).toBe('gateway/bad-request')
  })

  test('allocates and lists a Session terminal', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-terminal-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }
      const canonical = await realpath(root)

      const environment = (await rpcValue(page, 'terminal/environment', {
        agentId: session.sessionId,
      })) as { cwd: string; maxCols: number; scrollback: number }
      expect(environment.cwd).toBe(canonical)
      expect(environment.maxCols).toBe(500)
      expect(environment.scrollback).toBe(1000)

      const shells = (await rpcValue(page, 'terminal/shells', {
        agentId: session.sessionId,
      })) as { path: string; name: string }[]
      expect(shells[0]?.name).toBe('bash')

      expect(
        await rpcValue(page, 'terminal/list', { sessionId: session.sessionId }),
      ).toEqual([])

      const terminal = (await rpcValue(page, 'terminal/create', {
        agentId: session.sessionId,
        request: { id: 'term-1', cols: 80, rows: 24 },
      })) as { id: string; state: string; cols: number; rows: number; shell: { name: string } }
      expect(terminal.id).toBe('term-1')
      expect(terminal.state).toBe('running')
      expect(terminal.cols).toBe(80)
      expect(terminal.rows).toBe(24)
      expect(terminal.shell.name).toBe('bash')

      await rpcValue(page, 'terminal/rename', {
        agentId: session.sessionId,
        id: 'term-1',
        title: 'Build shell',
      })
      const listed = (await rpcValue(page, 'terminal/list', {
        sessionId: session.sessionId,
      })) as { id: string; title: string }[]
      expect(listed[0]?.id).toBe('term-1')
      expect(listed[0]?.title).toBe('Build shell')

      // ConPTY does not settle the attach write into executed output reliably
      // on Windows yet (the shell is created and closed above regardless).
      if (process.platform !== 'win32') {
      const attach = await page.evaluate(async ({ scope }) => {
        return await new Promise<unknown>((resolve, reject) => {
          const ws = new WebSocket(`ws://${location.host}/api/remote.mux`)
          const timer = setTimeout(() => reject(new Error('attach timeout')), 8000)
          let snapshotId: string | undefined
          let acked = false
          const output: string[] = []
          const executed = (): boolean => output.join('').includes('\u001b[31mred')
          const finish = (): void => {
            clearTimeout(timer)
            ws.close()
            resolve({ snapshot: snapshotId, ack: 1, raw: output.join('') })
          }
          ws.onerror = () => reject(new Error('attach socket error'))
          ws.onopen = () => {
            ws.send(JSON.stringify({
              type: 'open',
              streamId: 'attach-1',
              endpoint: 'terminal/attach',
              payload: { args: { agentId: scope, id: 'term-1' } },
            }))
          }
          ws.onmessage = (event) => {
            const frame = JSON.parse(String(event.data)) as {
              type: string
              streamId?: string
              value?: { type?: string; sequence?: number; info?: { id?: string } }
              error?: unknown
            }
            if (frame.type === 'error') {
              clearTimeout(timer)
              ws.close()
              reject(new Error(JSON.stringify(frame.error)))
              return
            }
            if (frame.type !== 'item' || frame.value?.type === undefined) return
            if (frame.value.type === 'snapshot') {
              snapshotId = frame.value.info?.id
              ws.send(JSON.stringify({
                type: 'item',
                streamId: 'attach-1',
                value: { type: 'write', sequence: 1, data: "printf '\\033[31mred\\033[0m\\n'\r" },
              }))
              return
            }
            if (frame.value.type === 'output') {
              output.push((frame.value as { data?: string }).data ?? '')
              if (acked && executed()) finish()
              return
            }
            if (frame.value.type === 'ack' && frame.value.sequence === 1) {
              acked = true
              if (executed()) finish()
            }
          }
        })
      }, { scope: session.sessionId })
      expect(attach).toMatchObject({ snapshot: 'term-1', ack: 1 })
      expect((attach as { raw: string }).raw).toContain('\u001b[31m')
      }

      await rpcValue(page, 'terminal/close', {
        agentId: session.sessionId,
        id: 'term-1',
      })
      expect(
        await rpcValue(page, 'terminal/list', { sessionId: session.sessionId }),
      ).toEqual([])
    } finally {
      await removeDirBestEffort(root)
    }
  })

  test('reports the signed-out account state', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const state = (await rpcValue(page, 'account/getState', {})) as {
      status: string
      attempt: unknown
    }
    expect(state.status).toBe('signed-out')
    expect(state.attempt).toBeNull()
    expect(await rpcValue(page, 'account/getProfile', {})).toBeNull()
    expect(await rpcValue(page, 'account/getBalance', {})).toBeNull()
    expect(await rpcValue(page, 'account/hasRunningAccountTasks', {})).toBe(false)
    expect(await rpcValue(page, 'account/reportNotificationEvent', {
      id: 'n-1',
      event: { kind: 'read' },
    })).toBe(false)
    const signIn = await rpcFailure(page, 'account/startSignIn', {})
    expect(signIn.code).toBe('gateway/arguments-invalid')
    const signedOut = (await rpcValue(page, 'account/signOut', {})) as { status: string }
    expect(signedOut.status).toBe('signed-out')

    const baseline = await page.evaluate(async () => {
      const state = { value: undefined as unknown, ws: undefined as WebSocket | undefined }
      ;(globalThis as unknown as { __dshAccount: typeof state }).__dshAccount = state
      const ws = new WebSocket(`ws://${location.host}/api/remote.mux`)
      state.ws = ws
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('account timeout')), 8000)
        ws.onerror = () => reject(new Error('account socket error'))
        ws.onopen = () => {
          ws.send(JSON.stringify({
            type: 'open',
            streamId: 'account-1',
            endpoint: 'account/watch',
            payload: { args: {} },
          }))
        }
        ws.onmessage = (event) => {
          const frame = JSON.parse(String(event.data)) as { type: string; value?: unknown }
          if (frame.type === 'item') {
            state.value = frame.value
            clearTimeout(timer)
            resolve()
          }
        }
      })
      return state.value
    })
    expect((baseline as { state: { status: string } }).state.status).toBe('signed-out')
    await page.evaluate(() => {
      const state = (globalThis as unknown as { __dshAccount: { ws: WebSocket } }).__dshAccount
      state.ws.send(JSON.stringify({ type: 'cancel', streamId: 'account-1' }))
      state.ws.close()
    })
  })

  test('manages host schedule tasks', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const limits = (await rpcValue(page, 'schedule/deliveryLimits', {})) as {
      newSessionIntervalSeconds: number
    }
    expect(limits.newSessionIntervalSeconds).toBeGreaterThan(0)

    const created = (await rpcValue(page, 'schedule/create', {
      request: {
        title: 'hourly check',
        prompt: 'run the checks',
        timing: { kind: 'every', every_seconds: 3600 },
        target: { kind: 'new' },
      },
    })) as { id: string; title: string; status: string }
    expect(created.title).toBe('hourly check')
    expect(created.status).toBe('active')

    const list = (await rpcValue(page, 'schedule/list', {
      request: { limit: 10 },
    })) as { items: { id: string }[]; total: number }
    expect(list.total).toBeGreaterThanOrEqual(1)
    expect(list.items.some((item) => item.id === created.id)).toBe(true)

    const view = (await rpcValue(page, 'schedule/view', {
      request: { id: created.id },
    })) as { prompt: string }
    expect(view.prompt).toBe('run the checks')

    const edited = (await rpcValue(page, 'schedule/edit', {
      request: { id: created.id, action: 'update', patch: { title: 'renamed' } },
    })) as { title: string }
    expect(edited.title).toBe('renamed')

    const history = (await rpcValue(page, 'schedule/history', {
      request: { id: created.id, limit: 10 },
    })) as { records: unknown[] }
    expect(Array.isArray(history.records)).toBe(true)

    const deleted = (await rpcValue(page, 'schedule/edit', {
      request: { id: created.id, action: 'delete' },
    })) as { deleted: boolean }
    expect(deleted.deleted).toBe(true)

    const missing = (await rpcValue(page, 'schedule/view', {
      request: { id: created.id },
    })) as { code: string }
    expect(missing.code).toBe('schedule_not_found')
  })

  test('runs the Session goal lifecycle', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-goals-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }

      expect(await rpcValue(page, 'goals/get', { agentId: session.sessionId })).toBeNull()
      const goal = (await rpcValue(page, 'goals/create', {
        agentId: session.sessionId,
        request: { objective: 'ship parity', maxGoalRounds: 4 },
      })) as { ref: { id: string; revision: number } }
      expect(goal.ref.revision).toBe(1)

      const view = (await rpcValue(page, 'goals/get', {
        agentId: session.sessionId,
      })) as { objective: string; phase: string; activation: string; maxGoalRounds: number }
      expect(view.objective).toBe('ship parity')
      expect(view.phase).toBe('active')
      expect(view.activation).toBe('armed')
      expect(view.maxGoalRounds).toBe(4)

      const paused = (await rpcValue(page, 'goals/pause', {
        agentId: session.sessionId,
        ref: goal.ref,
      })) as { phase: string; revision: number }
      expect(paused.phase).toBe('paused')
      expect(paused.revision).toBe(2)

      const resumed = (await rpcValue(page, 'goals/resume', {
        agentId: session.sessionId,
        ref: { id: goal.ref.id, revision: paused.revision },
      })) as { phase: string; revision: number }
      expect(resumed.phase).toBe('active')

      const completed = (await rpcValue(page, 'goals/complete', {
        agentId: session.sessionId,
        ref: { id: goal.ref.id, revision: resumed.revision },
      })) as { phase: string; revision: number }
      expect(completed.phase).toBe('complete')

      const cleared = (await rpcValue(page, 'goals/clear', {
        agentId: session.sessionId,
        ref: { id: goal.ref.id, revision: completed.revision },
      })) as { revision: number }
      expect(cleared.revision).toBe(completed.revision + 1)
      expect(await rpcValue(page, 'goals/get', { agentId: session.sessionId })).toBeNull()
    } finally {
      await removeDir(root)
    }
  })

  test('records session feedback, toggles Team mode, and reports no tool results', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-misc-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }

      const recorded = (await rpcValue(page, 'sessionFeedback/record', {
        request: { sessionId: session.sessionId, text: 'nice', category: 'other' },
      })) as { ok: boolean; value: { recorded: boolean } }
      expect(recorded.ok).toBe(true)
      expect(recorded.value.recorded).toBe(true)

      expect(
        await rpcValue(page, 'agentTeams/setEnabled', {
          agentId: session.sessionId,
          enabled: true,
        }),
      ).toBeNull()

      const access = await page.evaluate(async ({ scope }) => {
        const state = { value: undefined as unknown, ws: undefined as WebSocket | undefined }
        ;(globalThis as unknown as { __dshTools: typeof state }).__dshTools = state
        const ws = new WebSocket(`ws://${location.host}/api/remote.mux`)
        state.ws = ws
        await new Promise<void>((resolve, reject) => {
          const timer = setTimeout(() => reject(new Error('tool results timeout')), 8000)
          ws.onerror = () => reject(new Error('tool results socket error'))
          ws.onopen = () => {
            ws.send(JSON.stringify({
              type: 'open',
              streamId: 'tools-1',
              endpoint: 'toolResults/watch',
              payload: { args: { request: { sessionId: scope, seq: 1 } } },
            }))
          }
          ws.onmessage = (event) => {
            const frame = JSON.parse(String(event.data)) as { type: string; value?: unknown }
            if (frame.type === 'item') {
              state.value = frame.value
              clearTimeout(timer)
              resolve()
            }
          }
        })
        return state.value
      }, { scope: session.sessionId })
      expect(access).toEqual({ available: false })
      await page.evaluate(() => {
        const state = (globalThis as unknown as { __dshTools: { ws: WebSocket } }).__dshTools
        state.ws.send(JSON.stringify({ type: 'cancel', streamId: 'tools-1' }))
        state.ws.close()
      })
    } finally {
      await removeDir(root)
    }
  })

  test('lists Session reference candidates for the composer', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-references-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const agent = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }
      const other = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }
      await rpcValue(page, 'session/rename', {
        request: { sessionId: other.sessionId, title: 'Referenced session' },
      })

      const candidates = (await rpcValue(page, 'sessionReferenceResolver/candidates', {
        agentId: agent.sessionId,
      })) as {
        sessionId: string
        label: string
        sameWorkspace: boolean
        mention: string
      }[]
      const ids = candidates.map((candidate) => candidate.sessionId)
      expect(ids).not.toContain(agent.sessionId)
      const target = candidates.find((candidate) => candidate.sessionId === other.sessionId)
      expect(target?.label).toBe('Referenced session')
      expect(target?.sameWorkspace).toBe(true)
      expect(target?.mention.startsWith('@[Referenced session](dsh-session:')).toBe(true)

      const filtered = (await rpcValue(page, 'sessionReferenceResolver/candidates', {
        agentId: agent.sessionId,
        query: 'nope',
      })) as unknown[]
      expect(filtered).toEqual([])
    } finally {
      await removeDir(root)
    }
  })

  test('reports no managed MCP servers', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const servers = await page.evaluate(async () => {
      const state = { value: undefined as unknown, ws: undefined as WebSocket | undefined }
      ;(globalThis as unknown as { __dshMcp: typeof state }).__dshMcp = state
      const ws = new WebSocket(`ws://${location.host}/api/remote.mux`)
      state.ws = ws
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('mcp timeout')), 8000)
        ws.onerror = () => reject(new Error('mcp socket error'))
        ws.onopen = () => {
          ws.send(JSON.stringify({
            type: 'open',
            streamId: 'mcp-1',
            endpoint: 'mcpManager/watch',
            payload: { args: {} },
          }))
        }
        ws.onmessage = (event) => {
          const frame = JSON.parse(String(event.data)) as { type: string; value?: unknown }
          if (frame.type === 'item') {
            state.value = frame.value
            clearTimeout(timer)
            resolve()
          }
        }
      })
      return state.value
    })
    expect(servers).toEqual([])
    await page.evaluate(() => {
      const state = (globalThis as unknown as { __dshMcp: { ws: WebSocket } }).__dshMcp
      state.ws.send(JSON.stringify({ type: 'cancel', streamId: 'mcp-1' }))
      state.ws.close()
    })

    const probe = await rpcFailure(page, 'mcpManager/probe', { name: 'files' })
    expect(probe.code).toBe('gateway/bad-request')
    expect(probe.details).toEqual({ name: 'files' })
  })

  test('reports an empty background-job list', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const rows = await page.evaluate(async () => {
      const state = { value: undefined as unknown, ws: undefined as WebSocket | undefined }
      ;(globalThis as unknown as { __dshJobs: typeof state }).__dshJobs = state
      const ws = new WebSocket(`ws://${location.host}/api/remote.mux`)
      state.ws = ws
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('jobs timeout')), 8000)
        ws.onerror = () => reject(new Error('jobs socket error'))
        ws.onopen = () => {
          ws.send(JSON.stringify({
            type: 'open',
            streamId: 'jobs-1',
            endpoint: 'job/list',
            payload: { args: { request: { sessionId: 's-1' } } },
          }))
        }
        ws.onmessage = (event) => {
          const frame = JSON.parse(String(event.data)) as { type: string; value?: unknown }
          if (frame.type === 'item') {
            state.value = frame.value
            clearTimeout(timer)
            resolve()
          }
        }
      })
      return state.value
    })
    expect(rows).toEqual({ type: 'rows', jobs: [] })
    await page.evaluate(() => {
      const state = (globalThis as unknown as { __dshJobs: { ws: WebSocket } }).__dshJobs
      state.ws.send(JSON.stringify({ type: 'cancel', streamId: 'jobs-1' }))
      state.ws.close()
    })

    const kill = await rpcFailure(page, 'job/kill', {
      request: { sessionId: 's-1', jobId: 'j-1' },
    })
    expect(kill.code).toBe('job/not-found')
    expect(kill.details).toMatchObject({ jobId: 'j-1' })
  })

  test('streams the owner remote-access baseline', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const baseline = await page.evaluate(async () => {
      const state = { value: undefined as unknown, ws: undefined as WebSocket | undefined }
      ;(globalThis as unknown as { __dshAccess: typeof state }).__dshAccess = state
      const ws = new WebSocket(`ws://${location.host}/api/remote.mux`)
      state.ws = ws
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('access timeout')), 8000)
        ws.onerror = () => reject(new Error('access socket error'))
        ws.onopen = () => {
          ws.send(JSON.stringify({
            type: 'open',
            streamId: 'access-1',
            endpoint: 'remoteAccess/follow',
            payload: { args: {} },
          }))
        }
        ws.onmessage = (event) => {
          const frame = JSON.parse(String(event.data)) as { type: string; value?: unknown }
          if (frame.type === 'item') {
            state.value = frame.value
            clearTimeout(timer)
            resolve()
          }
        }
      })
      return state.value
    })
    expect(baseline).toEqual({ type: 'baseline', owner: true })
    await page.evaluate(() => {
      const state = (globalThis as unknown as { __dshAccess: { ws: WebSocket } }).__dshAccess
      state.ws.send(JSON.stringify({ type: 'cancel', streamId: 'access-1' }))
      state.ws.close()
    })
  })

  test('prepares and opens the settings document', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const opened = (await rpcValue(page, 'settings/openSettingsDocument', {})) as {
      opened: boolean
    }
    expect(opened.opened).toBe(true)
    const describe = (await rpcValue(page, 'settings/describe', {})) as {
      document: { present?: boolean } | null
    }
    expect(describe).toBeDefined()
  })

  test('lists agent presets and selects one before the first turn', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-presets-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const list = (await rpcValue(page, 'agentPresets/list', {})) as {
        presets: { id: string; isDefault: boolean }[]
      }
      expect(list.presets.map((preset) => preset.id)).toEqual([
        'standard',
        'chat',
        'ptc',
        'minimal',
        'cordis',
      ])
      expect(list.presets[0]?.isDefault).toBe(true)

      const read = (await rpcValue(page, 'agentPresets/read', {
        agentPreset: 'standard',
      })) as { agentPreset: string; content: string }
      expect(read.agentPreset).toBe('standard')
      expect(typeof read.content).toBe('string')

      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }
      const selected = await rpcValue(page, 'agentPresets/select', {
        agentId: session.sessionId,
        agentPreset: 'minimal',
      })
      expect(selected).toBe('minimal')
      const projections = (await rpcValue(page, 'session/projections', {
        request: { sessionId: session.sessionId },
      })) as { values: { agentPreset?: string } }
      expect(projections.values.agentPreset).toBe('minimal')

      const unknown = await rpcFailure(page, 'agentPresets/read', {
        agentPreset: 'nope',
      })
      expect(unknown.code).toBe('agent-preset/not-found')
    } finally {
      await removeDir(root)
    }
  })

  test('lists permission presets and switches a Session', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-permissions-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const catalog = (await rpcValue(page, 'permissionPresets/catalog', {})) as {
        options: { value: string }[]
        defaultPreset: string
      }
      expect(catalog.options.map((option) => option.value)).toEqual([
        'read-only',
        'workspace-write',
        'danger-full-access',
      ])
      expect(catalog.defaultPreset).toBe('workspace-write')

      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }
      const selected = (await rpcValue(page, 'permissionPresets/set', {
        request: { sessionId: session.sessionId, preset: 'read-only' },
      })) as { currentValue: string }
      expect(selected.currentValue).toBe('read-only')

      const unknown = await rpcFailure(page, 'permissionPresets/set', {
        request: { sessionId: session.sessionId, preset: 'nope' },
      })
      expect(unknown.code).toBe('gateway/bad-request')
    } finally {
      await removeDir(root)
    }
  })

  test('lists message feedback and rejects an unknown target', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-feedback-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }

      const listed = (await rpcValue(page, 'messageFeedback/list', {
        request: { sessionId: session.sessionId },
      })) as { ok: boolean; value: { items: unknown[] } }
      expect(listed.ok).toBe(true)
      expect(listed.value.items).toEqual([])

      const target = (await rpcValue(page, 'messageFeedback/put', {
        request: {
          sessionId: session.sessionId,
          messageId: 'missing-message',
          rating: 'positive',
          ifVersion: null,
        },
      })) as { ok: boolean; error: { code: string } }
      expect(target.ok).toBe(false)
      expect(target.error.code).toBe('target-not-found')

      const missing = (await rpcValue(page, 'messageFeedback/list', {
        request: { sessionId: 'missing-session' },
      })) as { ok: boolean; error: { code: string } }
      expect(missing.ok).toBe(false)
      expect(missing.error.code).toBe('session-not-found')
    } finally {
      await removeDir(root)
    }
  })

  test('marks Session reading status and streams the change', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-status-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }

      const baseline = await page.evaluate(async () => {
        const state = { frames: [] as unknown[], ws: undefined as WebSocket | undefined }
        ;(globalThis as unknown as { __dshStatus: typeof state }).__dshStatus = state
        const ws = new WebSocket(`ws://${location.host}/api/remote.mux`)
        state.ws = ws
        await new Promise<void>((resolve, reject) => {
          const timer = setTimeout(() => reject(new Error('status timeout')), 8000)
          ws.onerror = () => reject(new Error('status socket error'))
          ws.onopen = () => {
            ws.send(JSON.stringify({
              type: 'open',
              streamId: 'status-1',
              endpoint: 'sessionStatus/follow',
              payload: { args: {} },
            }))
          }
          ws.onmessage = (event) => {
            const frame = JSON.parse(String(event.data)) as { type: string; value?: { type?: string } }
            if (frame.type !== 'item' || frame.value === undefined) return
            state.frames.push(frame.value)
            if (frame.value.type === 'baseline') {
              clearTimeout(timer)
              resolve()
            }
          }
        })
        return state.frames[0]
      })
      expect(baseline).toMatchObject({ type: 'baseline' })

      await rpcValue(page, 'sessionStatus/mark', {
        sessionId: session.sessionId,
        action: { type: 'unread' },
      })
      const changed = await page.evaluate(async () => {
        const state = (globalThis as unknown as { __dshStatus: { frames: { type: string; state?: { sessionId?: string; manualUnread?: boolean } }[] } }).__dshStatus
        const deadline = Date.now() + 5000
        while (Date.now() < deadline) {
          const frame = state.frames.find((candidate) => candidate.type === 'changed')
          if (frame !== undefined) return frame
          await new Promise((done) => setTimeout(done, 50))
        }
        throw new Error('no status change')
      })
      expect(changed.state?.sessionId).toBe(session.sessionId)
      expect(changed.state?.manualUnread).toBe(true)

      await page.evaluate(() => {
        const state = (globalThis as unknown as { __dshStatus: { ws: WebSocket } }).__dshStatus
        state.ws.send(JSON.stringify({ type: 'cancel', streamId: 'status-1' }))
        state.ws.close()
      })
    } finally {
      await removeDir(root)
    }
  })

  test('reports analytics disabled and streams the policy', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    expect(await rpcValue(page, 'productAnalytics/enabled', {})).toBe(false)
    expect(
      await rpcValue(page, 'productAnalytics/report', {
        event: { eventName: 'context_compression', timestamp: 1, attributes: {} },
      }),
    ).toBeNull()

    const policy = await page.evaluate(async () => {
      const state = { value: undefined as unknown, ws: undefined as WebSocket | undefined }
      ;(globalThis as unknown as { __dshPolicy: typeof state }).__dshPolicy = state
      const ws = new WebSocket(`ws://${location.host}/api/remote.mux`)
      state.ws = ws
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('policy timeout')), 8000)
        ws.onerror = () => reject(new Error('policy socket error'))
        ws.onopen = () => {
          ws.send(JSON.stringify({
            type: 'open',
            streamId: 'policy-1',
            endpoint: 'productAnalytics/watchPolicy',
            payload: { args: {} },
          }))
        }
        ws.onmessage = (event) => {
          const frame = JSON.parse(String(event.data)) as { type: string; value?: unknown }
          if (frame.type === 'item') {
            state.value = frame.value
            clearTimeout(timer)
            resolve()
          }
        }
      })
      return state.value
    })
    expect(policy).toBe(false)
    await page.evaluate(() => {
      const state = (globalThis as unknown as { __dshPolicy: { ws: WebSocket } }).__dshPolicy
      state.ws.send(JSON.stringify({ type: 'cancel', streamId: 'policy-1' }))
      state.ws.close()
    })
  })

  test('selects a catalog model for a Session', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-model-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }
      const catalog = (await rpcValue(page, 'session/modelCatalog', {})) as {
        groups: { id: string; models: { id: string }[] }[]
      }
      const group = catalog.groups[0]
      const model = group.models[0]
      expect(group).toBeDefined()
      expect(model).toBeDefined()

      const selected = (await rpcValue(page, 'session/selectModel', {
        request: { sessionId: session.sessionId, provider: group.id, model: model.id },
      })) as { selected: { provider: string; model: string } }
      expect(selected.selected.provider).toBe(group.id)
      expect(selected.selected.model).toBe(model.id)

      expect(await rpcValue(page, 'session/initializeDefaultModel', {})).toBeUndefined()
      const unknown = await rpcFailure(page, 'session/selectModel', {
        request: { sessionId: session.sessionId, provider: 'nope', model: 'x' },
      })
      expect(unknown.code).toBe('session/provider-models-unavailable')
    } finally {
      await removeDir(root)
    }
  })

  test('lists Session skills from the project roots', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-skills-'))
    try {
      const skillDir = join(root, '.dsh/skills/demo')
      await mkdir(skillDir, { recursive: true })
      await writeFile(
        join(skillDir, 'SKILL.md'),
        '---\nname: demo\ndescription: A demo skill\n---\n\n# demo\n',
      )
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }
      const listed = (await rpcValue(page, 'skills/list', {
        request: { sessionId: session.sessionId },
      })) as { skills: { name: string; description: string; path: string }[] }
      const demo = listed.skills.find((skill) => skill.name === 'demo')
      expect(demo).toBeDefined()
      expect(demo?.description).toBe('A demo skill')
      expect(demo?.path).toContain('.dsh/skills/demo/SKILL.md')
      const unknown = await rpcFailure(page, 'skills/list', {
        request: { sessionId: 'missing-session' },
      })
      expect(unknown.code).toBe('session/not-found')
    } finally {
      await removeDir(root)
    }
  })

  test('lists model providers and refuses discovery', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })
    const providers = (await rpcValue(page, 'llm/listProviders', {})) as {
      id: string
      name: string
    }[]
    expect(providers.length).toBeGreaterThan(0)
    expect(providers[0]?.id).toBeTruthy()
    expect(providers[0]?.name).toBeTruthy()
    expect(await rpcValue(page, 'llm/listConfigurableProviders', {})).toEqual([])
    const web = (await rpcValue(page, 'web/listProviders', {})) as {
      search: unknown[]
      fetch: { id: string }[]
    }
    expect(web.search).toEqual([])
    expect(web.fetch[0]?.id).toBe('http')

    const rejected = await rpcFailure(page, 'llm/discoverModels', {
      settingsNs: 'llm-deepseek',
      request: { baseURL: 'https://example.com/v1' },
    })
    expect(rejected.code).toBe('llm/model-discovery-rejected')
    expect(rejected.details).toMatchObject({
      settingsNs: 'llm-deepseek',
      baseURL: 'https://example.com/v1',
    })
  })

  test('lists and dispatches slash commands', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-commands-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }

      const list = await rpcValue(page, 'commands/list', { agentId: session.sessionId })
      expect(list).toEqual([])

      const noop = await rpcValue(page, 'commands/execute', {
        agentId: session.sessionId,
        line: 'hello',
      })
      expect(noop).toBeNull()

      const unavailable = await rpcFailure(page, 'commands/execute', {
        agentId: session.sessionId,
        line: '/help',
      })
      expect(unavailable.code).toBe('gateway/invocation-unavailable')

      const unknown = await rpcFailure(page, 'commands/list', { agentId: 'missing-agent' })
      expect(unknown.code).toBe('session/not-found')
    } finally {
      await removeDir(root)
    }
  })

  test('reports Host path-open support and an empty application list', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-paths-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const canOpen = await rpcValue(page, 'session/canOpenWorkspacePath', {})
      expect(canOpen).toBe(true)
      const applications = await rpcValue(page, 'session/workspacePathApplications', {
        request: { path: root },
      })
      expect(applications).toEqual([])
      const missing = await rpcFailure(page, 'session/openWorkspacePath', {
        request: { path: join(root, 'missing.txt') },
      })
      expect(missing.code).toBe('gateway/bad-request')
    } finally {
      await removeDir(root)
    }
  })

  test('searches Session message content', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-search-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }
      await rpcValue(page, 'session/prompt', {
        request: {
          sessionId: session.sessionId,
          requestId: 'req-search-1',
          mode: 'queue',
          content: [{ type: 'text', text: 'the quick brown fox' }],
        },
      })
      const events = (await rpcValue(page, 'session/events', {
        request: {
          address: { kind: 'session', sessionId: session.sessionId },
        },
      })) as { records: unknown[]; cursor: number }
      expect(events.cursor).toBe(0)
      expect(events.records).toHaveLength(1)

      const found = (await rpcValue(page, 'session/search', {
        request: { query: 'brown' },
      })) as { items: { sessionId: string; snippet: string }[]; hasMore: boolean }
      expect(found.items[0]?.sessionId).toBe(session.sessionId)
      expect(found.items[0]?.snippet).toContain('brown')
      expect(found.hasMore).toBe(false)

      const blank = await rpcFailure(page, 'session/search', {
        request: { query: '   ' },
      })
      expect(blank.code).toBe('gateway/bad-request')
    } finally {
      await removeDir(root)
    }
  })

  test('streams Session projection changes over the mux', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-projections-'))
    try {
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }

      const ready = await page.evaluate(async ({ scope }) => {
        const state = { frames: [] as unknown[], ws: undefined as WebSocket | undefined }
        ;(globalThis as unknown as { __dshProjections: typeof state }).__dshProjections = state
        const ws = new WebSocket(`ws://${location.host}/api/remote.mux`)
        state.ws = ws
        await new Promise<void>((resolve, reject) => {
          const timer = setTimeout(() => reject(new Error('projection timeout')), 8000)
          ws.onerror = () => reject(new Error('projection socket error'))
          ws.onopen = () => {
            ws.send(JSON.stringify({
              type: 'open',
              streamId: 'projections-1',
              endpoint: 'session/observeProjections',
              payload: { args: { request: { sessionId: scope } } },
            }))
          }
          ws.onmessage = (event) => {
            const frame = JSON.parse(String(event.data)) as { type: string; value?: { type?: string } }
            if (frame.type !== 'item' || frame.value === undefined) return
            state.frames.push(frame.value)
            if (frame.value.type === 'ready') {
              clearTimeout(timer)
              resolve()
            }
          }
        })
        return state.frames[0]
      }, { scope: session.sessionId })
      expect(ready).toEqual({ type: 'ready' })

      await rpcValue(page, 'session/rename', {
        request: { sessionId: session.sessionId, title: 'Projected' },
      })

      const change = await page.evaluate(async () => {
        const state = (globalThis as unknown as { __dshProjections: { frames: { type: string; seq?: number; changes?: { key: string; val?: unknown }[] }[] } }).__dshProjections
        const deadline = Date.now() + 5000
        while (Date.now() < deadline) {
          const frame = state.frames.find((candidate) => candidate.type === 'projection')
          if (frame !== undefined) return frame
          await new Promise((done) => setTimeout(done, 50))
        }
        throw new Error('no projection frame')
      })
      expect(change.seq).toBe(0)
      expect(change.changes?.some((entry) => entry.key === 'title' && entry.val === 'Projected')).toBe(true)

      await page.evaluate(() => {
        const state = (globalThis as unknown as { __dshProjections: { ws: WebSocket } }).__dshProjections
        state.ws.send(JSON.stringify({ type: 'cancel', streamId: 'projections-1' }))
        state.ws.close()
      })
    } finally {
      await removeDir(root)
    }
  })

  test('streams workspace file changes over the mux', async ({ page }) => {
    const root = await mkdtemp(join(tmpdir(), 'dsh-watch-'))
    try {
      const file = join(root, 'watched.txt')
      await writeFile(file, 'a')
      await page.goto(host.entryUrl, { waitUntil: 'load' })
      const created = (await rpcValue(page, 'workspace/create', {
        request: { path: root },
      })) as CreateWorkspaceValue
      const session = (await rpcValue(page, 'session/create', {
        request: { workspaceId: created.workspace.workspaceId },
      })) as { sessionId: string }

      const ready = await page.evaluate(
        async ({ scope }) => {
          const state = { frames: [] as unknown[], ws: undefined as WebSocket | undefined }
          ;(globalThis as unknown as { __dshWatch: typeof state }).__dshWatch = state
          const ws = new WebSocket(`ws://${location.host}/api/remote.mux`)
          state.ws = ws
          await new Promise<void>((resolve, reject) => {
            const timer = setTimeout(() => reject(new Error('watch timeout')), 8000)
            ws.onerror = () => reject(new Error('watch socket error'))
            ws.onopen = () => {
              ws.send(JSON.stringify({
                type: 'open',
                streamId: 'watch-1',
                endpoint: 'workspaceFiles/changes',
                payload: { args: { workspaceFileScopeId: scope, path: 'watched.txt' } },
              }))
            }
            ws.onmessage = (event) => {
              const frame = JSON.parse(String(event.data)) as { type: string; value?: { kind?: string } }
              if (frame.type !== 'item' || frame.value === undefined) return
              state.frames.push(frame.value)
              if (frame.value.kind === 'ready') {
                clearTimeout(timer)
                resolve()
              }
            }
          })
          return state.frames[0]
        },
        { scope: session.sessionId },
      )
      expect(ready).toEqual({ kind: 'ready' })

      await writeFile(file, 'changed')
      const change = await page.evaluate(async () => {
        const state = (globalThis as unknown as { __dshWatch: { frames: { kind: string; change?: { version?: string } }[] } }).__dshWatch
        const deadline = Date.now() + 5000
        while (Date.now() < deadline) {
          const frame = state.frames.find(
            (candidate) => candidate.kind === 'change' && candidate.change?.version !== undefined,
          )
          if (frame !== undefined) return frame
          await new Promise((done) => setTimeout(done, 50))
        }
        throw new Error('no change frame')
      })
      expect(change).toMatchObject({ kind: 'change' })
      expect((change as { change?: { version?: string } }).change?.version).toBeTruthy()

      await rm(file, { force: true })
      const absent = await page.evaluate(async () => {
        const state = (globalThis as unknown as { __dshWatch: { frames: { kind: string; change?: { absent?: boolean } }[] } }).__dshWatch
        const deadline = Date.now() + 5000
        while (Date.now() < deadline) {
          const frame = state.frames.find(
            (candidate) => candidate.kind === 'change' && candidate.change?.absent === true,
          )
          if (frame !== undefined) return frame
          await new Promise((done) => setTimeout(done, 50))
        }
        throw new Error('no absence frame')
      })
      expect(absent).toMatchObject({ kind: 'change' })

      await page.evaluate(() => {
        const state = (globalThis as unknown as { __dshWatch: { ws: WebSocket } }).__dshWatch
        state.ws.send(JSON.stringify({ type: 'cancel', streamId: 'watch-1' }))
        state.ws.close()
      })
    } finally {
      await removeDir(root)
    }
  })

  test('maps workspace and session argument failures', async ({ page }) => {
    await page.goto(host.entryUrl, { waitUntil: 'load' })

    const relative = await rpcFailure(page, 'workspace/create', {
      request: { path: 'relative' },
    })
    expect(relative.code).toBe('workspace/invalid-path')
    expect(relative.details).toEqual({ path: 'relative' })

    const both = await rpcFailure(page, 'session/create', {
      request: { workspaceId: 'w', cwd: directory },
    })
    expect(both.code).toBe('gateway/bad-request')

    const missing = await rpcFailure(page, 'session/create', {
      request: { workspaceId: 'missing-workspace' },
    })
    expect(missing.code).toBe('workspace/not-found')
    expect(missing.details).toEqual({ workspaceId: 'missing-workspace' })

    const blank = await rpcFailure(page, 'workspace/rename', {
      request: { workspaceId: 'x', title: '   ' },
    })
    expect(blank.code).toBe('gateway/bad-request')

    const session = (await rpcValue(page, 'session/create', {
      request: { cwd: directory },
    })) as { sessionId: string }
    const queue = await rpcFailure(page, 'session/updateQueue', {
      request: {
        sessionId: session.sessionId,
        itemId: 'm-1',
        action: { kind: 'remove' },
      },
    })
    expect(queue.code).toBe('gateway/bad-request')
    expect(queue.details).toMatchObject({ itemId: 'm-1' })
  })
})
