// `freemix-cli mcp` driven by the official TypeScript SDK, both of its lines.
// usage: node mcp_sdk_client.mjs CLI HOST:PORT v1|v2 auto|legacy|2026-07-28
const [cli, control, line, mode] = process.argv.slice(2)
const token = process.env.FREEMIX_CONTROL_TOKEN
const PNG = Buffer.from('89504e470d0a1a0a', 'hex')
let count = 0
function check(name, good, detail) {
  count += 1
  if (good) return
  console.log(`FAIL ${line} ${mode}: ${name}: ${String(JSON.stringify(detail)).replaceAll(token, '[token]').slice(0, 1500)}`)
  process.exit(1)
}
async function fails(name, code, work) {
  let got
  try { got = await work() } catch (e) { check(`${name} fails with ${code}`, code === undefined || e.code === code, { code: e.code, message: e.message }); return e }
  check(`${name} is refused`, false, got)
}

const [{ Client }, { StdioClientTransport }] = line === 'v2'
  ? [await import('@modelcontextprotocol/client'), await import('@modelcontextprotocol/client/stdio')]
  : [await import('@modelcontextprotocol/sdk/client/index.js'), await import('@modelcontextprotocol/sdk/client/stdio.js')]

const spawned = (...more) => new StdioClientTransport({ command: cli, args: ['mcp', '--control', control, ...more], env: { FREEMIX_CONTROL_TOKEN: token }, stderr: 'pipe' })
async function connect(...more) {
  const options = line === 'v2' ? { versionNegotiation: { mode: mode === 'auto' || mode === 'legacy' ? mode : { pin: mode } } } : {}
  const client = new Client({ name: 'freemix-sdk-check', version: '1.0.0' }, options)
  const wrong = []
  client.onerror = e => wrong.push(e.message)
  await client.connect(spawned(...more))
  return [client, wrong]
}
const tool = async (c, name, args, options) => line === 'v2'
  ? await c.callTool({ name, arguments: args }, options)
  : await c.callTool({ name, arguments: args }, undefined, options)
const call = async (c, method, args = {}) => {
  const got = await tool(c, 'execute', { code: `return await tools.${method}(${JSON.stringify(args)})` })
  return got.isError ? got : { ...got, structuredContent: got.structuredContent.result }
}

const [c, wrong] = await connect()
const version = line === 'v2' ? c.getNegotiatedProtocolVersion() : c.transport._protocolVersion ?? '2025-11-25'
check('the version is the newest that both know', version === (line === 'v1' || mode === 'legacy' ? '2025-11-25' : '2026-07-28'), version)
check('the server names itself', c.getServerVersion()?.name?.toLowerCase().includes('freemix'), c.getServerVersion())
check('it says how to begin', (c.getInstructions() ?? '').includes('show.get'), c.getInstructions())
const can = c.getServerCapabilities()
check('it offers tools, resources and prompts', can.tools && can.resources && can.prompts, can)

// The SDK validates each list against its own schemas, and each tool's output schema when it is called.
const tools = (await c.listTools()).tools
check('there are two tools', tools.map(t => t.name).join() === 'execute,search', tools.map(t => t.name))
check('each tool has a schema and hints', tools.every(t => t.inputSchema.type === 'object' && t.annotations), tools)

const found = await tool(c, 'search', { query: 'show.get', schema: true })
check('search finds the method with its signature and the schema of its answer', found.structuredContent.items[0].path === 'show.get'
  && found.structuredContent.items[0].signature.startsWith('tools.show.get(') && found.structuredContent.items[0].schema.output, found)
const show = (await call(c, 'show.get')).structuredContent
check('a call answers', /^\d+$/.test(show.revision) && show.project, show)
const ran = await tool(c, 'execute', { code: 'const a = await tools.show.get({}); const b = await tools.inputs.list({}); return {r: a.revision, n: b.items.length};' })
check('a program answers', ran.structuredContent.result.r === show.revision && ran.structuredContent.result.n > 0, ran)

const listed = await c.listResources()
check('the resources fit on one page', listed.resources.length > 10 && listed.nextCursor === undefined, listed.nextCursor)
await fails('an unknown cursor', -32602, () => c.listResources({ cursor: 'nowhere' }))
const templates = (await c.listResourceTemplates()).resourceTemplates
check('the templates are listed', templates.some(t => t.uriTemplate === 'freemix://titles/{title}/preview'), templates)
for (const r of listed.resources) {
  const got = (await c.readResource({ uri: r.uri })).contents
  check(`${r.uri} is what the list says`, got.length === 1 && got[0].uri === r.uri && got[0].mimeType === r.mimeType && got[0].text.length > 0, got)
}
const gone = await fails('an unknown resource', version === '2026-07-28' ? -32602 : -32002, () => c.readResource({ uri: 'freemix://nothing' }))
check('and says so', /unknown resource/i.test(gone.message), gone.message)
const prompts = (await c.listPrompts()).prompts
check('there are prompts', prompts.length > 0, prompts)
const needed = Object.fromEntries((prompts[0].arguments ?? []).filter(a => a.required).map(a => [a.name, 'take input 2']))
const prompt = await c.getPrompt({ name: prompts[0].name, arguments: needed })
check('a prompt is made', prompt.messages.length > 0, prompt)
if (version === '2026-07-28') {
  const listening = await c.listen({ resourcesListChanged: true })
  await listening.close()
}

// Pages of a tool.
const first = (await call(c, 'inputs.list', { offset: 0 })).structuredContent
check('a page says how many there are', first.total >= first.items.length, first)

const denied = await call(c, 'switcher.cut', { project: show.project, log: show.log, revision: show.revision, retryKey: 'sdk.denied' })
check('a change without its grant is a tool error with a code', denied.isError === true && denied.structuredContent.code === 'grant_required', denied)
await fails('an unknown tool', -32602, () => tool(c, 'freemix_nothing', {}))
const odd = await tool(c, 'search', { query: 'show.get', extra: 1 }).catch(e => ({ isError: true, structuredContent: { code: String(e.code) } }))
check('an unknown argument is refused', odd.isError === true, odd)
const large = await tool(c, 'execute', { code: 'return 1;' + ' '.repeat(70_000) }).catch(e => ({ isError: true, structuredContent: { code: String(e.code) } }))
check('a program over 64 KiB is refused', large.isError === true, large)
check('and the server goes on', (await call(c, 'show.get')).structuredContent.revision === show.revision)

// Progress and cancellation.
const program = Array.from({ length: 12 }, (_, i) => `const v${i} = await tools.show.get({});`).join('') + 'return v11.revision;'
const steps = []
await tool(c, 'execute', { code: program }, { onprogress: p => steps.push(p.progress) })
await new Promise(done => setTimeout(done, 50))
// The TypeScript SDK hands a notification on one step later than an answer. Progress that arrives in the same read as the
// answer finds its handler gone, and the SDK gives it to onerror instead. Nothing may be missing from the two together.
const LATE = 'Received a progress notification for an unknown token: '
const late = wrong.filter(m => m.startsWith(LATE)).map(m => JSON.parse(m.slice(LATE.length)).params.progress)
check('progress rises once per call', [...steps, ...late].join() === Array.from({ length: 12 }, (_, i) => i + 1).join(), { steps, wrong })
wrong.splice(0, wrong.length, ...wrong.filter(m => !m.startsWith(LATE)))
const stop = new AbortController()
setTimeout(() => stop.abort('enough'), 1)
let answered = false
try { await tool(c, 'execute', { code: program }, { signal: stop.signal }); answered = true } catch { }
check('after a cancelled call the server goes on', (await call(c, 'show.get')).structuredContent.revision === show.revision, answered)
// Progress that was on its way when the call was cancelled is allowed by the protocol.
const unread = wrong.filter(m => !m.startsWith(LATE))
check('the SDK saw no message that it could not read', unread.length === 0, unread)
await c.close()

// Changes, with the grants of this launch.
const [e] = await connect('--project', show.project, '--grant', 'edit', '--grant', 'switch', '--grant', 'graphics-read')
const guard = async key => { const s = (await call(e, 'show.get')).structuredContent; return { project: s.project, log: s.log, revision: s.revision, retryKey: key } }
const mark = `sdk.${line}.${mode}.${process.pid}`
const took = await guard(mark)
const cut = await call(e, 'switcher.cut', took)
check('a change is accepted', cut.structuredContent.accepted === true, cut)
const again = await call(e, 'switcher.cut', took)
check('and acts once', again.structuredContent.command === cut.structuredContent.command, again)
const title = String(900 + process.pid % 90_000)
const made = await call(e, 'designs.create', { title, name: `Strap ${title}`, preset: 'lower_third', width: 1920, height: 1080, ...await guard(mark + '.title') })
check('a title is made', made.structuredContent.accepted === true, made)
const still = (await e.readResource({ uri: `freemix://titles/${title}/preview` })).contents[0]
check('its still is a PNG resource', still.mimeType === 'image/png' && Buffer.from(still.blob, 'base64').subarray(0, 8).equals(PNG), still)
await e.close()

// Versions. The server answers one it does not know with one that it does.
if (line === 'v1') {
  for (const [asked, given] of [['2024-11-05', undefined], ['2025-06-18', undefined], ['2025-11-25', '2025-11-25'], ['2099-01-01', undefined]]) {
    const t = spawned()
    const reply = new Promise(done => { t.onmessage = done })
    await t.start()
    await t.send({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: asked, capabilities: {}, clientInfo: { name: 'old', version: '1' } } })
    const got = await reply
    const answer = got.result?.protocolVersion
    check(`a client of ${asked} gets a version it can judge`, /^\d{4}-\d\d-\d\d$/.test(answer ?? '') && (given === undefined || answer === given), got)
    console.log(`  asked ${asked}, answered ${answer}`)
    await t.close()
  }
}
console.log(`PASS TypeScript ${line} ${mode}: ${count} checks, protocol ${version}, server ${JSON.stringify(c.getServerVersion())}, a cancelled call was ${answered ? 'already answered' : 'stopped'}`)
