# Live visuals

The project stores the design, normalized controls, clock setup and clip grid.
Each machine supplies its own file and device grants. A saved show cannot
authorize itself to run a plug-in, listen to a lighting desk or open a MIDI port.

Use the daemon, CLI and Studio from the same checkout. The control examples
assume an authorized local connection and a disposable show. Substitute the
input, layer, scene and bus IDs of that show. Keep credentials out of command
arguments. The [test record](TEST-RUNS.md) distinguishes completed probes
from integrated and hardware checks still to run.

## Beat launches and clips

In Studio open Clocks, then Clips. One colour input hosts the four-layer,
eight-column deck. Bind an input to a cell, choose a launch mode, and
select the layer's blend, group and opacity. A column starts together.
A missing last clip must leave every previous voice in that column intact.
Choose another clip or stop the layer to end a voice. A hold release uses the
press ID so it cannot stop a newer press.

This example uses input 4 as the deck, inputs 1 and 2 as material, and the
first two layers. Choose the deck as Preview before taking it to Program.

```sh
desk=127.0.0.1:19090
freemix-cli remote "$desk" clock tempo 120 beats=4 bars=4
freemix-cli remote "$desk" clock grid output 4
freemix-cli remote "$desk" clock grid bind 1 1 1
freemix-cli remote "$desk" clock grid bind 2 1 2
freemix-cli remote "$desk" clock grid mix 2 b normal
freemix-cli remote "$desk" clock beat arm beat column 1
freemix-cli remote "$desk" clock grid crossfade 128
freemix-cli remote "$desk" clock list --json
```

Read `tempo`, `launches` and `clip_grid` in the clock response.
The grid includes voices and per-input issues. The launch is a reservation
for one future frame. A changed source, clock loss or a late reader can
cancel it. Reopen restores the grid with no active presses or pending launch.
A physical MIDI clock also needs the daemon's `--tempo-midi NAME` grant.
Set clock input with `clock tempo 120 midi=in` and turn off with
`clock tempo off`.

## Modulating a layer

In the layer designer choose Modulation. Set a target, signal, amount and
range. Beat cycles use the transport. Milliseconds use the show frame
clock. Choose Listen to, Trim and Auto gain for a sound-driven route.
For a project bus choose its number and name. In JSON use
`{"Bus":{"bus":3}}` for project bus 3, distinct from `{"Aux":{"bus":3}}`
for Aux C. The meter follows processing and the bus fader before output
fades and mix-minus. Program follows the fade to black.
The analysis is shared by layers with the same selection and gain. Mute
a route to inspect the unmodified value. Remove a route to discard it.
The show allows 64 routes, four per target and four distinct analyses.

For the CLI agent, read `scenes.layers` first and take the current
project, log and revision from the daemon. `scenes.setModulation` replaces
the complete settings for one layer. Carry forward any existing routes,
audio and visual controls you want to keep. Supply the usual edit metadata
and a fresh retry key with the scene and layer IDs. The following is the
`modulation` argument only.

```json
{
  "routes": [
    {"target": "opacity", "source": "Level", "amount": 500000, "fall_ms": 80}
  ],
  "audio": {"tap": "Program", "trim": 1000000, "follow": false}
}
```

Values are millionths. The example adds up to half the opacity range to
the layer's saved opacity. You can also choose Master, Monitor, an aux
from 1 to 7, or a strip by input ID. A failed audio block contributes
nothing. The recorded samples, meter history and smoothed offsets stay
out of the journal. To remove the complete selection use `scenes.clearLayer`
with property `modulation`.

### Choosing a layer target

The designer lists targets for controls that exist on this layer.
Adjust placement with `x`, `y`, `width`, `height`, `scale`, `rotation`,
`tilt`, `anchor_x`, `anchor_y` and `z_order`. Equal stack positions keep
their scene order. Crop, mask, matte and key controls use the same
sampling clock as opacity and colour grades.

- `matte.0.x` addresses the first matte point's horizontal coordinate.
- `effect.0.brightness_contrast.0` changes brightness on a brightness
  and contrast effect in slot zero. Its second control ends in `.1`.
- `key_light_wrap` affects the keyed edge. `key_light_wrap_width`
  sets the reach.
- `grade_luma_saturation_16` selects the last luma saturation knot.

Slots and points start at zero. Use the exact effect kind and control
number. Before removing or replacing a target, remove the routes that
reference it. Lock the layer to compare with the base motion. A missing
reading or a stale frame cannot keep the last live offset in force.

## Approving a visual effect

The current helper uses Linux OpenGL and 8-bit native media. Use an
operator-selected folder and inspect it with the FX probe before granting
a file. The [helper test](tools/e2e/effects_helper.sh) shows the scan
arguments and an image grant. The scan tries each file in a separate
time-limited process.

Use a private directory outside the project. The grant below binds one
file to scene 45, layer 1 showing input 52. Replace the example paths and
IDs. The optional software flag requests software rendering.

```json
{
  "version": 1,
  "program": "/opt/freemix/bin/freemix-fx-host",
  "slots": [
    {
      "key": "wash",
      "scene": 45, "layer": 1, "input": 52,
      "folder": "/opt/show/effects", "leaf": "wash.fs",
      "inputs": 1, "audio": "Program", "software": true
    }
  ]
}
```

Use mode 0600 for the JSON file. Start the native daemon with
`--visual-plugins /absolute/path/to/visuals.json`. Grant at most four
different layers. Use zero inputs for a generator, one for a filter, or
two with `other` set to the second approved input ID for a mixer. The
layer's ordinary input supplies its plain picture when needed. Replacing
an input invalidates its grant. For an ISF file, `images` lists approved
PNG or JPEG file names in that directory. Optional `follow: true` also
allows edits to those named ISF resources. A candidate must compile and
warm up before replacing the previous renderer.

Use 1–30 ASCII letters, digits, hyphens or underscores for the key.
In the Visual plug-in section set the key, enable it, and choose the
zero-based control index and its base percentage. Use default removes
that override. Clear any modulation targeting the index first. The saved
settings below send Program audio, put control 0 at 20% and add up to
50% according to level.

```json
{
  "routes": [{"target": "fx.0", "source": "Level", "amount": 500000}],
  "visual": {
    "key": "wash", "on": true, "sound": true,
    "values": [{"index": 0, "millionths": 200000}]
  }
}
```

The daemon submits only a rendered layer at the approved size. At the
next frame it uses the result tagged for the previous input picture or
the plain picture of that same moment. It discards late or mismatched
replies. A missing grant leaves the layer plain. `stats.get` reports the
slot, delay in frames, processed, plain and stale counts, elapsed time,
reloads and refused edits. The `show.visual_state` values 0 through 6 mean
starting, warming, on, slow, waiting, disabled and closed. A missing
selection appears under `show.visual_missing`. Check the reported key,
the local grant and the exact layer input. If a worker is disabled,
switch the effect off, apply the correction, then switch it back on.
The worker warms up again. Unrelated show edits leave it disabled.
A grant change needs a daemon restart.

### Recalling a single control

In Studio's Cue Editor choose **Visual control** and enter
`45/1/wash/0` for scene 45, layer 1 and control 0 of `wash`. Enter a
value from 0 to 1 with up to six decimal places. A cue sheet agent step
for the same address at half strength is

```json
{"kind":"visual","scene":"45","layer":"1","key":"wash","index":0,"millionths":500000}
```

An Admin can fire the saved cue from the Room page or send
`remote HOST:PORT cue go LIST CUE --as-admin`. To use a shortcut, save
`shortcut add 92 Half do visual:45:1:wash:0:500000` and invoke
`remote HOST:PORT shortcut run 92 --as-admin`. The author needs project
edit rights. The caller needs both edit and transition rights, including
for steps after waits. Project and input locks still apply. A missing
control or renamed selection stops the recall. No step adds a value,
enables an effect, changes a route or grants a plug-in.

An administrator can also assign a MIDI device **Visual controls**
access on Studio's controller page. Learn a button and enter
`visual.45.1.wash.0.500000` in **Another target**. The corresponding
local file for `--control-surface` is

```json
{
  "version": 1,
  "devices": [{"id":"v","midi":"Visuals","role":"graphics"}],
  "buttons": [{"device":"v","control":"note.1.60","action":"visual.45.1.wash.0.500000"}]
}
```

Replace `Visuals` with the exact MIDI name. A press sends that one value
at the observed show revision. Holding the button sends no more edits.
This device has no mixer, replay or general shortcut authority. An
ordinary Operator device cannot fire an edit through a shortcut.

### Publishing an input or replacing a fade

The local slot's optional `point` defaults to `"Layer"`. It can also
route an approved generator or mixer to the switcher. Its scene and
layer continue to hold the enable switch, audio selection and controls.
The layer must reference the approved input.

- Set `"point":"Input"` and `"inputs":0` to publish the generator as
  a color input. Reserve that input for the generator. A clip grid
  cannot own the same input. Select it on Preview to check it, then
  take it to Program. An unavailable frame reveals its plain color.
- Set `"point":{"Transition":{"mix":1,"progress":0}}`, `"inputs":2`
  and `"other":53` to replace a Fade on mix 1 from the approved input
  to input 53. The switcher sets normalized control 0 from the transition
  position, including a manual T-bar. The reverse direction, a different
  pair, other transition styles and other mixes keep their normal behavior.
  Either endpoint shows its own source. A missed intermediate picture
  uses the ordinary fade of the same two frames.

Each slot has a separate control layer. Keep generators and transitions
on different layers even if they reference the same color input. The
local grant never follows an input number into a replacement source.
Each helper stage adds one frame while active. A generator feeding
a mixer therefore contributes a picture from two ticks earlier.

## Displays and lighting

Pin a display by ID before opting it into guides or projection. Check
the test grid, masks and edge blend on that display. Keep a clean
Program recording beside it for comparison. A fallback panel must
never inherit the selection.

Lighting is off until the daemon receives `--lighting FILE`. Keep this
file outside project bundles. Grant one local IPv4 bind endpoint and a
specific peer for each Art-Net or sACN port. Use a test universe isolated
from fixtures for the initial check. The [two-port example](tools/e2e/lighting.py)
shows the 16-byte sACN sender ID, 16-bit level, learned mute, blackout
channel and pixel rectangle. A blackout gate starts dark, passes only
a fresh low signal and returns to dark when that signal disappears.
An sACN source is lost after 2.5 s without a packet. An Art-Net source is
lost after 10 s, because Art-Net lets a desk at rest repeat its levels only
about every 4 s. Until then the gate stays as the desk left it.
While a source is present, the last position of each granted fader and
mute reaches the mixer, also when somebody else edits the show or its
disk is slow. If a person sets the same fader or mute after the desk did,
while the desk's position still waits, the person's setting stays until
the desk moves that control again. What counts is the order in which both
reach the daemon, not the order in which a slow disk lets them through.
What still waits is dropped when its source is lost or another takes
over, and when the show no longer has the strip.
A shortcut press is dropped after 150 ms or after another edit.

### Several desks

A `receive` row without `peers` hears one desk only: the port's `peer`, and
only from that address and that port. To hear up to four desks, whatever
port they send from, name them in the row:

```json
{"version": 1, "ports": [
  {"protocol": "Sacn", "bind": "192.0.2.5:5568", "receive": [
    {"universe": 42, "peers": ["192.0.2.10", "192.0.2.11"], "multicast": true,
     "controls": [{"channel": {"coarse": 1}, "target": "gain.master"}]}]},
  {"protocol": "ArtNet", "bind": "192.0.2.5:6454", "polls": "192.0.2.255", "receive": [
    {"universe": 20, "peers": ["192.0.2.10"],
     "controls": [{"channel": {"coarse": 1}, "target": "mute.master"}]}]}]}
```

- **One desk is live, the others stand by.** Levels are never merged,
  because the channels are positions of faders, mutes and buttons. The
  highest sACN priority counts, and at the same priority the desk that is
  named first. Art-Net has no priority, so the order of the names alone
  decides. sACN priority for single channels (start code DD) is ignored,
  and the daemon's standard error says so once. A channel that a desk marks
  as not its own still counts with the level that the desk sends there.
  For two desks that work at the same time, use two universes. FreeMix
  handles four desks for each universe and two sources (sACN senders or
  Art-Net physical ports) for each desk.
- **A takeover moves no fader, mute or shortcut.** The next desk is live
  when the first one is lost (sACN 2.5 s, Art-Net 10 s without a packet),
  or at once when an sACN desk ends its stream. A control acts when it is
  moved. The better desk is live again as soon as it sends.
- An Art-Net desk that starts again is heard after at most 1 s, or with its
  first packet if it was silent for longer. That packet moves no fader,
  mute or shortcut, unless its number happens to follow the last one from
  before: then nothing shows that the desk started again.
- **The blackout channel is the exception.** It always follows the desk
  that is live. If the first desk holds the blackout and fails, a backup
  whose channel is low brings the picture back, and one whose channel is
  high makes it dark. **Let the backup desk track the blackout of the
  first one.**
- **`multicast`** also joins the sACN group of the universe, on the
  interface of `bind` only. **`polls`** is the broadcast address of the
  lighting network. Art-Net desks named in the port's `peers` get an answer
  when they ask who is there, with their own universes and nothing about
  the show. Levels are not heard there: set an Art-Net desk to send them
  to the address of `bind` (unicast). The daemon's standard error names a
  desk that broadcasts them.
- A synchronization address is ignored and the levels are used at once.
  sACN preview data is refused.
- `freemix-cli remote ... stats` shows for each universe which desk is live, by
  its place in `peers` (`lighting.live_desk`, 0 for none), and how often
  another one took over. For each port it counts the packets from senders
  that no row names (`lighting.packets_refused`) and the turns in which more
  came than could be read (`lighting.reads_cut`).
- The daemon's standard error names the live desk, each takeover with its
  reason, two desks at the same priority, and more than 1,000 packets
  from other senders in ten seconds.

**Keep the lighting network closed.** Art-Net and sACN have no passwords. A
machine on that network that forges the address of a named desk can do
what that desk may do. A flood of more packets than the daemon can read
also costs packets of the desks, whoever sends it. Only the network can
prevent both.

Check shutdown on the receiver before connecting any physical rig.


## Named local video on Linux

Run `freemix-desktop nodes` in the desktop session. Select the exact
`name` of a video source, including case. Names here start with an
ASCII letter or digit, use letters, digits, periods, underscores and
hyphens, and have at most 64 bytes. Avoid names used by FreeMix itself.
A description or a serial number does not select a different node.
The helper refuses duplicate names and an already occupied output name.

For a 320×180 show at 30 fps with camera input 1, add these local daemon
options. Replace the sample executable path and the source node name.
Use a fresh name for the published source.

```sh
--native-media --device-adapter pw=/absolute/path/to/freemix-desktop \
--allow-capture 1 \
--device-input 1=pw/pipewire/Work.Input,320x180@30:rgba:alpha=straight \
--device-output 1=pw/pipewire/Work.Output,320x180@30:rgba:alpha=straight,graphic:1
```

Select `Work.Output` in the other program. Use `program` or `output:ID`
instead of `graphic:1` to publish the master or a project output. The
output rate must match the show. An explicit straight-alpha grant
requires RGBA or BGRA with a real alpha channel. Omit `:alpha=straight`
for opaque video. A graphic needs its alpha setting. These grants do
not carry audio, timecode or an external reference.

The adapter fits a changed source size into the granted dimensions.
A slow bridge keeps the newest waiting frame. On loss the camera input
uses its configured loss policy. A restarted source must have the same
name, though its PipeWire serial may change. Check `device_ports` in
`/api/media/status`. Running lanes identify `device.transport` as
`pipewire_shm` for CPU shared memory. Inspect signal, retry and drop
counts separately. A published node with no reader delivers no frames.
The [independent Linux check](tools/e2e/pipewire_texture.sh) uses
GStreamer on both sides. See [the run record](TEST-RUNS.md) for its
verification status.

## Syphon on macOS

The experimental `freemix-adapter-syphon` runs separately from the
daemon. It requires the operator to supply the Metal edition of the
[Syphon framework](https://github.com/Syphon/Syphon-Framework) in the
app's private `Contents/Frameworks/Syphon.framework` before signing.
FreeMix does not ship that framework. A missing or incompatible driver
leaves the grant unavailable. The old OpenGL client is insufficient.

Use `freemix-adapter-syphon list` only in the desktop session where the
other program runs. It prints unambiguous names eligible for capture.
Pick an exact name in the same restricted alphabet as the Linux adapter.
Publish under a fresh name. A Syphon output is available to other local
clients in that desktop session. Keep private material off that output.

```sh
--native-media --device-adapter metal=/absolute/path/to/freemix-adapter-syphon \
--allow-capture 1 \
--device-input 1=metal/syphon/Work.Input,320x180@30:rgba:alpha=straight \
--device-output 1=metal/syphon/Work.Output,320x180@30:rgba:alpha=straight,program
```

The adapter accepts shared BGRA8Unorm textures and fits a changed size
to the granted frame. The optional `syphon_metal` status describes the
live peer connection. A CPU copy still crosses the daemon pipe. No
upload occurs without a viewer. A duplicate name, a changed server
identity or a stalled input ends the session and uses the common device
retry schedule. Verify alpha, orientation, restart and Program timing
with an independent peer before using the adapter in a show.
