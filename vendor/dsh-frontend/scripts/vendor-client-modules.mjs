// Regenerate dist/client-modules.json from the installed web client packages.
// Run after `pnpm install`:  node scripts/vendor-client-modules.mjs
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = dirname(dirname(fileURLToPath(import.meta.url)))
const dist = join(root, 'dist')
const output = join(dist, 'client-modules')
const packages = new Map()

function collect(directory) {
  if (!existsSync(directory)) return
  for (const name of readdirSync(directory)) {
    const dir = join(directory, name)
    const manifest = join(dir, 'package.json')
    if (!existsSync(manifest)) continue
    try {
      const data = JSON.parse(readFileSync(manifest, 'utf8'))
      if (data.name !== undefined && !packages.has(data.name)) packages.set(data.name, { dir, data })
    } catch {}
  }
}

collect(join(root, 'node_modules', '@deepseek-ai'))
const pnpm = join(root, 'node_modules', '.pnpm')
if (existsSync(pnpm)) {
  for (const entry of readdirSync(pnpm)) {
    collect(join(pnpm, entry, 'node_modules', '@deepseek-ai'))
  }
}

const web = new Map()
for (const [name, value] of packages) {
  const client = value.data.dsh?.client
  if (client?.platform !== 'web') continue
  const exported = value.data.exports?.['./client']
  const entry = typeof exported === 'string' ? exported : exported?.default
  if (typeof entry !== 'string') {
    console.warn(`client-modules: ${name} has no ./client export`)
    continue
  }
  web.set(name, { ...value, client, entry })
}

// The core browser roster the vendored shell starts; optional feature bundles
// can be appended here when the host composes their services.
const CORE = [
  '@deepseek-ai/dsh-client-modules',
  '@deepseek-ai/dsh-client-ui-react',
  '@deepseek-ai/dsh-api-session-controller',
  '@deepseek-ai/dsh-client-ui-renderer',
  '@deepseek-ai/dsh-client-ui-layout',
  '@deepseek-ai/dsh-client-ui-session',
  '@deepseek-ai/dsh-client-ui-session-status',
  '@deepseek-ai/dsh-client-ui-chat',
  '@deepseek-ai/dsh-client-ui-sidebar',
  '@deepseek-ai/dsh-client-ui-primitives',
  '@deepseek-ai/dsh-client-ui-slots',
  '@deepseek-ai/dsh-client-ui-dockkit',
]
const selected = new Set()
const pending = [...CORE]
while (pending.length > 0) {
  const id = pending.shift()
  if (selected.has(id)) continue
  const row = web.get(id)
  if (row === undefined) continue
  selected.add(id)
  for (const dependency of row.client.inject ?? []) {
    if (web.has(dependency)) pending.push(dependency)
  }
}
const rows = [...web.entries()]
  .filter(([id]) => selected.has(id))
  .map(([id, value]) => ({ id, ...value }))
const byId = new Map(rows.map(row => [row.id, row]))
const order = []
const visited = new Set()
const visiting = new Set()
function visit(id) {
  if (visited.has(id)) return
  if (visiting.has(id)) return
  visiting.add(id)
  const row = byId.get(id)
  for (const dependency of row?.client.inject ?? []) {
    if (byId.has(dependency)) visit(dependency)
  }
  visiting.delete(id)
  visited.add(id)
  order.push(id)
}
for (const id of [...byId.keys()].sort()) visit(id)
const reactModule = '@deepseek-ai/dsh-client-ui-react'
const reactIndex = order.indexOf(reactModule)
if (reactIndex > 0) {
  order.splice(reactIndex, 1)
  const modulesIndex = order.indexOf('@deepseek-ai/dsh-client-modules')
  order.splice(modulesIndex + 1, 0, reactModule)
}

function patchClientBundle(id, destination) {
  const file = join(destination, 'client.js')
  let text = readFileSync(file, 'utf8')
  if (id === '@deepseek-ai/dsh-api-gateway') {
    // Honor trailing optional parameters omitted by older plugin clients.
    const needle =
      'const expected=descriptor.parameters.length-(projection?.parameterIndex===void 0?0:1);const hasCallerSignal=descriptor.cancellation!==void 0&&values.length===expected+1;if(values.length!==expected&&!hasCallerSignal){'
    const replacement =
      'const business=descriptor.parameters.filter((p,i)=>i!==projection?.parameterIndex);const expected=business.length;const required=business.reduce((count,p,index)=>p.acceptsUndefined===true?count:index+1,0);const hasCallerSignal=descriptor.cancellation!==void 0&&values.length===expected+1;if((values.length<required||(values.length>expected&&!hasCallerSignal))){'
    if (!text.includes(needle)) {
      throw new Error('client-modules patch: api-gateway optional-argument target missing')
    }
    writeFileSync(file, text.replace(needle, replacement))
    return
  }
  if (id === '@deepseek-ai/dsh-api-remotes') {
    // Keep the pre-0.3 session/modelCatalog remote method available to legacy
    // plugin clients; the Rust host still serves the endpoint.
    const startMarker = 'try{for(const contribution of['
    const endMarker = '])disposers.push(await ctx.remote.$mount(contribution))'
    const start = text.indexOf(startMarker)
    const listStart = start + startMarker.length
    const end = text.indexOf(endMarker, listStart)
    if (start < 0 || end < 0) {
      throw new Error('client-modules patch: api-remotes contribution loop target missing')
    }
    const list = text.slice(listStart, end)
    const replacement =
      'try{const __legacyContributions=[' +
      list +
      '];const __sessionInfo=__legacyContributions.find((c)=>c.package===`@deepseek-ai/dsh-api-session-controller`);const __catalogInfo=__legacyContributions.find((c)=>c.package===`@deepseek-ai/dsh-api-settings-controller`);const __catalog=__catalogInfo?.spec?.methods?.[`models/catalog`];if(__sessionInfo?.spec?.methods&&__catalog&&!__sessionInfo.spec.methods[`session/modelCatalog`])__sessionInfo.spec.methods[`session/modelCatalog`]={...__catalog,service:`sessionController`};for(const contribution of __legacyContributions)disposers.push(await ctx.remote.$mount(contribution))'
    writeFileSync(file, text.slice(0, start) + replacement + text.slice(end + endMarker.length))
  }
}

rmSync(output, { recursive: true, force: true })
mkdirSync(output, { recursive: true })
const manifestRows = []
for (const id of order) {
  const row = byId.get(id)
  const safe = id.replaceAll('@', '').replaceAll('/', '+')
  const destination = join(output, safe)
  mkdirSync(destination, { recursive: true })
  const bundle = join(row.dir, row.entry)
  if (!existsSync(bundle)) {
    console.warn(`client-modules: ${id} client bundle missing at ${bundle}`)
    continue
  }
  cpSync(bundle, join(destination, 'client.js'))
  const bundleDir = dirname(bundle)
  for (const file of readdirSync(bundleDir)) {
    if (/^client\..+\.js$/.test(file)) cpSync(join(bundleDir, file), join(destination, file))
  }
  patchClientBundle(id, destination)
  let assets
  if (typeof row.client.assets === 'string') {
    const source = join(row.dir, row.client.assets)
    if (existsSync(source)) {
      cpSync(source, join(destination, 'assets'), { recursive: true })
      assets = `client-modules/${safe}/assets`
    }
  }
  manifestRows.push({
    id,
    bundle: `client-modules/${safe}/client.js`,
    ...(row.client.inject?.length ? { inject: row.client.inject } : {}),
    ...(row.client.external?.length ? { external: row.client.external } : {}),
    ...(row.client.immediately ? { immediately: true } : {}),
    ...(row.client.isolation ? { isolation: row.client.isolation } : {}),
    ...(assets ? { assets } : {}),
  })
}
writeFileSync(join(dist, 'client-modules.json'), `${JSON.stringify({ rows: manifestRows }, null, 2)}\n`)
console.log(`client-modules: ${manifestRows.length} browser packages`)
