// node tools/e2e/room_timing.mjs < pkgs/gateway/room_page.blood
// Run the shipped script, unchanged, with a synthetic page, clock and requests.
// No browser, daemon, external dependency, real timer, file API or network.
import assert from 'node:assert/strict';
import {runInNewContext} from 'node:vm';

process.stdin.setEncoding('utf8');
let source = '';
for await (const chunk of process.stdin) source += chunk;
const script = source.includes('priv const ROOM_SCRIPT:')
    ? source.split('priv const ROOM_SCRIPT: str = r##"')[1].split('"##')[0] : source;
assert.ok(script.includes('follow();watch();'));

function events() {
    const listeners = new Map();
    return {
        addEventListener(name, call) {
            if (!listeners.has(name)) listeners.set(name, []);
            listeners.get(name).push(call);
        },
        emit(name, event = {}) {
            for (const call of listeners.get(name) || []) call(event);
        },
    };
}

// Let both promise queues finish without sleeping or advancing the virtual clock.
async function settle() {
    for (let n = 0; n < 24; n++) await Promise.resolve();
}

function room() {
    let now = 100_000, nonce = 0;
    const nodes = new Map(), timers = new Set(), reads = [], posts = [];
    const window = events(), document = events();
    class Element {
        dataset = {};
        classList = new Set();
        textContent = '';
        attrs = {};
        constructor(id) { this.id = id; }
        querySelector(q) { return get(q); }
        querySelectorAll(q) {
            return this.id === 'pad-live-1' && q === '[data-op]' ? [button('grid-release')] : [];
        }
        closest(q) {
            if (q === '#room [data-op]' && this.dataset.op) return this;
            if (q === '#music' && /^(beat|grid)-/.test(this.dataset.op)) return get('music');
            return null;
        }
        matches(q) {
            return q === ':disabled' && (this.disabled || get('music-desk').disabled);
        }
        setAttribute(k, v) { this.attrs[k] = v; }
        removeAttribute(k) { delete this.attrs[k]; }
    }
    function get(id) {
        if (['page-words', 'list', 'aux'].includes(id)) return null;
        if (!nodes.has(id)) {
            const n = new Element(id);
            n.classList.remove = n.classList.delete;
            n.classList.toggle = (name, on) => on ? n.classList.add(name) : n.classList.delete(name);
            nodes.set(id, n);
        }
        return nodes.get(id);
    }
    function button(op) {
        const b = get('[data-op=' + op + ']');
        b.dataset.op = op;
        return b;
    }
    document.documentElement = {lang: 'en'};
    document.currentScript = {text: script};
    document.getElementById = get;
    document.visibilityState = 'visible';
    get('music').open = true;
    get('music-desk').disabled = true;
    get('grid-when').value = 'now';
    get('room').dataset = {key: 'session-a', link: 'wait', shape: 'show', guides: 'on'};
    button('grid-all').dataset.twice = '1';
    button('grid-release').dataset.padLayer = '1';
    const state = (revision = '9', press = '41') => ({
        at: now, shape: 'show', guides: 'on', free: null, cues: [], cameras: [], stats: [],
        sound: {aux: 0, strips: [], lufs: null},
        view: {inputs: [], overlays: [], stingers: [], mixes: [], outputs: [], bars: [], why: []},
        music: {
            revision, runs: true, tempo: {running: true, setup: {}, now: {milli_bpm: 120000}},
            grid: {output: '4', position: 0, layers: [{group: 'A', opacity: 255}],
                pads: [{layer: 1, column: 1, trigger: 'Hold', input: '3', press, frame: 0}]},
        },
    });
    function fetch(url, init) {
        if (url.startsWith('/room/picture?')) return Promise.resolve({status: 204});
        const post = url === '/room/do';
        assert.ok(post || url.startsWith('/room/state?'));
        return new Promise((resolve, reject) => {
            (post ? posts : reads).push({
                fields: post ? Object.fromEntries(init.body) : {},
                reply(value) { resolve({status: 200, ok: true, json: async () => value}); },
                drop() { reject(new Error('interrupted')); },
            });
        });
    }
    runInNewContext(script, {
        document, window, Element, fetch, URLSearchParams,
        crypto: {getRandomValues: bytes => bytes.fill(++nonce)},
        AbortSignal: {timeout: () => undefined},
        Date: {now: () => now},
        setTimeout(fn, ms) { const timer = {fn, due: now + ms}; timers.add(timer); return timer; },
        clearTimeout: timer => timers.delete(timer),
    });
    return {
        get, button, posts, reads, state, window, document,
        visibility(value) { document.visibilityState = value; document.emit('visibilitychange'); },
        click(op) { document.emit('click', {target: button(op)}); },
        jump(ms) { now += ms; },
        async advance(ms = 200) {
            now += ms;
            for (const timer of [...timers]) if (timer.due <= now && timers.delete(timer)) timer.fn();
            await settle();
        },
        async read(revision, press) {
            assert.equal(reads.length, 1);
            reads.shift().reply(state(revision, press));
            await settle();
        },
    };
}

async function live() {
    const page = room();
    await page.read();
    assert.equal(page.get('room').dataset.link, 'live');
    assert.equal(page.get('music-desk').disabled, false);
    assert.equal(page.button('grid-release').dataset.press, '41');
    return page;
}

// A failed tap, take or release must never become a new press later.
for (const op of ['beat-tap', 'cut', 'grid-release']) {
    const p = await live();
    p.click(op);
    assert.equal(p.posts[0].fields.held, '0');
    p.posts[0].drop();
    await settle();
    await p.advance();
    assert.equal(p.posts.length, 1);
    assert.match(p.get('say').textContent, /No answer/);
}

// A wait acknowledged by the show keeps the exact press and form key.
{
    const p = await live();
    p.click('beat-tap');
    const first = p.posts[0];
    first.reply({wait: true});
    await settle();
    p.get('room').dataset.key = 'session-b';
    await p.advance();
    assert.deepEqual(p.posts[1].fields, {...first.fields, held: '1'});
    p.posts[1].reply({ok: true, frame: 71, revision: 10});
    await settle();
    assert.equal(JSON.parse(p.get('room').dataset.receipt).frame, 71);
    assert.equal(p.button('beat-tap').attrs['aria-busy'], undefined);
}

// Both short and long absences require a new reading, even if a previous
// poll finishes after the tab is visible again. A held key cannot cross it.
for (const ms of [5, 5000]) {
    const p = await live(), target = p.button('beat-tap');
    p.document.emit('keydown', {key: ' ', target});
    await p.advance();
    p.visibility('hidden');
    assert.equal(p.get('music-desk').disabled, true);
    p.jump(ms);
    p.visibility('visible');
    await p.read('10');
    assert.equal(p.get('room').dataset.link, 'lost');
    p.click('cut');
    assert.equal(p.posts.length, 0);
    await p.advance();
    await p.read('11');
    assert.equal(p.get('music-desk').dataset.revision, '11');
    p.click('beat-tap');
    assert.equal(p.posts.length, 0);
    p.document.emit('pointerdown', {target});
    p.click('beat-tap');
    assert.equal(p.posts[0].fields.revision, '11');
}

// A delayed POST reply cannot restore a connection or replace its receipt.
{
    const p = await live();
    p.click('cut');
    p.window.emit('offline');
    p.posts[0].reply({ok: true, state: p.state(), frame: 90});
    await settle();
    assert.equal(p.get('room').dataset.link, 'lost');
    assert.equal(p.get('room').dataset.receipt, undefined);
    await p.advance();
    await p.read('12');
    assert.equal(p.get('room').dataset.link, 'live');
    assert.equal(p.posts.length, 1);
}

// A queued press does not resume across a disconnect or a page suspension.
for (const event of ['offline', 'pagehide']) {
    const p = await live();
    p.click('beat-tap');
    p.posts[0].reply({wait: true});
    await settle();
    p.window.emit(event);
    await p.advance();
    assert.equal(p.posts.length, 1);
    assert.equal(p.button('beat-tap').attrs['aria-busy'], undefined);
}

// Focus loss cancels confirmation. A replaced Hold voice cannot be released.
{
    const p = await live();
    p.click('grid-all');
    assert.ok(p.button('grid-all').classList.has('armed'));
    p.window.emit('blur');
    p.click('grid-all');
    assert.equal(p.posts.length, 0);
    p.document.emit('pointerdown', {target: p.button('grid-release')});
    await p.advance();
    await p.read('9', '42');
    p.click('grid-release');
    assert.equal(p.posts.length, 0);
    p.click('grid-release');
    assert.equal(p.posts[0].fields.press, '42');
}

// Closing and reopening the panel cannot revive an older clock reading.
{
    const p = await live(), target = p.get('music');
    await p.advance();
    for (const open of [false, true]) {
        target.open = open;
        p.document.emit('toggle', {target});
    }
    await p.read('10');
    assert.equal(p.get('music-desk').disabled, true);
    await p.advance();
    await p.read('11');
    assert.equal(p.get('music-desk').disabled, false);
    p.jump(2500);
    p.click('cut');
    assert.equal(p.get('room').dataset.link, 'lost');
    assert.equal(p.posts.length, 0);
}

// Adjacent high targets round to the same Number. Keep both the destination
// and the revision exact through status lookup, confirmation and submission.
{
    const p = room(), slot = '18446744073709551615', other = '18446744073709551614';
    assert.equal(Number(slot), Number(other));
    const stop = p.button('stream-stop');
    Object.assign(stop.dataset, {slot, twice: '1'});
    const update = async revision => {
        const s = p.state();
        s.view.revision_text = revision;
        const output = {kind: 'stream', slot: Number(slot), slot_text: slot, wanted: true, state: 'live'};
        s.view.outputs = [output];
        s.outs = [
            {...output, slot_text: other, bitrate_kbps: 9182},
            {...output, latency_ms: 750, srt: {
                role: 'listener', video_codec: 'hevc', encrypted: true, queued_ms: 81, audio_tracks: 3,
            }},
        ];
        p.reads.shift().reply(s);
        await settle();
    };
    await update(other);
    const summary = p.get('.now').textContent;
    assert.match(summary, /SRT Listener.*HEVC.*Encryption configured.*3 audio tracks.*750 ms.*81 ms/);
    assert.ok(!summary.includes('9182'));
    p.click('stream-stop');
    assert.ok(stop.classList.has('armed'));
    await p.advance();
    await update(slot);
    p.click('stream-stop');
    assert.equal(p.posts.length, 0);
    assert.ok(!stop.classList.has('armed'));
    p.document.emit('pointerdown', {target: stop});
    stop.dataset.slot = other;
    p.click('stream-stop');
    assert.equal(p.posts.length, 0);
    stop.dataset.slot = slot;
    p.click('stream-stop');
    p.click('stream-stop');
    assert.equal(p.posts.length, 1);
    assert.equal(p.posts[0].fields.slot, slot);
    assert.equal(p.posts[0].fields.revision, slot);
}

console.log('Control room timing, stream identity and reconnect checks passed.');
