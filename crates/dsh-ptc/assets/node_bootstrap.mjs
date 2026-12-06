// PTC Node evaluation bootstrap: one program per process, function-body form.
//
// The control channel is newline-delimited JSON on stdin/stdout, using the
// oracle's `birpc` frame syntax. Program output is captured by patching
// `process.stdout.write`/`process.stderr.write`, so it arrives as `log`
// notifications instead of racing the control frames down the same pipe.
// `ready` announces the wire revision; the host sends one `run` call and
// receives exactly one response for it.

import { stripTypeScriptTypes } from 'node:module'
import { inspect as nodeInspect } from 'node:util'

const maxMessageBytes = Number(process.argv[2])
const PROTOCOL_VERSION = 5

// Captured before patching: control frames must never look like program output.
const rawWrite = process.stdout.write.bind(process.stdout)

function send(frame) {
  rawWrite(`${JSON.stringify(frame)}\n`)
}

function notify(method, args) {
  send({ t: 'q', m: method, a: args })
}

function reply(id, result) {
  send({ t: 's', i: id, r: result })
}

function replyError(id, message) {
  send({ t: 's', i: id, e: { message } })
}

let evaluation = null
let finish = null
const pendingCalls = new Map()
const inspections = new WeakMap()
let nextCallId = 0

function close() {
  process.exit(1)
}

function failProtocol(message) {
  evaluation = null
  process.stderr.write = () => true
  process.exitCode = 1
  close()
}

function jsonStringBytes(text) {
  // JSON.stringify of the string is exactly what the ledger charges on the host.
  return Buffer.byteLength(JSON.stringify(text))
}

function log(text) {
  const current = evaluation
  if (current === null || !current.active || current.discarded) return
  const separator = current.entries > 0 ? 1 : 0
  const bytes = jsonStringBytes(text)
  if (current.bytes + bytes + separator > current.maxBytes) {
    current.discarded = true
    notify('outputLimit', [])
    return
  }
  current.bytes += bytes + separator
  current.entries += 1
  notify('log', [text])
}

function patchStream(stream) {
  stream.write = function patched(chunk, ...rest) {
    log(typeof chunk === 'string' ? chunk : String(chunk))
    const callback = rest.find((argument) => typeof argument === 'function')
    if (callback !== undefined) queueMicrotask(() => { callback(null) })
    return true
  }
}

patchStream(process.stdout)
patchStream(process.stderr)

function renderThrown(error) {
  try {
    if (error !== null && typeof error === 'object') {
      if (typeof error.stack === 'string' && error.stack.length > 0) return error.stack
      if (typeof error.message === 'string' && error.message.length > 0) return error.message
    }
    return String(error)
  } catch {
    return '[unrenderable thrown value]'
  }
}

function stripTypes(program) {
  const prefix = 'async function __dsh_program__() {\n'
  const suffix = '\n}'
  const original = process.emitWarning
  process.emitWarning = () => {}
  try {
    const stripped = stripTypeScriptTypes(prefix + program + suffix)
    return stripped.slice(prefix.length, stripped.length - suffix.length)
  } catch (error) {
    // Some Node builds compile out the TypeScript stripper. Plain JavaScript
    // programs still run there; a program that really needs stripping then
    // fails with the parser's syntax error instead of ERR_NO_TYPESCRIPT.
    if (error !== null && typeof error === 'object' && error.code === 'ERR_NO_TYPESCRIPT') {
      return program
    }
    throw error
  } finally {
    process.emitWarning = original
  }
}

function snapshotJson(value, path = 'value', seen = new Set()) {
  switch (typeof value) {
    case 'boolean':
    case 'string':
      return value
    case 'number':
      if (!Number.isFinite(value)) throw new Error(`${path}: non-finite numbers are not JSON data`)
      return value
    case 'bigint':
      throw new Error(`${path}: bigints are not JSON data`)
    case 'function':
      throw new Error(`${path}: functions are not JSON data`)
    case 'symbol':
      throw new Error(`${path}: symbols are not JSON data`)
    case 'undefined':
      throw new Error(`${path}: undefined is not JSON data`)
    default:
      break
  }
  if (value === null) return null
  if (seen.has(value)) throw new Error(`${path}: circular references are not JSON data`)
  seen.add(value)
  try {
    if (Array.isArray(value)) {
      const out = []
      for (let index = 0; index < value.length; index += 1) {
        if (!(index in value)) throw new Error(`${path}[${index}]: sparse arrays are not JSON data`)
        out.push(snapshotJson(value[index], `${path}[${index}]`, seen))
      }
      return out
    }
    const prototype = Object.getPrototypeOf(value)
    if (prototype !== null && Object.getPrototypeOf(prototype) !== null) {
      throw new Error(`${path}: only plain objects and arrays are JSON data`)
    }
    const out = Object.create(null)
    for (const key of Object.keys(value)) {
      Object.defineProperty(out, key, {
        value: snapshotJson(value[key], `${path}.${key}`, seen),
        enumerable: true,
        writable: true,
        configurable: true,
      })
    }
    return out
  } finally {
    seen.delete(value)
  }
}

function prepareCompletion(value, maxBytes) {
  if (value === undefined) return {}
  let snapshot
  try {
    snapshot = snapshotJson(value)
  } catch {
    return { error: { kind: 'invalid-output', message: 'program completion must be lossless JSON' } }
  }
  if (Buffer.byteLength(JSON.stringify(snapshot)) > maxBytes - 2) {
    return { error: { kind: 'output-limit', message: `completion value exceeded ${maxBytes} bytes` } }
  }
  return { value: snapshot }
}

function makeBindingErrorClass(descriptor) {
  return class BindingCallError extends Error {
    constructor(memberName, message) {
      super(message)
      Object.defineProperty(this, 'name', { value: descriptor.name, enumerable: true })
      Object.defineProperty(this, descriptor.memberNameProperty, {
        value: memberName,
        enumerable: true,
      })
    }
  }
}

function inspectValues(values) {
  const pending = []
  const flush = () => {
    if (pending.length === 0) return
    log(`${pending.join(' ')}\n`)
    pending.length = 0
  }
  for (const value of values) {
    if (evaluation !== null && evaluation.discarded) break
    const inspection = value !== null && typeof value === 'object' ? inspections.get(value) : undefined
    if (inspection !== undefined) {
      flush()
      log(inspection.endsWith('\n') ? inspection : `${inspection}\n`)
      continue
    }
    pending.push(typeof value === 'string'
      ? value
      : nodeInspect(value, { depth: null, maxArrayLength: null, maxStringLength: null }))
  }
  flush()
  if (values.length === 0) log('\n')
}

function callHost(method, args) {
  const id = String((nextCallId += 1))
  const promise = new Promise((resolve, reject) => {
    pendingCalls.set(id, { resolve, reject })
  })
  send({ t: 'q', i: id, m: method, a: args })
  return promise
}

function makeNamespace(declaration) {
  const namespace = Object.create(null)
  const errorClass = declaration.errorClass === undefined
    ? undefined
    : makeBindingErrorClass(declaration.errorClass)
  for (const name of declaration.names) {
    Object.defineProperty(namespace, name, {
      enumerable: true,
      value: async (args) => {
        try {
          let detached
          try {
            detached = snapshotJson(args)
          } catch {
            detached = undefined
          }
          if (detached === undefined) throw new Error('binding arguments must be lossless JSON')
          const resolution = await callHost('invoke', [declaration.global, name, detached])
          if (resolution === null || typeof resolution !== 'object' || Array.isArray(resolution)
            || !('value' in resolution)) {
            throw new Error('binding resolution must be lossless JSON')
          }
          const inspection = resolution.inspection
          if (inspection !== undefined && typeof inspection !== 'string') {
            throw new Error('binding resolution must be lossless JSON')
          }
          if (inspection !== undefined && resolution.value !== null
            && typeof resolution.value === 'object') {
            inspections.set(resolution.value, inspection)
          }
          return resolution.value
        } catch (error) {
          const message = error instanceof Error ? error.message : String(error)
          throw errorClass === undefined ? new Error(message) : new errorClass(name, message)
        }
      },
    })
  }
  return namespace
}

function makeProcessShim() {
  const shim = {
    argv: [],
    env: {},
    platform: process.platform,
    version: process.version,
    cwd: () => process.cwd(),
    chdir: (directory) => process.chdir(directory),
    exitCode: undefined,
  }
  return Object.freeze(shim)
}

async function evaluate(state, cwd, data) {
  process.chdir(cwd)
  const globals = [['inspect', (...values) => { inspectValues(values) }], ['process', makeProcessShim()]]
  for (const declaration of data.namespaces) {
    if (declaration.errorClass !== undefined) {
      globals.push([declaration.errorClass.name, makeBindingErrorClass(declaration.errorClass)])
    }
    globals.push([declaration.global, makeNamespace(declaration)])
  }
  let code
  try {
    code = stripTypes(data.code)
  } catch (error) {
    return state.finish({ error: { kind: 'exception', message: renderThrown(error) } })
  }
  let value
  try {
    const AsyncFunction = (async () => {}).constructor
    const body = `'use strict';\n${code}`
    const fn = new AsyncFunction(...globals.map(([name]) => name), body)
    value = await fn(...globals.map(([, resolved]) => resolved))
  } catch (error) {
    return state.finish({ error: { kind: 'exception', message: renderThrown(error) } })
  }
  if (state.revoked) return state.finish({})
  if (data.discardCompletion) return state.finish({})
  return state.finish(prepareCompletion(value, state.maxBytes))
}

function handleRun(id, args) {
  const cwd = args[0]
  const data = args[1]
  if (evaluation !== null && evaluation.active) {
    replyError(id, 'overlapping PTC evaluation')
    return
  }
  const state = {
    active: true,
    discarded: false,
    revoked: false,
    bytes: 2,
    entries: 0,
    maxBytes: data.maxOutputBytes,
    finish(result) {
      if (!state.active) return
      state.active = false
      if (finish !== null) {
        const settle = finish
        finish = null
        settle(result)
      }
    },
  }
  evaluation = state
  new Promise((resolve) => {
    finish = resolve
    void evaluate(state, cwd, data)
  }).then((result) => {
    evaluation = null
    reply(id, result)
  })
}

function handleFrame(frame) {
  if (frame === null || typeof frame !== 'object') {
    failProtocol('invalid control message')
    return
  }
  if (frame.t === 'q') {
    const args = Array.isArray(frame.a) ? frame.a : []
    switch (frame.m) {
      case 'run':
        handleRun(frame.i, args)
        return
      case 'revoke':
        if (evaluation !== null) {
          evaluation.revoked = true
          for (const [, pending] of pendingCalls) pending.reject(new Error('PTC evaluation canceled'))
          pendingCalls.clear()
        }
        return
      case 'discardOutput':
        if (evaluation !== null) evaluation.discarded = true
        return
      default:
        if (frame.i !== undefined) replyError(frame.i, `[birpc] function "${String(frame.m)}" not found`)
        return
    }
  }
  if (frame.t === 's') {
    const pending = pendingCalls.get(frame.i)
    if (pending === undefined) return
    pendingCalls.delete(frame.i)
    if (frame.e !== undefined) pending.reject(new Error(String(frame.e.message)))
    else pending.resolve(frame.r)
    return
  }
  // Unknown message kinds are ignored, as birpc ignores them.
}

process.on('uncaughtException', (error) => {
  if (evaluation !== null && evaluation.active) {
    evaluation.finish({ error: { kind: 'exception', message: renderThrown(error) } })
    return
  }
  process.exitCode = 1
})

process.on('unhandledRejection', (error) => {
  if (evaluation !== null && evaluation.active) {
    evaluation.finish({ error: { kind: 'exception', message: renderThrown(error) } })
    return
  }
  process.exitCode = 1
})

let buffer = ''
process.stdin.setEncoding('utf8')
process.stdin.on('data', (chunk) => {
  buffer += chunk
  for (;;) {
    const end = buffer.indexOf('\n')
    if (end === -1) break
    const line = buffer.slice(0, end)
    buffer = buffer.slice(end + 1)
    if (line.length === 0) continue
    if (line.length > maxMessageBytes) {
      failProtocol(`RPC message exceeds ${maxMessageBytes} bytes`)
      return
    }
    if (!line.startsWith('{')) {
      failProtocol('control message is not a JSON object')
      return
    }
    let frame
    try {
      frame = JSON.parse(line)
    } catch {
      failProtocol('invalid control message')
      return
    }
    handleFrame(frame)
  }
  if (buffer.length > maxMessageBytes) failProtocol(`RPC message exceeds ${maxMessageBytes} bytes`)
})
process.stdin.on('end', () => {
  process.exitCode = 0
})
process.stdin.resume()

notify('ready', [PROTOCOL_VERSION])
