# Agent evaluation

Ten read-only questions for an agent that uses `freemix-cli`. Each needs at least two calls and has one
exact answer. The tests in `apps/freemix-cli/agent_evaluation_tests.blood` run the same programs.

## Setup

- The answers hold only for the test show: `DtMemory(dt_show())` from `apps/freemix-cli/desk_tests.blood`.
  Another show gives other answers.
- The show has four cameras, with input 1 on Program and input 2 on Preview, and one list of three cues.
  It is at revision 5. The in-memory daemon adds an ISO lane for input 2 and one feed source, `scores`.
- Each test starts a new daemon and sends the program on standard input to `agent_cli`, as
  `freemix-cli code --control 127.0.0.1:9`. No socket is opened.
- The access token is a test value in the simulated environment. There is no `--project` and no `--grant`,
  so every write is refused.

Give the agent only the question and the commands `agent search`, `agent call` and `code`. Compare its answer
with the JSON in `result`. The program is one way to get there, not the only one.

Each test also checks the number of calls, that `completed` is empty, and that the daemon received no
command and is still at revision 5. One more test finds every method used through offline `agent search`.

To run the tests, from `blood/`:

```sh
blood test --engine vm --db "$TMPDIR/blood-db-agent-eval" apps/freemix-cli -k "agent evaluation:"
```

### With a real daemon

`tools/e2e/agent_evaluation.sh` puts the same ten programs to a real `freemixd --sim` over TCP. It first adds
a title, `Name strap`, and the list of three cues, then works out each expected answer from single `agent call`
reads. That show differs from the test show, so six answers do too:

| Question | Answer there | Why |
| --- | --- | --- |
| 4 | the program stops with `code_stopped` | ISO lanes need `--native-media`, so `iso.lanes` is empty |
| 5 | `4` | the title has a strip too |
| 7 | `["Camera 3","Camera 4","Name strap"]` | the title is free |
| 8 | `"2"` | two edits prepared the show |
| 9 | `[]` | no data feeds were granted at launch |
| 10 | `["Name strap",0]` | the title is the last input |

### With real media

`tools/e2e/agent_show.sh` gives agents a native `freemixd` with three FFmpeg cameras over RTSP, ISO files, replay, a
data feed and a Program recording. An agent is one `freemix-cli mcp` session that sends Code Mode programs. The
cameras draw their picture numbers and each has a tone, so the recorded files say what happened, not the agent.

| Task | What decides |
| --- | --- |
| Recover from a refusal: capture an event without marks, read `reason: marks_missing`, mark, capture | the daemon has one event more |
| Put that event on Program | the recording shows camera 101 again, moving, after its live picture |
| Make an ISO take of its own | one whole file for each camera, with the pictures of that time |
| Look at row 2 of a feed, then move the title to it | the title on Program looks like one that was typed by hand |
| Lower a fader by 12 dB | the camera's tone in the recording is 12 dB lower |

The ten questions are then put to this show too. There, question 4 has an ISO lane to name, and question 10 stops
with `code_stopped`, because the inputs fill more than two pages.

## Questions

### 1. The next cut

If the operator presses Cut now, which input leaves Program and which one replaces it? Answer as
`NEW replaces OLD`.

The show gives only IDs; the names are in the input list.

```js
const s = await fm.show.get({});
const { items } = await fm.inputs.list({});
const next = items.find(i => i.id === s.preview);
const now = items.find(i => i.id === s.program);
return `${next.name} replaces ${now.name}`;
```

Answer: `"Camera 2 replaces Camera 1"` (2 calls)

### 2. The standby cue

Which cue would GO fire, and which input would its cut put on air? Answer as `Cue ID: INPUT NAME`.

The list names the standby cue, the cue's steps say it cuts, and a cut takes the show's preview.

```js
const { lists } = await fm.cues.list({});
const ready = lists.find(l => l.standby != null);
const sheet = await fm.cues.get({ list: ready.list });
const cue = sheet.cues.find(c => c.cue === ready.standby);
if (!cue.steps.includes('cut')) throw new Error('the standby cue does not cut');
const s = await fm.show.get({});
const input = await fm.inputs.get({ input: s.preview });
return `Cue ${cue.cue}: ${input.name}`;
```

Answer: `"Cue 1: Camera 2"` (4 calls)

### 3. A cue that edits the project

Which cue needs project editing rights, and which kind of step does it have? Answer as `[cue ID, step]`.

Rights are listed per cue, and the list ID has to be found first.

```js
const { lists } = await fm.cues.list({});
const sheet = await fm.cues.get({ list: lists[0].list });
const cue = sheet.cues.find(c => c.needs.edit);
return [cue.cue, cue.steps.join('+')];
```

Answer: `["3","title-text"]` (2 calls)

### 4. The ISO camera

Which input has an ISO recording lane, is it on Program, on Preview or idle, and what is the lane doing?
Answer as `[name, place, lane state]`, where place is `program`, `preview` or `idle`.

The ISO desk knows only the input ID; the name and tally come from the input.

```js
const iso = await fm.iso.status({});
const lane = iso.lanes[0];
if (!lane) throw new Error('no input has an ISO lane');
const input = await fm.inputs.get({ input: lane.input });
return [input.name, input.live ? 'program' : input.preview ? 'preview' : 'idle', lane.state];
```

Answer: `["Camera 2","preview","off"]` (2 calls)

### 5. Strips closed by follow video

How many unmuted strips are closed only because they follow video and their input is not on Program or a live
overlay?

The mixer has the follow setting; the show and overlays say what is on air.

```js
const s = await fm.show.get({});
const overlays = await fm.overlays.list({});
const mixer = await fm.mixer.get({});
const shown = overlays.items.filter(o => o.active).map(o => o.source);
return mixer.strips.filter(t => !t.muted && t.follow_video && t.input !== s.program && !shown.includes(t.input)).length;
```

Answer: `3` (3 calls)

### 6. What recording can be confirmed

How many program recorders are requested, how many have a fresh runtime report, and what is the ISO take
state? Answer as `[requested, reported, ISO state]`.

A missing report does not mean a stopped recorder, so requests and reports are counted apart.

```js
const out = await fm.outputs.get({});
const iso = await fm.iso.status({});
const requested = out.recorders.filter(r => r.requested).length;
const reported = out.recorders.filter(r => r.state != null).length;
return [requested, reported, iso.state];
```

Answer: `[0,0,"off"]` (2 calls)

### 7. Inputs that are free

Which inputs are on no mix, on or queued for no overlay, and have no ISO lane? Give their names in list order.

No single method knows every use of an input.

```js
const { items } = await fm.inputs.list({});
const mixes = await fm.mixes.list({});
const overlays = await fm.overlays.list({});
const iso = await fm.iso.status({});
return items
  .filter(i => !mixes.items.some(m => m.program === i.id || m.preview === i.id))
  .filter(i => !overlays.items.some(o => o.source === i.id || o.queue.includes(i.id)))
  .filter(i => !iso.lanes.some(l => l.input === i.id))
  .map(i => i.name);
```

Answer: `["Camera 3","Camera 4"]` (4 calls)

### 8. One revision across the desks

Do the show, cue, clock, feed, audio bus and script desks describe the same revision of the same project?
Give that revision, or `mixed`.

Each call is its own session, so a combined answer is only safe when the identities agree.

```js
const s = await fm.show.get({});
const cues = await fm.cues.list({});
const clocks = await fm.clocks.list({});
const feeds = await fm.feeds.sources({});
const buses = await fm.mixer.buses({});
const scripts = await fm.scripts.list({});
const same = [cues, clocks, feeds, buses, scripts].every(d =>
  d.project === s.project && d.log === s.log && d.revision === s.revision);
return same ? s.revision : 'mixed';
```

Answer: `"5"` (6 calls)

### 9. A feed that nothing uses

Which fresh data sources are not used by any title mapping? Give their IDs.

The source list does not say who uses a source.

```js
const { sources } = await fm.feeds.sources({});
const { mappings } = await fm.feeds.mappings({});
return sources
  .filter(f => f.status === 'fresh' && !mappings.some(m => m.source === f.source))
  .map(f => f.source);
```

Answer: `["scores"]` (2 calls)

### 10. The last input by page

Reading inputs three at a time, what is the last input called, and where is its fader in thousandths of a dB?
Answer as `[name, gain]`.

The second page starts at `next`, and the fader is on the mixer.

```js
const first = await fm.inputs.list({ limit: 3 });
const second = await fm.inputs.list({ limit: 3, offset: first.next });
if (second.next != null) throw new Error('there are more pages');
const last = second.items.at(-1);
const mixer = await fm.mixer.get({});
return [last.name, mixer.strips.find(t => t.input === last.id).gain_millidb];
```

Answer: `["Camera 4",0]` (3 calls)

## Limits

- In the tests, the daemon is a model. It uses the real wire codec, show state and most desk projections, but its
  ISO lane and feed source are fixed test rows.
- The show has no clocks, scripts, streams, feed mappings or overlays on air, so some checks pass over
  empty lists.
- Graphics and replay methods are not covered, because the model daemon does not answer them.
- The tests check the programs and answers. They do not score a language model.
