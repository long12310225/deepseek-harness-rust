#!/usr/bin/env node
/**
 * Browser host for `dsh-browser`.
 *
 * Speaks newline JSON-RPC over stdio and drives Chromium through Playwright.
 * It never composes model-facing text: every call answers with page state, the
 * accessibility tree, generated code, console/network records, and image bytes,
 * and the Rust crate frames them exactly like the pinned `@playwright/mcp`
 * server does.
 *
 * Requests:  {"id":N,"method":"call","tool":"browser_click","arguments":{...},"cwd":"..."}
 *            {"id":0,"method":"shutdown"}
 * Responses: {"id":N,"ok":true,"result":{...}} | {"id":N,"ok":false,"error":"..."}
 */

import { createRequire } from 'node:module'
import { join } from 'node:path'
import { createInterface } from 'node:readline'

/** The pinned server's default action timeout. */
const DEFAULT_ACTION_TIMEOUT = 5000
/** The pinned server's default navigation timeout. */
const DEFAULT_NAVIGATION_TIMEOUT = 60000
/** The pinned server's default post-action settle delay. */
const DEFAULT_SETTLE_TIMEOUT = 500

function parseArguments(argv) {
  const options = {
    playwrightRoot: undefined,
    viewport: { width: 1280, height: 720 },
    actionTimeout: DEFAULT_ACTION_TIMEOUT,
    navigationTimeout: DEFAULT_NAVIGATION_TIMEOUT,
    settleTimeout: DEFAULT_SETTLE_TIMEOUT,
    headless: false,
    isolated: false,
    executablePath: undefined,
    cdpEndpoint: undefined,
  }
  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index]
    const next = () => argv[++index]
    switch (argument) {
      case '--playwright-root':
        options.playwrightRoot = next()
        break
      case '--viewport': {
        const [width, height] = String(next()).split('x').map(Number)
        options.viewport = { width, height }
        break
      }
      case '--action-timeout':
        options.actionTimeout = Number(next())
        break
      case '--navigation-timeout':
        options.navigationTimeout = Number(next())
        break
      case '--settle-timeout':
        options.settleTimeout = Number(next())
        break
      case '--isolated':
        options.isolated = true
        break
      case '--headless':
        options.headless = true
        break
      case '--executable-path':
        options.executablePath = next()
        break
      case '--cdp-endpoint':
        options.cdpEndpoint = next()
        break
      default:
        break
    }
  }
  return options
}

const options = parseArguments(process.argv.slice(2))
if (options.playwrightRoot === undefined) {
  console.error('browser-host: --playwright-root is required')
  process.exit(2)
}
const requireFromPlaywright = createRequire(join(options.playwrightRoot, 'index.js'))
const { chromium } = requireFromPlaywright('playwright')

/** Strip Playwright's ANSI control sequences so error text stays plain. */
function sanitize(text) {
  return String(text).replace(/\u001b\[[0-9;]*m/g, '')
}

/** Format the pinned server's `Error:` / `TimeoutError:` failure text. */
function failure(error) {
  const text = sanitize(error instanceof Error ? error.message : error)
  if (text.startsWith('Error:') || text.startsWith('TimeoutError:')) return text
  if (/timeout .*exceeded/i.test(text)) return `TimeoutError: ${text}`
  return `Error: ${text}`
}

/** JSON.stringify that keeps undefined visible, as `browser_evaluate` prints it. */
function displayValue(value) {
  if (value === undefined) return 'undefined'
  try {
    return JSON.stringify(value)
  } catch {
    return String(value)
  }
}

/** Escape a string for embedding in single-quoted generated code. */
function quote(text) {
  return String(text).replace(/\\/g, '\\\\').replace(/'/g, "\\'")
}

/** The accessibility projection executed inside the page. */
function snapshotInPage(args) {
  const { rootSelector, depth, boxes } = args
  const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'HEAD', 'META', 'LINK', 'TITLE', 'BR'])
  const TRANSPARENT = new Set(['LABEL'])
  const counter = { value: 0 }

  function isVisible(element) {
    const style = window.getComputedStyle(element)
    if (style.display === 'none' || style.visibility === 'hidden') return false
    if (element.getAttribute('aria-hidden') === 'true') return false
    return true
  }

  function textOf(element) {
    return (element.textContent ?? '').replace(/\s+/g, ' ').trim()
  }

  function labelText(element) {
    const id = element.getAttribute('id')
    if (id !== null) {
      const labelled = document.querySelector(`label[for="${CSS.escape(id)}"]`)
      if (labelled !== null) return textOf(labelled)
    }
    return undefined
  }

  function nameOf(element, role) {
    const ariaLabel = element.getAttribute('aria-label')
    if (ariaLabel !== null && ariaLabel.trim() !== '') return ariaLabel.trim()
    const labelledBy = element.getAttribute('aria-labelledby')
    if (labelledBy !== null) {
      const joined = labelledBy
        .split(/\s+/)
        .map(id => document.getElementById(id)?.textContent ?? '')
        .join(' ')
        .replace(/\s+/g, ' ')
        .trim()
      if (joined !== '') return joined
    }
    if (role === 'textbox' || role === 'combobox' || role === 'searchbox') {
      const labels = labelText(element)
      if (labels !== undefined && labels !== '') return labels
      const placeholder = element.getAttribute('placeholder')
      if (placeholder !== null && placeholder !== '') return placeholder
    }
    if (role === 'img') {
      const alt = element.getAttribute('alt')
      if (alt !== null && alt !== '') return alt
    }
    const title = element.getAttribute('title')
    if (title !== null && title !== '') return title
    if (['button', 'link', 'heading', 'option', 'tab', 'menuitem'].includes(role)) {
      const text = textOf(element)
      if (text !== '') return text
    }
    return undefined
  }

  function roleOf(element) {
    const explicit = element.getAttribute('role')
    if (explicit !== null && explicit !== '') return explicit
    const tag = element.tagName.toLowerCase()
    const type = (element.getAttribute('type') ?? '').toLowerCase()
    switch (tag) {
      case 'a':
        return element.hasAttribute('href') ? 'link' : 'generic'
      case 'button':
        return 'button'
      case 'h1':
      case 'h2':
      case 'h3':
      case 'h4':
      case 'h5':
      case 'h6':
        return 'heading'
      case 'input':
        if (type === 'checkbox') return 'checkbox'
        if (type === 'radio') return 'radio'
        if (type === 'range') return 'slider'
        if (type === 'file') return 'button'
        if (['submit', 'button', 'reset', 'image'].includes(type)) return 'button'
        return 'textbox'
      case 'textarea':
        return 'textbox'
      case 'select':
        return element.hasAttribute('multiple') ? 'listbox' : 'combobox'
      case 'option':
        return 'option'
      case 'img':
        return 'img'
      case 'ul':
      case 'ol':
        return 'list'
      case 'li':
        return 'listitem'
      case 'table':
        return 'table'
      case 'tr':
        return 'row'
      case 'td':
        return 'cell'
      case 'th':
        return 'columnheader'
      case 'nav':
        return 'navigation'
      case 'main':
        return 'main'
      case 'header':
        return 'banner'
      case 'footer':
        return 'contentinfo'
      case 'form':
        return 'form'
      case 'p':
        return 'paragraph'
      case 'dialog':
        return 'dialog'
      case 'progress':
        return 'progressbar'
      default:
        return 'generic'
    }
  }

  function propsOf(element, role) {
    const props = []
    if (element === document.activeElement) props.push('active')
    if (role === 'heading') {
      const level = Number(element.tagName.substring(1))
      if (Number.isFinite(level)) props.push(`level=${level}`)
    }
    const tag = element.tagName.toLowerCase()
    if (tag === 'input' || tag === 'button' || tag === 'a' || tag === 'select') {
      if (element.disabled === true) props.push('disabled')
      if (tag === 'input' && (element.type === 'checkbox' || element.type === 'radio') && element.checked) {
        props.push('checked')
      }
    }
    if (element.getAttribute('aria-expanded') === 'true') props.push('expanded')
    if (element.getAttribute('aria-pressed') === 'true') props.push('pressed')
    if (tag === 'option' && element.selected) props.push('selected')
    if (element.required === true) props.push('required')
    if (window.getComputedStyle(element).cursor === 'pointer' && role !== 'button') props.push('cursor=pointer')
    return props
  }

  function boxOf(element) {
    const rect = element.getBoundingClientRect()
    return [Math.round(rect.x), Math.round(rect.y), Math.round(rect.width), Math.round(rect.height)]
  }

  function build(element, level) {
    if (SKIP.has(element.tagName)) return []
    if (!isVisible(element)) return []
    element.removeAttribute('data-dsh-ref')
    element.removeAttribute('data-dsh-role')
    element.removeAttribute('data-dsh-name')
    const role = roleOf(element)
    if (TRANSPARENT.has(element.tagName)) {
      const text = textOf(element)
      return text === '' ? [] : [{ kind: 'text', text }]
    }
    const name = nameOf(element, role)
    const children = []
    for (const child of element.childNodes) {
      if (child.nodeType === Node.TEXT_NODE) {
        const text = (child.textContent ?? '').replace(/\s+/g, ' ').trim()
        if (text !== '') children.push({ kind: 'text', text })
        continue
      }
      if (child.nodeType !== Node.ELEMENT_NODE) continue
      children.push(...build(child, level + 1))
    }
    const atDepthLimit = depth !== undefined && level >= depth
    const elementChildren = children.filter(child => child.kind === 'element')
    const node = { kind: 'element', role }
    if (name !== undefined) node.name = name
    const props = propsOf(element, role)
    if (props.length > 0) node.props = props
    if (role === 'link') {
      const href = element.getAttribute('href')
      if (href !== null && href !== '') node.url = href
    }
    if (element.getAttribute('placeholder') !== null && element.getAttribute('placeholder') !== '') {
      node.placeholder = element.getAttribute('placeholder')
    }
    if (boxes === true) node.box = boxOf(element)
    node.children = atDepthLimit ? [] : children
    const hasContent = name !== undefined
      || textOf(element) !== ''
      || elementChildren.length > 0
      || node.placeholder !== undefined
      || node.url !== undefined
    if (hasContent) {
      counter.value += 1
      node.reference = `e${counter.value}`
      element.setAttribute('data-dsh-ref', node.reference)
      element.setAttribute('data-dsh-role', role)
      if (name !== undefined) element.setAttribute('data-dsh-name', name)
    }
    return [node]
  }

  const root = rootSelector === undefined
    ? document.body
    : document.querySelector(rootSelector)
  if (root === null) return null
  const nodes = build(root, 0)
  return nodes.length > 0 ? nodes[0] : null
}

/** One browser-backed session, lazily started on the first call. */
class Host {
  constructor(settings) {
    this.settings = settings
    this.browser = undefined
    this.context = undefined
    this.currentPage = undefined
    this.consoleEntries = new Map()
    this.consoleCursor = 0
    this.statuses = new Map()
    this.network = []
    this.dialogs = []
    this.lastFileChooser = undefined
    this.pendingDialog = undefined
  }

  async ensureContext() {
    if (this.context !== undefined) return this.context
    if (this.settings.cdpEndpoint !== undefined) {
      this.browser = await chromium.connectOverCDP(this.settings.cdpEndpoint)
      this.context = this.browser.contexts()[0] ?? await this.browser.newContext()
    } else {
      this.browser = await chromium.launch({
        headless: this.settings.headless,
        executablePath: this.settings.executablePath,
      })
      this.context = await this.browser.newContext({
        viewport: this.settings.viewport,
        deviceScaleFactor: 1,
      })
    }
    this.context.setDefaultTimeout(this.settings.actionTimeout)
    this.context.setDefaultNavigationTimeout(this.settings.navigationTimeout)
    this.context.on('page', page => this.attachPage(page))
    for (const page of this.context.pages()) this.attachPage(page)
    this.currentPage = this.context.pages()[this.context.pages().length - 1]
    return this.context
  }

  attachPage(page) {
    if (this.consoleEntries.has(page)) return
    this.consoleEntries.set(page, [])
    page.on('console', message => {
      const entries = this.consoleEntries.get(page)
      if (entries === undefined) return
      const location = message.location()
      entries.push({
        level: message.type(),
        text: message.text(),
        url: location.url ?? page.url(),
        line: location.lineNumber ?? 0,
        column: location.columnNumber ?? 0,
      })
    })
    page.on('requestfinished', request => {
      this.network.push({
        method: request.method(),
        url: request.url(),
        resourceType: request.resourceType(),
        status: undefined,
        request,
      })
    })
    page.on('response', response => {
      const entry = [...this.network].reverse().find(item => item.request === response.request())
      if (entry !== undefined) entry.status = response.status()
      else this.network.push({
        method: response.request().method(),
        url: response.url(),
        resourceType: response.request().resourceType(),
        status: response.status(),
        request: response.request(),
      })
      if (response.request().isNavigationRequest() && response.frame() === page.mainFrame()) {
        this.statuses.set(page, { status: response.status(), statusText: response.statusText() })
      }
    })
    page.on('dialog', async dialog => {
      this.pendingDialog = dialog
      this.dialogs.push({ type: dialog.type(), message: dialog.message() })
    })
    page.on('filechooser', chooser => {
      this.lastFileChooser = chooser
    })
  }

  async page() {
    await this.ensureContext()
    const pages = this.context.pages()
    if (pages.length === 0) {
      this.currentPage = await this.context.newPage()
      this.attachPage(this.currentPage)
      return this.currentPage
    }
    if (this.currentPage === undefined || this.currentPage.isClosed()) {
      this.currentPage = pages[pages.length - 1]
    }
    return this.currentPage
  }

  async tabs() {
    if (this.context === undefined) return []
    const pages = this.context.pages()
    const result = []
    for (const page of pages) {
      result.push({
        title: await page.title().catch(() => ''),
        url: page.url(),
        current: page === this.currentPage,
        crashed: page.isClosed(),
      })
    }
    return result
  }

  async pageView(page) {
    const entries = this.consoleEntries.get(page) ?? []
    const status = this.statuses.get(page)
    return {
      url: page.url(),
      title: await page.title().catch(() => ''),
      httpStatus: status?.status,
      statusText: status?.statusText,
      crashed: page.isClosed(),
      consoleErrors: entries.filter(entry => entry.level === 'error').length,
      consoleWarnings: entries.filter(entry => entry.level === 'warning').length,
    }
  }

  consoleSummary(page) {
    const entries = this.consoleEntries.get(page) ?? []
    const fresh = entries.slice(this.consoleCursor)
    this.consoleCursor = entries.length
    return {
      entries,
      fresh,
      freshFrom: entries.length - fresh.length + 1,
      freshTo: entries.length,
      errors: entries.filter(entry => entry.level === 'error').length,
      warnings: entries.filter(entry => entry.level === 'warning').length,
    }
  }

  async capturePage(page, mode) {
    const tree = await snapshot(page, { depth: undefined, boxes: false })
    return {
      page: await this.pageView(page),
      tabs: await this.tabs(),
      console: this.consoleSummary(page),
      snapshot: tree === null ? undefined : { mode, root: tree },
      modal: this.pendingDialog === undefined ? [] : [
        `- ${this.pendingDialog.type()} "${this.pendingDialog.message()}"`,
      ],
    }
  }

  /** Resolve a target reference or selector to a Playwright locator. */
  async locator(page, target) {
    if (target === undefined || target === null || target === '') {
      throw new Error('target is required')
    }
    const reference = String(target)
    if (/^e\d+$/.test(reference)) {
      const count = await page.locator(`[data-dsh-ref="${reference}"]`).count()
      if (count === 0) {
        throw new Error(`Ref ${reference} not found in the current page snapshot. Try capturing new snapshot.`)
      }
      return page.locator(`[data-dsh-ref="${reference}"]`).first()
    }
    const locator = page.locator(reference)
    if (await locator.count() === 0) {
      throw new Error(`Ref ${reference} not found in the current page snapshot. Try capturing new snapshot.`)
    }
    return locator.first()
  }

  /** The codegen expression the pinned server prints for a target. */
  async locatorExpression(page, target) {
    const reference = String(target)
    if (/^e\d+$/.test(reference)) {
      const values = await page
        .locator(`[data-dsh-ref="${reference}"]`)
        .first()
        .evaluate(node => ({
          role: node.getAttribute('data-dsh-role') ?? node.tagName.toLowerCase(),
          name: node.getAttribute('data-dsh-name') ?? '',
        }))
        .catch(() => undefined)
      if (values !== undefined && values.name !== '') {
        return `page.getByRole('${quote(values.role)}', { name: '${quote(values.name)}' })`
      }
      return `page.locator('[data-dsh-ref="${reference}"]')`
    }
    return `page.locator('${quote(reference)}')`
  }
}

async function snapshot(page, { depth, boxes }) {
  // The tree builder runs in the page, so the reference attributes survive for
  // later actions on the same document.
  return page.evaluate(snapshotInPage, {
    rootSelector: undefined,
    depth,
    boxes,
  })
}

async function toolCallInner(host, tool, args) {
  const page = await host.page()
  switch (tool) {
    case 'browser_navigate': {
      const url = String(args.url ?? '')
      if (url.trim() === '') throw new Error('url must be a non-empty string')
      await page.goto(url, { timeout: host.settings.navigationTimeout, waitUntil: 'domcontentloaded' })
      const captured = await host.capturePage(page, 'file')
      return {
        ...captured,
        code: [`await page.goto('${quote(url)}');`],
      }
    }
    case 'browser_navigate_back': {
      await page.goBack({ timeout: host.settings.navigationTimeout })
      const captured = await host.capturePage(page, 'file')
      return { ...captured, code: ['await page.goBack();'] }
    }
    case 'browser_click': {
      const locator = await host.locator(page, args.target)
      const expression = await host.locatorExpression(page, args.target)
      const options = {}
      if (args.doubleClick === true) options.clickCount = 2
      if (typeof args.button === 'string') options.button = args.button
      if (Array.isArray(args.modifiers) && args.modifiers.length > 0) options.modifiers = args.modifiers
      await locator.click(options)
      const renderedOptions = Object.keys(options).length === 0 ? '' : JSON.stringify(options)
      const captured = await host.capturePage(page, 'file')
      return { ...captured, code: [`await ${expression}.click(${renderedOptions});`] }
    }
    case 'browser_type': {
      const locator = await host.locator(page, args.target)
      const expression = await host.locatorExpression(page, args.target)
      const text = String(args.text ?? '')
      const code = []
      if (args.slowly === true) {
        await locator.pressSequentially(text)
        code.push(`await ${expression}.pressSequentially('${quote(text)}');`)
      } else {
        await locator.fill(text)
        code.push(`await ${expression}.fill('${quote(text)}');`)
      }
      if (args.submit === true) {
        await locator.press('Enter')
        code.push(`await ${expression}.press('Enter');`)
      }
      return { code }
    }
    case 'browser_press_key': {
      const key = String(args.key ?? '')
      await page.keyboard.press(key)
      return { code: [`// Press ${key}`, `await page.keyboard.press('${quote(key)}');`] }
    }
    case 'browser_hover': {
      const locator = await host.locator(page, args.target)
      const expression = await host.locatorExpression(page, args.target)
      await locator.hover()
      const captured = await host.capturePage(page, 'file')
      return { ...captured, code: [`await ${expression}.hover();`] }
    }
    case 'browser_select_option': {
      const locator = await host.locator(page, args.target)
      const expression = await host.locatorExpression(page, args.target)
      const values = Array.isArray(args.values) ? args.values.map(String) : []
      await locator.selectOption(values)
      const captured = await host.capturePage(page, 'file')
      return {
        ...captured,
        code: [`await ${expression}.selectOption(${JSON.stringify(values)});`],
      }
    }
    case 'browser_drag': {
      const start = await host.locator(page, args.startTarget)
      const end = await host.locator(page, args.endTarget)
      await start.dragTo(end)
      const captured = await host.capturePage(page, 'file')
      return { ...captured, code: ['await source.dragTo(target);'] }
    }
    case 'browser_fill_form': {
      const fields = Array.isArray(args.fields) ? args.fields : []
      const code = []
      for (const field of fields) {
        const locator = await host.locator(page, field.target)
        const expression = await host.locatorExpression(page, field.target)
        const value = String(field.value ?? '')
        switch (field.type) {
          case 'checkbox':
          case 'radio':
            if (value === 'true') await locator.check()
            else await locator.uncheck()
            code.push(`await ${expression}.${value === 'true' ? 'check' : 'uncheck'}();`)
            break
          case 'combobox':
            await locator.selectOption({ label: value })
            code.push(`await ${expression}.selectOption({ label: '${quote(value)}' });`)
            break
          case 'slider':
            await locator.fill(value)
            code.push(`await ${expression}.fill('${quote(value)}');`)
            break
          default:
            await locator.fill(value)
            code.push(`await ${expression}.fill('${quote(value)}');`)
            break
        }
      }
      const captured = await host.capturePage(page, 'file')
      return { ...captured, code }
    }
    case 'browser_evaluate': {
      const source = String(args.function ?? '')
      if (source.trim() === '') throw new Error('function must be a non-empty string')
      // The pinned server evaluates the expression in the page, then invokes it
      // when it evaluated to a function (with the element for a target call).
      let outcome
      if (args.target !== undefined) {
        const locator = await host.locator(page, args.target)
        outcome = await locator.evaluate(async (element, expr) => {
          const value = eval(`(${expr})`)
          const isFunction = typeof value === 'function'
          const result = await (isFunction ? value(element) : value)
          return { result, isFunction }
        }, source)
      } else {
        outcome = await page.evaluate(async expr => {
          const value = eval(`(${expr})`)
          const isFunction = typeof value === 'function'
          const result = await (isFunction ? value() : value)
          return { result, isFunction }
        }, source)
      }
      const codeExpression = outcome.isFunction ? source : `() => (${source})`
      const text = JSON.stringify(outcome.result, null, 2) ?? 'undefined'
      return { results: [text], code: [`await page.evaluate('${quote(codeExpression)}');`] }
    }
    case 'browser_take_screenshot': {
      const scale = args.scale === 'device' ? 'device' : 'css'
      const type = ['png', 'jpeg', 'webp'].includes(args.type) ? args.type : 'png'
      const fullPage = args.fullPage === true
      let buffer
      let kind = 'viewport'
      let locator
      if (args.target !== undefined) {
        locator = await host.locator(page, args.target)
        buffer = await locator.screenshot({ type, scale })
        kind = 'element'
      } else {
        buffer = await page.screenshot({ type, fullPage, scale })
        kind = fullPage ? 'fullPage' : 'viewport'
      }
      const dimensions = imageDimensions(buffer, type, page, fullPage, scale)
      return {
        image: {
          mimeType: `image/${type === 'jpeg' ? 'jpeg' : type}`,
          base64: buffer.toString('base64'),
          width: dimensions.width,
          height: dimensions.height,
          sizeBytes: buffer.length,
          kind,
        },
        code: [
          `// Screenshot ${kind === 'viewport' ? 'viewport' : kind === 'fullPage' ? 'full page' : 'element'} and save it`,
        ],
      }
    }
    case 'browser_snapshot': {
      const tree = await snapshot(page, {
        depth: typeof args.depth === 'number' ? args.depth : undefined,
        boxes: args.boxes === true,
      })
      return {
        page: await host.pageView(page),
        tabs: await host.tabs(),
        snapshot: tree === null ? undefined : { mode: args.filename === undefined ? 'inline' : 'file', root: tree },
        console: host.consoleSummary(page),
        modal: host.pendingDialog === undefined ? [] : [
          `- ${host.pendingDialog.type()} "${host.pendingDialog.message()}"`,
        ],
      }
    }
    case 'browser_find': {
      const tree = await snapshot(page, { depth: undefined, boxes: false })
      return { snapshot: tree === null ? undefined : { mode: 'none', root: tree } }
    }
    case 'browser_wait_for': {
      const code = []
      const results = []
      if (typeof args.time === 'number') {
        const milliseconds = args.time * 1000
        await page.waitForTimeout(milliseconds)
        results.push(`Waited for ${args.time} seconds`)
        code.push(`await page.waitForTimeout(${milliseconds});`)
      }
      if (typeof args.text === 'string') {
        await page.getByText(args.text).first().waitFor({ state: 'visible', timeout: host.settings.actionTimeout })
        results.push(`Waited for ${args.text}`)
        code.push(`await page.getByText("${quote(args.text)}").first().waitFor({ state: 'visible' });`)
      }
      if (typeof args.textGone === 'string') {
        await page.getByText(args.textGone).first().waitFor({ state: 'hidden', timeout: host.settings.actionTimeout })
        results.push(`Waited for ${args.textGone} to disappear`)
        code.push(`await page.getByText("${quote(args.textGone)}").first().waitFor({ state: 'hidden' });`)
      }
      if (results.length === 0) throw new Error('one of time, text, or textGone is required')
      const captured = await host.capturePage(page, 'file')
      return { ...captured, results, code }
    }
    case 'browser_tabs': {
      await host.ensureContext()
      const action = String(args.action ?? '')
      switch (action) {
        case 'list':
          return { tabs: await host.tabs(), code: ['await page.context().pages();'] }
        case 'new': {
          const created = await host.context.newPage()
          host.attachPage(created)
          host.currentPage = created
          if (typeof args.url === 'string') {
            await created.goto(args.url, { timeout: host.settings.navigationTimeout })
          }
          return {
            tabs: await host.tabs(),
            page: await host.pageView(created),
            code: [`await page.context().newPage();`],
          }
        }
        case 'select': {
          const pages = host.context.pages()
          const index = Number(args.index ?? 0)
          const page_ = pages[index]
          if (page_ === undefined) throw new Error(`Tab ${index} not found`)
          host.currentPage = page_
          return { tabs: await host.tabs(), page: await host.pageView(page_), code: [`await pages[${index}].bringToFront();`] }
        }
        case 'close': {
          const pages = host.context.pages()
          const index = typeof args.index === 'number' ? args.index : pages.indexOf(host.currentPage)
          const page_ = pages[index]
          if (page_ === undefined) throw new Error(`Tab ${index} not found`)
          await page_.close()
          const remaining = host.context.pages()
          host.currentPage = remaining[Math.min(index, remaining.length - 1)]
          return { tabs: await host.tabs(), code: [`await pages[${index}].close();`] }
        }
        default:
          throw new Error(`Unsupported action "${action}"`)
      }
    }
    case 'browser_console_messages': {
      const level = String(args.level ?? 'info')
      // Playwright reports console.log as "log"; the pinned server ranks it with
      // "info".
      const rank = { error: 0, warning: 1, warn: 1, info: 2, log: 2, debug: 3 }
      const threshold = rank[level] ?? 2
      const entries = host.consoleEntries.get(page) ?? []
      const selected = entries.filter(entry => (rank[entry.level] ?? 3) <= threshold)
      const errors = entries.filter(entry => entry.level === 'error').length
      const warnings = entries.filter(entry => entry.level === 'warning').length
      const lines = selected.map(entry => {
        const label = entry.level.toUpperCase()
        return `[${label}] ${entry.text} @ ${entry.url}:${entry.line}`
      })
      return {
        results: [`Total messages: ${entries.length} (Errors: ${errors}, Warnings: ${warnings})`, '', ...lines],
        code: [],
      }
    }
    case 'browser_network_requests': {
      const includeStatic = args.static === true
      const staticTypes = new Set(['image', 'font', 'stylesheet', 'script'])
      const visible = host.network.filter(entry => includeStatic || !(staticTypes.has(entry.resourceType) && (entry.status ?? 0) < 400))
      const hidden = host.network.length - visible.length
      const results = []
      if (visible.length > 0) {
        for (const [index, entry] of visible.entries()) {
          results.push(`${index + 1}. ${entry.method} ${entry.url}${entry.status === undefined ? '' : ` -> ${entry.status}`}`)
        }
      }
      if (hidden > 0) {
        results.push('', `Note: ${hidden} static request${hidden === 1 ? '' : 's'} not shown, run with "static" option to see it.`)
      }
      return { results, code: [] }
    }
    case 'browser_network_request': {
      const index = Number(args.index ?? 0)
      const entry = host.network[index - 1]
      if (entry === undefined) throw new Error(`Request ${index} not found`)
      const headers = await entry.request.allHeaders().catch(() => ({}))
      const lines = [`#${index} ${entry.method} ${entry.url}`, '']
      for (const [name, value] of Object.entries(headers)) lines.push(`${name}: ${value}`)
      return { results: lines, code: [] }
    }
    case 'browser_resize': {
      const width = Number(args.width)
      const height = Number(args.height)
      await page.setViewportSize({ width, height })
      return {
        code: [`await page.setViewportSize({ width: ${width}, height: ${height} });`],
        page: await host.pageView(page),
      }
    }
    case 'browser_close': {
      await page.close()
      return {
        results: ['No open tabs. Navigate to a URL to create one.'],
        code: ['await page.close()'],
        tabs: [],
      }
    }
    case 'browser_handle_dialog': {
      const dialog = host.pendingDialog
      if (dialog === undefined) {
        throw new Error('The tool "browser_handle_dialog" can only be used when there is related modal state present.')
      }
      const accept = args.accept === true
      if (accept) await dialog.accept(args.promptText)
      else await dialog.dismiss()
      host.pendingDialog = undefined
      return { results: [`${accept ? 'Accepted' : 'Dismissed'} ${dialog.type()} dialog.`], code: [] }
    }
    case 'browser_file_upload': {
      const chooser = host.lastFileChooser
      const paths = Array.isArray(args.paths) ? args.paths.map(String) : undefined
      if (chooser !== undefined) {
        if (paths === undefined) await chooser.setFiles([])
        else await chooser.setFiles(paths)
        host.lastFileChooser = undefined
        return { results: [], code: [] }
      }
      const inputs = page.locator('input[type="file"]')
      if (await inputs.count() === 0) {
        throw new Error('No file chooser is open.')
      }
      if (paths !== undefined) await inputs.first().setInputFiles(paths)
      return { results: [], code: [] }
    }
    case 'browser_run_code_unsafe': {
      const source = String(args.code ?? '')
      if (source.trim() === '') throw new Error('code must be a non-empty string')
      // eslint-disable-next-line no-eval
      const fn = (0, eval)(`(${source})`)
      const value = await fn(page)
      return {
        results: value === undefined ? [] : [displayValue(value)],
        code: [`// Executed a Playwright code snippet`],
      }
    }
    case 'browser_mouse_move_xy': {
      const x = Number(args.x)
      const y = Number(args.y)
      await page.mouse.move(x, y)
      return { code: [`await page.mouse.move(${x}, ${y});`] }
    }
    case 'browser_mouse_click_xy': {
      const x = Number(args.x)
      const y = Number(args.y)
      const options = {}
      if (typeof args.button === 'string') options.button = args.button
      if (typeof args.clickCount === 'number') options.clickCount = args.clickCount
      if (typeof args.delay === 'number') options.delay = args.delay
      await page.mouse.click(x, y, options)
      const rendered = Object.keys(options).length === 0 ? '' : JSON.stringify(options)
      return { code: [`await page.mouse.click(${x}, ${y}${rendered === '' ? '' : `, ${rendered}`});`] }
    }
    case 'browser_mouse_drag_xy': {
      const startX = Number(args.startX)
      const startY = Number(args.startY)
      const endX = Number(args.endX)
      const endY = Number(args.endY)
      await page.mouse.move(startX, startY)
      await page.mouse.down()
      await page.mouse.move(endX, endY)
      await page.mouse.up()
      return {
        code: [
          `await page.mouse.move(${startX}, ${startY});`,
          'await page.mouse.down();',
          `await page.mouse.move(${endX}, ${endY});`,
          'await page.mouse.up();',
        ],
      }
    }
    case 'browser_mouse_down': {
      const button = typeof args.button === 'string' ? args.button : 'left'
      await page.mouse.down({ button })
      return { code: [`await page.mouse.down({ button: '${quote(button)}' });`] }
    }
    case 'browser_mouse_up': {
      const button = typeof args.button === 'string' ? args.button : 'left'
      await page.mouse.up({ button })
      return { code: [`await page.mouse.up({ button: '${quote(button)}' });`] }
    }
    case 'browser_mouse_wheel': {
      const deltaX = Number(args.deltaX ?? 0)
      const deltaY = Number(args.deltaY ?? 0)
      await page.mouse.wheel(deltaX, deltaY)
      return { code: [`await page.mouse.wheel(${deltaX}, ${deltaY});`] }
    }
    case 'browser_drop':
      throw new Error('Dropping files or data is not ported; use browser_file_upload for file inputs.')
    default:
      throw new Error(`Tool "${tool}" not found`)
  }
}

/** Read the encoded image dimensions without a decoder dependency. */
function imageDimensions(buffer, type, page, fullPage, scale) {
  if (type === 'png' && buffer.length >= 24) {
    return { width: buffer.readUInt32BE(16), height: buffer.readUInt32BE(20) }
  }
  if (type === 'jpeg') {
    const size = jpegSize(buffer)
    if (size !== undefined) return size
  }
  const viewport = page.viewportSize() ?? { width: 0, height: 0 }
  const factor = scale === 'device' ? 1 : 1
  return { width: viewport.width * factor, height: viewport.height * factor }
}

function jpegSize(buffer) {
  let offset = 2
  while (offset + 9 < buffer.length) {
    if (buffer[offset] !== 0xff) return undefined
    const marker = buffer[offset + 1]
    const length = buffer.readUInt16BE(offset + 2)
    if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) {
      return { height: buffer.readUInt16BE(offset + 5), width: buffer.readUInt16BE(offset + 7) }
    }
    offset += 2 + length
  }
  return undefined
}

/** Tools whose completion waits for the page to settle, as the pinned server does. */
const ACTION_TOOLS = new Set([
  'browser_navigate', 'browser_navigate_back', 'browser_click', 'browser_type',
  'browser_press_key', 'browser_hover', 'browser_select_option', 'browser_drag',
  'browser_fill_form', 'browser_wait_for', 'browser_resize', 'browser_tabs',
  'browser_handle_dialog', 'browser_file_upload', 'browser_mouse_move_xy',
  'browser_mouse_click_xy', 'browser_mouse_drag_xy', 'browser_mouse_down',
  'browser_mouse_up', 'browser_mouse_wheel',
])

async function toolCall(host, tool, args) {
  const result = await toolCallInner(host, tool, args)
  if (ACTION_TOOLS.has(tool) && host.settings.settleTimeout > 0) {
    const page = await host.page()
    await page.waitForTimeout(host.settings.settleTimeout).catch(() => {})
  }
  return result
}

async function main() {
  const host = new Host(options)
  const lines = createInterface({ input: process.stdin })
  let queue = Promise.resolve()
  lines.on('line', line => {
    if (line.trim() === '') return
    queue = queue.then(async () => {
      let request
      try {
        request = JSON.parse(line)
      } catch (error) {
        process.stdout.write(JSON.stringify({ id: 0, ok: false, error: `invalid request: ${error.message}` }) + '\n')
        return
      }
      if (request.method === 'shutdown') {
        try {
          if (host.browser !== undefined) await host.browser.close()
        } catch (error) {
          console.error(`browser-host: shutdown failed: ${error}`)
        }
        process.stdout.write(JSON.stringify({ id: request.id ?? 0, ok: true, result: {} }) + '\n')
        process.exit(0)
      }
      try {
        const result = await toolCall(host, request.tool, request.arguments ?? {})
        process.stdout.write(JSON.stringify({ id: request.id, ok: true, result }) + '\n')
      } catch (error) {
        // A failed tool call is a model-facing `### Error` frame, not a
        // transport failure: the pinned server answers with isError content.
        process.stdout.write(JSON.stringify({
          id: request.id,
          ok: true,
          result: { error: failure(error) },
        }) + '\n')
      }
    })
  })
  lines.on('close', () => {
    process.exit(0)
  })
}

main().catch(error => {
  console.error(`browser-host: fatal: ${error instanceof Error ? error.stack : error}`)
  process.exit(1)
})
