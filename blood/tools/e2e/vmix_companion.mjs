// Runs Bitfocus Companion's own vMix module against FreeMix. Its connection,
// XML, activator and action code is used as published; only the program around
// a module, which would show buttons, is stood in for here.
// Usage: vmix_companion.mjs DIST TCP_PORT [probe | daemon | follow PROGRAM PREVIEW | full PROGRAM PREVIEW]
// `probe` and `daemon` expect the show of the one or the other. `follow` waits
// for the server to go and come back, and then for that Program and Preview.
// `full` does the same where others hold every place when it comes back.
import { pathToFileURL } from 'node:url'
const [dist, port, mode] = [process.argv[2], Number(process.argv[3]), process.argv[4] ?? 'probe']
const load = (name) => import(pathToFileURL(`${dist}/${name}.js`).href)
const { TCP } = await load('tcp')
const { VMixData } = await load('data')
const { Activators } = await load('activators')
const { getActions } = await load('actions/actions')
const { AudioPresets } = await load('audioPresets')
const { Variables } = await load('variables/variables')
const { defaultConfig } = await load('config')

const feedbacks = new Set()
const statuses = []
// What its buttons can show.
const shown = {}
const instance = {
  config: { ...defaultConfig(), host: '127.0.0.1', tcpPort: port, apiPollInterval: 100, replayPollInterval: 0, connectionErrorLog: true },
  apiProcessing: { hold: false, holdCount: 0, request: 0, response: 0, parsed: 0, feedbacks: 0, variables: 0 },
  routingData: { audio: {}, bus: 'Master', layer: { destinationInput: null, destinationLayer: null }, mix: 1 },
  connected: false,
  setVariableDefinitions() {},
  setVariableValues: (values) => Object.assign(shown, values),
  startTime: new Date(),
  updateStatus: (status) => statuses.push(status),
  checkFeedbacks: (...ids) => ids.forEach((id) => feedbacks.add(id)),
}
instance.data = new VMixData(instance)
instance.activators = new Activators(instance)
instance.variables = new Variables(instance)
instance.audioPresets = new AudioPresets(instance)
instance.tcp = new TCP(instance)
const actions = getActions(instance)

const fail = (what, seen) => {
  console.log(`FAIL Companion: ${what}`, JSON.stringify(seen)?.slice(0, 800))
  process.exit(1)
}
const until = async (what, test, ms = 5000) => {
  const end = Date.now() + ms
  while (Date.now() < end) {
    if (test()) return
    await new Promise((done) => setTimeout(done, 5))
  }
  fail(what, { mix: instance.data.mix.slice(0, 2), status: instance.data.status, inputs: instance.data.inputs.length, statuses })
}
const act = (id, options) => {
  if (!actions[id]) fail(`it has no action ${id}`, Object.keys(actions))
  return actions[id].callback({ actionId: id, options }, {})
}
const input = (number) => instance.data.inputs.find((item) => item.number === number)

instance.tcp.init()
await until('connects and reads the document', () => instance.connected && instance.data.loaded && instance.data.inputs.length > 0)
const data = instance.data
const list = data.inputs.find((item) => item.list)
const title = data.inputs.find((item) => item.type === 'GT')
if (data.majorVersion !== 29 || data.inputs.length !== (mode === 'probe' ? 11 : 5) || data.overlays.length !== 8 || data.transitions.length !== 4) fail('the document it read', data)
if (mode === 'probe' && (list?.list.length !== 3 || !list.list[0].selected || Number.isNaN(list.totalDuration))) fail('the list it read', list)
if (!title?.text?.[0]?.name.endsWith('.Text') || !input(1).audioBusses?.M || !data.getAudioBus('master')) fail('the inputs it read', data.inputs)
console.log(`PASS Companion reads FreeMix as vMix ${data.version}: ${data.inputs.length} inputs, ${list ? 'a list, ' : ''}a title, buses, transitions`)

if (mode === 'full') {
  const [program, preview] = [Number(process.argv[5]), Number(process.argv[6])]
  await until('Program and Preview before', () => data.mix[0].program === program && data.mix[0].preview === preview)
  console.log('READY')
  await until('sees the connection close', () => !instance.connected, 60000)
  data.mix[0].program = data.mix[0].preview = 0
  await until('dials again', () => instance.connected && instance.apiProcessing.hold, 60000)
  console.log('WAITING')
  await until('Program and Preview after', () => data.mix[0].program === program && data.mix[0].preview === preview, 60000)
  console.log('POLLED')
  // Not one answer alone: it goes on, and its buttons work.
  await act('programCut', { input: '1', mix: 1 })
  await until('its lamp after a cut', () => data.mix[0].program === 1)
  console.log('PASS Companion: came back to a full listener, waited there, and polls and cuts again since the others have left')
  process.exit(0)
}

if (mode === 'follow') {
  const [program, preview] = [Number(process.argv[5]), Number(process.argv[6])]
  await until('Program and Preview before', () => data.mix[0].program === program && data.mix[0].preview === preview)
  console.log('READY')
  await until('sees the connection close', () => !instance.connected, 60000)
  // Only a new document may fill these in again.
  data.mix[0].program = data.mix[0].preview = 0
  // An answer that will never come must not hold up its polling.
  await until('connects again', () => instance.connected, 60000)
  await until('Program and Preview after', () => data.mix[0].program === program && data.mix[0].preview === preview, 10000)
  await act('programCut', { input: '1', mix: 1 })
  await until('its lamp after a cut', () => data.mix[0].program === 1)
  console.log(`PASS Companion: saw the daemon go, connected again by itself, read Program ${program} and Preview ${preview}, and cut`)
  process.exit(0)
}

// From here on only activators may tell it of a change of Program.
instance.config.apiPollInterval = 0
instance.tcp.initXMLPolling()
await new Promise((done) => setTimeout(done, 300))
const times = []
for (let n = 0; n < 100; n++) {
  const next = n % 2 === 0 ? 2 : 1
  const start = performance.now()
  await act('programCut', { input: String(next), mix: 1 })
  while (data.mix[0].program !== next) {
    if (performance.now() - start > 3000) fail(`cut ${n + 1}`, data.mix[0])
    await new Promise((done) => setImmediate(done))
  }
  times.push(performance.now() - start)
  await new Promise((done) => setTimeout(done, 7))
}
if (!feedbacks.has('inputLive')) fail('its Program lamp', [...feedbacks])
times.sort((a, b) => a - b)
console.log('PASS Companion: 100 of its cut actions came back through its activator code')
console.log(`LATENCY Companion action to Program lamp: median ${times[50].toFixed(1)} ms, worst ${times[99].toFixed(1)} ms`)

instance.config.apiPollInterval = 100
instance.tcp.initXMLPolling()
await act('overlayFunctions', { type: 'In', overlay: 2, input: '2', mix: [1] })
await until('its overlay action', () => data.overlays[1].input === 2)
await act('overlayFunctions', { type: 'Off', overlay: 2, input: '2', mix: [1] })
await until('its overlay off action', () => data.overlays[1].input === null)
await act('transitionMix', { mix: 1, functionID: 'Cut', duration: '0', input: '' })
await until('its transition action', () => data.mix[0].program === 2)
await act('programCut', { input: '1', mix: 1 })
await until('back to camera 1', () => data.mix[0].program === 1)
instance.tcp.sendCommand('FUNCTION PreviewInput Input=2')
await until('preview', () => data.mix[0].preview === 2)
console.log('PASS Companion: its overlay and transition actions change what it reads back')
if (statuses.at(-1) !== 'ok') fail('its connection status', statuses)
process.exit(0)
