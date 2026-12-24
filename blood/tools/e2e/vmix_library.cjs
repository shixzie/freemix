// Runs node-vmix 1.7.1, a published vMix TCP library, against FreeMix as its own examples use it.
// Usage: run.cjs TCP_PORT
const { ConnectionTCP } = require('node-vmix')
const { XmlApi } = require('vmix-js-utils')
const port = Number(process.argv[2])
const connection = new ConnectionTCP('127.0.0.1', { port })
const seen = { tally: [], xml: [], activators: [], data: [], version: [] }
for (const kind of Object.keys(seen)) connection.on(kind, (message) => seen[kind].push(message))
const fail = (what) => {
  console.log(`FAIL node-vmix: ${what}`, JSON.stringify(seen).slice(0, 1200))
  process.exit(1)
}
connection.on('error', (error) => fail(String(error)))
const until = async (what, test) => {
  for (let i = 0; i < 1000; i++) {
    if (test()) return
    await new Promise((done) => setTimeout(done, 5))
  }
  fail(what)
}
const document = async () => {
  seen.xml.length = 0
  await connection.send('XML')
  await until('the state document', () => seen.xml.length > 0)
  return seen.xml.at(-1)
}
const main = async () => {
  await until('connects', () => connection.connected())
  await until('the greeting', () => seen.version.length > 0)
  if (!seen.version[0].startsWith('29.')) fail('the version it read')
  await connection.send('SUBSCRIBE TALLY')
  await until('the tally', () => seen.tally.length > 0)
  const first = seen.tally.at(-1)
  await connection.send({ Function: 'PreviewInput', Input: 2 })
  await until('Preview on its tally', () => seen.tally.at(-1)[1] === '2')
  await connection.send('SUBSCRIBE ACTS')
  // Its example send-commands/multiple.js: three commands in one go.
  await connection.send([
    { Function: 'SetText', Input: 'MyTitle', SelectedName: 'TitleField', Value: 'Updated text!' },
    { Function: 'OverlayInput1In', Input: 3 },
    { Function: 'Cut' },
  ])
  await until('Program on its tally', () => seen.tally.at(-1)[1] === '1')
  const xml = await document()
  const parsed = XmlApi.DataParser.parse(xml)
  const inputs = XmlApi.Inputs.map(XmlApi.Inputs.extractInputsFromXML(parsed))
  const title = inputs.find((input) => input.title === 'MyTitle')
  const words = title && title.fields && Object.values(title.fields).some((field) => (field.value ?? field) === 'Updated text!')
  if (!words) fail(`the inputs it parsed: ${require('node:util').inspect(title ?? inputs, { depth: 3 }).slice(0, 900)}`)
  const overlays = XmlApi.OverlayChannels.extract(parsed)
  if (Object.keys(overlays).length !== 8 || overlays[1].inputNumber !== 3 || overlays[2].inputNumber !== null) fail(`the overlays it parsed: ${JSON.stringify(overlays)}`)
  await connection.send([{ Function: 'OverlayInput1Off' }, { Function: 'Cut' }])
  await until('Program is as before', () => seen.tally.at(-1)[0] === first[0])
  console.log(`PASS node-vmix 1.7.1: greeting, tally ${first} and its changes, three commands in one go, and ${inputs.length} inputs through vmix-js-utils`)
  process.exit(0)
}
main().catch((error) => fail(error.stack))
