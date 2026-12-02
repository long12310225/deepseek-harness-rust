// Workflow guest: the hooks a workflow script calls, the child port, and the
// lossless-JSON materialization of its return value.
//
// This source is prepended to the workflow program the PTC runtime executes. It
// mirrors the oracle's `workflow-ptc` guest (runtime.ts + realm.ts + guest.ts):
// the script runs in its own VM context, hook misuse is fatal, an ordinary child
// failure or stage error becomes a per-item `null`, and progress is published in
// ordered batches before the terminal result.

class MaterializeError extends Error {
  constructor(path, reason) {
    super(`${path}: ${reason}`)
    this.name = 'MaterializeError'
  }
}

class WorkflowError extends Error {
  constructor(code, message) {
    super(message)
    this.name = 'WorkflowError'
    this.code = code
  }
}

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

function hasPlainPrototype(value) {
  const prototype = Object.getPrototypeOf(value)
  if (prototype === null) return true
  return Object.getPrototypeOf(prototype) === null
}

function materializeFromRealm(value, root = 'value') {
  if (value === undefined) return undefined
  try {
    return materializeValue(value, root, new Set())
  } catch (error) {
    if (error instanceof MaterializeError) throw error
    throw new MaterializeError(root, `reading the value threw: ${renderThrown(error)}`)
  }
}

function materializeValue(value, path, seen) {
  switch (typeof value) {
    case 'boolean':
    case 'string':
      return value
    case 'number':
      if (!Number.isFinite(value)) throw new MaterializeError(path, 'non-finite numbers are not JSON data')
      return value
    case 'bigint':
      throw new MaterializeError(path, 'bigints are not JSON data')
    case 'function':
      throw new MaterializeError(path, 'functions are not plain JSON data')
    case 'symbol':
      throw new MaterializeError(path, 'symbols are not plain JSON data')
    case 'undefined':
      throw new MaterializeError(path, 'undefined is not JSON data')
    default:
      break
  }
  if (value === null) return null
  if (seen.has(value)) throw new MaterializeError(path, 'circular references are not JSON data')
  seen.add(value)
  try {
    if (Array.isArray(value)) return materializeArray(value, path, seen)
    return materializeObject(value, path, seen)
  } finally {
    seen.delete(value)
  }
}

function materializeArray(value, path, seen) {
  const out = []
  for (let index = 0; index < value.length; index += 1) {
    if (!(index in value)) throw new MaterializeError(`${path}[${index}]`, 'sparse arrays are not JSON data')
    out.push(materializeValue(value[index], `${path}[${index}]`, seen))
  }
  for (const key of Object.keys(value)) {
    const index = Number(key)
    if (!Number.isInteger(index) || index < 0 || index >= value.length) {
      throw new MaterializeError(`${path}.${key}`, 'arrays with non-index properties are not JSON data')
    }
  }
  if (Object.getOwnPropertySymbols(value).length > 0) {
    throw new MaterializeError(path, 'symbol-keyed properties are not plain JSON data')
  }
  return out
}

function materializeObject(value, path, seen) {
  if (!hasPlainPrototype(value)) {
    throw new MaterializeError(path, 'only plain objects and arrays are JSON data (exotic prototype)')
  }
  if (Object.getOwnPropertySymbols(value).length > 0) {
    throw new MaterializeError(path, 'symbol-keyed properties are not plain JSON data')
  }
  const out = {}
  for (const key of Object.keys(value)) {
    Object.defineProperty(out, key, {
      value: materializeValue(value[key], `${path}.${key}`, seen),
      enumerable: true,
      writable: true,
      configurable: true,
    })
  }
  return out
}

const SCHEMA_TYPES = ['object', 'array', 'string', 'number', 'integer', 'boolean', 'null']
const CONSTRAINT_KEYWORDS = ['type', 'oneOf', 'properties', 'required', 'additionalProperties', 'items', 'enum', 'const']
const ANNOTATION_KEYWORDS = ['description', 'title', 'default', 'examples']
const ONE_OF_SIBLINGS = ['properties', 'required', 'additionalProperties', 'items', 'enum', 'const']

// The enforced JSON-Schema subset, mirroring dsh-tools' schema module.
function assertObjectJsonSchema(schema) {
  const violations = []
  checkSchema(schema, '$', 0, violations)
  if (violations.length > 0) return violations
  if (schema === null || typeof schema !== 'object' || schema.type !== 'object') {
    return ['$ must be an object schema']
  }
  return []
}

function checkSchema(node, path, depth, violations) {
  if (depth > 128) {
    violations.push(`${path} is nested too deeply`)
    return
  }
  if (node === null || typeof node !== 'object' || Array.isArray(node)) {
    violations.push(`${path} must be a schema object`)
    return
  }
  for (const key of Object.keys(node)) {
    if (!CONSTRAINT_KEYWORDS.includes(key) && !ANNOTATION_KEYWORDS.includes(key)) {
      violations.push(`${path}.${key} is not a supported keyword`)
    }
  }
  const kind = node.type
  if (kind !== undefined && (typeof kind !== 'string' || !SCHEMA_TYPES.includes(kind))) {
    violations.push(`${path}.type must be one of ${SCHEMA_TYPES.join(', ')}`)
  }
  if (node.oneOf !== undefined) {
    if (!Array.isArray(node.oneOf)) {
      violations.push(`${path}.oneOf must be an array`)
      return
    }
    if (node.oneOf.length < 2) violations.push(`${path}.oneOf requires at least two branches`)
    for (const sibling of ONE_OF_SIBLINGS) {
      if (Object.hasOwn(node, sibling)) violations.push(`${path}.${sibling} is not supported beside oneOf`)
    }
    node.oneOf.forEach((branch, index) => checkSchema(branch, `${path}.oneOf[${index}]`, depth + 1, violations))
  }
  if (node.properties !== undefined) {
    if (kind !== 'object') violations.push(`${path}.properties is only supported on object schemas`)
    if (node.properties === null || typeof node.properties !== 'object' || Array.isArray(node.properties)) {
      violations.push(`${path}.properties must be an object`)
      return
    }
    for (const [name, property] of Object.entries(node.properties)) {
      checkSchema(property, `${path}.properties.${name}`, depth + 1, violations)
    }
    if (node.required !== undefined) {
      if (!Array.isArray(node.required)) {
        violations.push(`${path}.required must be an array of strings`)
      } else {
        for (const name of node.required) {
          if (typeof name !== 'string') violations.push(`${path}.required members must be strings`)
          else if (!Object.hasOwn(node.properties, name)) violations.push(`${path}.required names "${name}" which is not in properties`)
        }
      }
    }
  }
  if (node.required !== undefined && node.properties === undefined) violations.push(`${path}.required requires properties`)
  if (node.additionalProperties !== undefined) {
    if (typeof node.additionalProperties !== 'boolean') violations.push(`${path}.additionalProperties must be a boolean`)
    if (kind !== 'object') violations.push(`${path}.additionalProperties is only supported on object schemas`)
  }
  if (node.items !== undefined) {
    if (kind !== 'array') violations.push(`${path}.items is only supported on array schemas`)
    checkSchema(node.items, `${path}.items`, depth + 1, violations)
  }
  if (node.enum !== undefined) {
    if (kind === 'object' || kind === 'array') violations.push(`${path}.enum requires a scalar type`)
    if (!Array.isArray(node.enum)) violations.push(`${path}.enum must be an array`)
    else {
      node.enum.forEach((value, index) => {
        if (value !== null && typeof value === 'object') violations.push(`${path}.enum[${index}] must be a scalar`)
      })
    }
  }
  if (node.const !== undefined) {
    if (kind === 'object' || kind === 'array') violations.push(`${path}.const requires a scalar type`)
    if (node.const !== null && typeof node.const === 'object') violations.push(`${path}.const must be a scalar`)
  }
}

const SUPPORTED_AGENT_OPTIONS = ['label', 'phase', 'schema', 'provider', 'model']
const DEFERRED_AGENT_OPTIONS = ['effort', 'isolation', 'agentType']

function defaultLabel(prompt) {
  const newline = prompt.indexOf('\n')
  const line = newline === -1 ? prompt : prompt.slice(0, newline)
  return line.length <= 48 ? line : `${line.slice(0, 47)}…`
}

class WorkflowExecution {
  constructor(vm, meta, body, args, limits, observer, children) {
    this.vm = vm
    this.meta = meta
    this.body = body
    this.limits = limits
    this.observer = observer
    this.children = children
    this.started = 0
    this.activeSlots = 0
    this.slotWaiters = []
    this.currentPhase = undefined
    this.context = vm.createContext({}, { name: `workflow:${meta.name}` })
    const hooks = {
      agent: (prompt, opts) => this.contain(this.agent(prompt, opts)),
      parallel: (thunks) => this.contain(this.parallel(thunks)),
      pipeline: (items, ...stages) => this.contain(this.pipeline(items, stages)),
      phase: (title) => { this.phase(title) },
      log: (message) => { this.log(message) },
      args,
    }
    for (const [key, value] of Object.entries(hooks)) {
      this.context[key] = typeof value === 'function' ? Object.freeze(value) : value
    }
  }

  compile() {
    try {
      return new this.vm.Script(`(async () => {\n${this.body}\n})()`, {
        filename: `workflow:${this.meta.name}`,
        lineOffset: -1,
      })
    } catch (error) {
      throw new WorkflowError('SCRIPT_PARSE', `workflow script does not parse: ${String(error)}`)
    }
  }

  async drive() {
    try {
      const compiled = this.compile()
      const scriptPromise = compiled.runInContext(this.context, { timeout: this.limits.syncTimeoutMs })
      const raw = await this.contain(Promise.resolve(scriptPromise))
      const value = raw === undefined ? null : this.materializeResult(raw)
      return { value, stopReason: 'completed', agentsStarted: this.started }
    } catch (error) {
      return {
        value: null,
        stopReason: 'error',
        error: renderThrown(error),
        ...(error instanceof WorkflowError ? { errorCode: error.code } : {}),
        agentsStarted: this.started,
      }
    }
  }

  contain(promise) {
    promise.catch(() => {})
    return promise
  }

  materializeResult(raw) {
    try {
      return materializeFromRealm(raw, 'workflow result')
    } catch (error) {
      if (!(error instanceof MaterializeError)) throw error
      throw new WorkflowError(
        'RESULT_UNSERIALIZABLE',
        `the workflow's return value is not plain JSON data — ${error.message}. Return only JSON-serializable objects/arrays/scalars.`,
      )
    }
  }

  acquireSlot() {
    if (this.activeSlots < this.limits.maxConcurrentAgents) {
      this.activeSlots += 1
      return Promise.resolve()
    }
    return new Promise((resolve) => {
      this.slotWaiters.push(() => {
        this.activeSlots += 1
        resolve()
      })
    })
  }

  releaseSlot() {
    this.activeSlots -= 1
    const next = this.slotWaiters.shift()
    if (next !== undefined) next()
  }

  async agent(rawPrompt, rawOpts) {
    if (typeof rawPrompt !== 'string' || rawPrompt.length === 0) {
      throw new WorkflowError('INVALID_ARGUMENT', 'agent() requires a non-empty prompt string')
    }
    const opts = this.readAgentOptions(rawOpts)
    if (this.started >= this.limits.maxTotalAgents) {
      throw new WorkflowError(
        'AGENT_CAP',
        `this run reached its total agent cap (${this.limits.maxTotalAgents}) — a runaway-loop backstop; raise the applicable maxTotalAgents limit if the scale is intentional`,
      )
    }
    this.started += 1
    const seq = this.started
    const label = opts.label ?? defaultLabel(rawPrompt)
    const phase = opts.phase ?? this.currentPhase
    await this.acquireSlot()
    try {
      let run
      try {
        run = await this.children.startAgent({
          prompt: rawPrompt,
          ...(opts.schema !== undefined ? { schema: opts.schema } : {}),
          ...(opts.provider !== undefined ? { provider: opts.provider } : {}),
          ...(opts.model !== undefined ? { model: opts.model } : {}),
        })
      } catch (error) {
        throw new WorkflowError('AGENT_START', `agent() could not start a child: ${renderThrown(error)}`)
      }
      const info = { seq, label, ...(phase !== undefined ? { phase } : {}), childId: run.id }
      this.observer.agentStart(info)
      try {
        let result
        try {
          result = await run.result
        } catch (error) {
          this.observer.agentEnd({ ...info, outcome: 'failed' })
          throw new WorkflowError('AGENT_RESULT', `child agent run failed: ${renderThrown(error)}`)
        }
        if (result.stopReason === 'completed') {
          if (opts.schema !== undefined) {
            if (result.structured === undefined) {
              this.observer.agentEnd({ ...info, outcome: 'failed' })
              return null
            }
            this.observer.agentEnd({ ...info, outcome: 'completed' })
            return result.structured
          }
          this.observer.agentEnd({ ...info, outcome: 'completed' })
          return this.extractText(result.output)
        }
        this.observer.agentEnd({ ...info, outcome: 'failed' })
        return null
      } finally {
        await run.dispose()
      }
    } finally {
      this.releaseSlot()
    }
  }

  extractText(output) {
    const parts = []
    for (const block of Array.isArray(output) ? output : []) {
      if (block !== null && typeof block === 'object' && block.type === 'text'
        && typeof block.text === 'string') {
        parts.push(block.text)
      }
    }
    return parts.join('\n')
  }

  readAgentOptions(rawOpts) {
    if (rawOpts === undefined) return {}
    let opts
    try {
      opts = materializeFromRealm(rawOpts, 'agent() options')
    } catch (error) {
      if (!(error instanceof MaterializeError)) throw error
      throw new WorkflowError('INVALID_ARGUMENT', `agent() options must be plain JSON data — ${error.message}`)
    }
    if (opts === null || typeof opts !== 'object' || Array.isArray(opts)) {
      throw new WorkflowError('INVALID_ARGUMENT', 'agent() options must be an object')
    }
    for (const key of Object.keys(opts)) {
      if (SUPPORTED_AGENT_OPTIONS.includes(key)) continue
      if (DEFERRED_AGENT_OPTIONS.includes(key)) {
        throw new WorkflowError(
          'UNSUPPORTED_OPTION',
          `agent() option "${key}" is deferred and not supported by this engine (supported: label, phase, schema, provider, model)`,
        )
      }
      throw new WorkflowError(
        'UNSUPPORTED_OPTION',
        `agent() option "${key}" is not recognized (supported: label, phase, schema, provider, model)`,
      )
    }
    for (const key of ['label', 'phase', 'provider', 'model']) {
      if (opts[key] !== undefined && typeof opts[key] !== 'string') {
        throw new WorkflowError('INVALID_ARGUMENT', `agent() option "${key}" must be a string`)
      }
    }
    let schema
    if (opts.schema !== undefined) {
      const violations = assertObjectJsonSchema(opts.schema)
      if (violations.length > 0) {
        throw new WorkflowError(
          'UNSUPPORTED_SCHEMA',
          `agent() schema is outside the supported subset — ${violations.join('; ')}`,
        )
      }
      schema = opts.schema
    }
    return {
      ...(opts.label !== undefined ? { label: opts.label } : {}),
      ...(opts.phase !== undefined ? { phase: opts.phase } : {}),
      ...(opts.provider !== undefined ? { provider: opts.provider } : {}),
      ...(opts.model !== undefined ? { model: opts.model } : {}),
      ...(schema !== undefined ? { schema } : {}),
    }
  }

  async parallel(rawThunks) {
    if (!Array.isArray(rawThunks)) {
      throw new WorkflowError('INVALID_ARGUMENT', 'parallel() requires an array of zero-argument functions')
    }
    this.assertItemCap(rawThunks.length, 'parallel()')
    const thunks = rawThunks.map((thunk, index) => {
      if (typeof thunk !== 'function') {
        throw new WorkflowError('INVALID_ARGUMENT', `parallel() item ${index} is not a function`)
      }
      return thunk
    })
    return Promise.all(thunks.map(async (thunk) => {
      try {
        return await thunk()
      } catch (error) {
        if (error instanceof WorkflowError) throw error
        return null
      }
    }))
  }

  async pipeline(rawItems, rawStages) {
    if (!Array.isArray(rawItems)) {
      throw new WorkflowError('INVALID_ARGUMENT', 'pipeline() requires an items array')
    }
    this.assertItemCap(rawItems.length, 'pipeline()')
    if (rawStages.length === 0) {
      throw new WorkflowError('INVALID_ARGUMENT', 'pipeline() requires at least one stage function')
    }
    const stages = rawStages.map((stage, index) => {
      if (typeof stage !== 'function') {
        throw new WorkflowError('INVALID_ARGUMENT', `pipeline() stage ${index} is not a function`)
      }
      return stage
    })
    return Promise.all(rawItems.map(async (item, index) => {
      let value = item
      try {
        for (const stage of stages) {
          value = await stage(value, item, index)
        }
        return value
      } catch (error) {
        if (error instanceof WorkflowError) throw error
        return null
      }
    }))
  }

  assertItemCap(length, hook) {
    if (length > this.limits.maxItemsPerCall) {
      throw new WorkflowError(
        'ITEM_CAP',
        `${hook} received ${length} items — over the per-call cap (${this.limits.maxItemsPerCall}); split the work or raise maxItemsPerCall in the engine config`,
      )
    }
  }

  phase(title) {
    if (typeof title !== 'string' || title.length === 0) {
      throw new WorkflowError('INVALID_ARGUMENT', 'phase() requires a non-empty title string')
    }
    this.currentPhase = title
    this.observer.phase(title)
  }

  log(message) {
    if (typeof message !== 'string') {
      throw new WorkflowError('INVALID_ARGUMENT', 'log() requires a message string')
    }
    this.observer.log(message)
  }
}

async function __dshRunWorkflowGuest(host, vm) {
  const init = await host.begin({})
  let queued = []
  let inFlight
  let progressError

  const flush = () => {
    if (inFlight !== undefined || queued.length === 0) return
    const batch = queued
    queued = []
    inFlight = host.progress(batch).then(
      () => { inFlight = undefined; flush() },
      (error) => {
        progressError = renderThrown(error)
        queued = []
        inFlight = undefined
      },
    )
  }
  const send = (event) => {
    if (progressError !== undefined) return
    queued.push(event)
    flush()
  }
  const drain = async () => {
    while (inFlight !== undefined) await inFlight
  }
  const observer = {
    phase: (title) => { send({ type: 'phase', title }) },
    log: (message) => { send({ type: 'log', message }) },
    agentStart: (info) => { send({ type: 'agent-start', info }) },
    agentEnd: (info) => { send({ type: 'agent-end', info }) },
  }
  const children = {
    async startAgent(request) {
      const started = await host.startChild(request)
      const result = host.childResult({ callId: started.callId })
      void result.catch(() => {})
      return {
        id: started.childId,
        result,
        async dispose() {
          await drain()
          await host.disposeChild({ callId: started.callId })
        },
      }
    },
  }
  const execution = new WorkflowExecution(
    vm, init.meta, init.body, init.args, init.limits, observer, children,
  )
  const result = await execution.drive()
  await drain()
  return progressError === undefined
    ? result
    : { value: null, stopReason: 'error', error: progressError, agentsStarted: result.agentsStarted }
}
