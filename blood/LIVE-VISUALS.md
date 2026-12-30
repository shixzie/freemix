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

A pad plays a movie only when the whole of it is in memory. The clips of
the pads and the Stinger slots share eight places and 800 MiB, about 100
pictures at 1080p in all. A Stinger needs only its first pictures there and
comes first: if it lacks a place or memory, pads give theirs up, from the
last column to the first and in a column from layer 4 down to layer 1. A
clip that is playing stays, and no memory is taken for a Stinger that would
not fit even then. A pad never takes room from another pad. A pad without
room shows `Capacity`. It loads by itself when another clip leaves or an
input closes and there is enough room. After a restart pads load from the
first column on, whatever the order in which they were bound, so another
pad can be the one without room.

A file that is too large for an input, in its pictures or in bytes, is told
as `unsupported format` in the list of inputs and on its Stinger slot,
because an input has no reason of its own for that. A movie that is only too
long for a Stinger says `Clip too long`.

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
cancel it. A launch that changed the show is saved with the next revision,
which the daemon makes itself just after the beat if nobody else does. So an
edit or an arm made from the revision before it is refused, and you read the
show and send it again. Studio does that by itself for the next arm. Undo
never takes a launch back. If the daemon or the machine crashes after the
beat and before that revision is on the disk, the show opens with the Program
from before the launch. Reopen restores the grid with no active presses or
pending launch.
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
time-limited process. Every effect needs the system's `libEGL.so.1`, and
FFGL plug-ins also `libGLEW.so.2.2`; [INSTALL.md](tools/package/INSTALL.md)
names their packages, and where effects must lie for the system service.
The program is `/opt/freemix/bin/freemix-fx-host` in an installation from
the archive.

Use a private directory outside the project. The grant below binds one
file to scene 45, layer 1 showing input 52. Replace the example paths and
IDs. The optional software flag requests software rendering.

```json
{
  "version": 1,
  "program": "/usr/bin/freemix-fx-host",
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
warm up before replacing the previous renderer. It compiles as soon as
the file is saved, so an error is reported at once: `show.visual_notice`
has the place and the first error, such as "ISF compile error at 0:31: no
function with name 'ink'", and the daemon's log has all that the driver
said. It warms up on the
pictures of the effect: an edit saved while the layer is off the air, or
between the fades of a transition, waits and takes over a few pictures
after the effect is drawn again. A newer save replaces an edit that
waits, of the same effect or of another: it is compiled within seconds
too, and the one that waited is started again later. While an edit waits
its slot has the `show.visual_notice` "shader edit waits for airtime".
If several edited effects wait, one whose edit has to be started again
must first be drawn for two seconds, and then compiles. Short fades add
up while the effect whose edit is ready is not drawn itself. Each further
time that this ends without the edit being applied, it must be drawn
twice as long. So transitions used in turn all get their edits, and so
does one with short fades beside an edited effect that nobody uses.

### What an ISF file can have

The helper reads ISF 2 files as they are published. A file without
`ISFVSN` was written for ISF 1 and is refused with that reason.

- A `bool` can start with 0 or 1. `VSN` and `IDENTITY` are read over.
- A field that has no effect here refuses nothing. The scan lists it
  under `ignored`, and the daemon's log names it once for each file that
  it loads, with its line. A field that decides something may be there
  once only.
- The last pass can have a `TARGET`, also a persistent one or one of
  another size. It is then drawn there and copied to the output. The
  output counts for the 128 MiB that the passes of a file may use.
- A vertex shader has the file's name with `.vs` and lies beside it. To
  approve `wash.fs` is to approve `wash.vs` too, also one that is added
  later if the slot has `follow`. It must be a regular file of at most
  1 MiB, and only the confined helper reads it. Nothing in a file can name
  another one. In an error the place 0:31 is line 31 of the `.fs` file, and
  1:31 is line 31 of the `.vs` file.
- Inputs can be `float`, `bool`, `long`, `event`, `point2D`, `color`,
  `image`, `audio` and `audioFFT`, with at most two images.

[isf_published.sh](tools/e2e/isf_published.sh) draws one file for each of
these forms. With `FM_ISF_SET=/path/to/a/folder` it also loads every file
of a published set and says for each why it was refused.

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

An effect is shown after five pictures in time, one after the other. The
time counts only while its layer is drawn, so an effect that waits off
the air or between two fades does not become slow. It is slow if it has
not got there after ten seconds of drawing, or if later more than one
picture in five is late for a while: five late ones in a row, or fourteen
pictures of which every other one is late. One late picture now and then
changes nothing. A slow effect keeps getting the pictures, but its layer
stays plain, so the picture does not flicker between the two. The slot's
`show.visual_notice` says "The effect is too slow: its layer is plain
until it keeps up", and the daemon's log says how long the last picture
took. After fifty pictures in time it is shown again and the notice goes,
or says again that an edit waits, if one does.
Each time that it turns slow again it needs twice as many, up to 3,200.
With `follow` a lighter shader that is saved meanwhile takes over as
usual.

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

A control with `"learn": true` in place of `"coarse"` takes the channel that
you move at the desk. The daemon then writes the channel into the lighting
file, and nothing else in that file changes. So the next start knows it, and
learning needs no second visit. The daemon's standard error says that the
channel is saved, or why not and what to write by hand: the daemon needs the
right to write the file and its folder, and it never writes over a change that
somebody made meanwhile. Several controls of a universe learn one after
another, in the order of the file. A channel that another control has is never
learned again. Stop running effects and fades at the desk first. Before each
lesson no free channel of the universe may change for one second: leave the
desk alone for that long, also between two controls. The daemon's standard
error says when the control is ready, and also when a channel moved before
that, which teaches nothing. Then move one fader alone. Do not take a group
master: it moves several channels. The control takes its channel when nothing
else has moved for a quarter of a second after it began. If something else
moves the control learns nothing, the daemon's standard error says so, and the
second begins again; the controls behind it wait too. A fader that has a
control already may be used meanwhile. If the desk still moves after 3
seconds, the daemon's standard error names the channel that moved last: stop
what moves it.

A 16-bit fader has two channels: name the second one with `"fine"`. Then both
must move, in any order or together: move the fader far enough. If one of the
two has not moved 3 seconds after the other, the daemon's standard error says
once which one, and the control goes on waiting. On a control without `"fine"`
such a fader teaches its fine channel when it is moved slowly. The daemon
cannot notice when `"fine"` names the coarse channel by mistake: then the two
are learned the wrong way round. So read the line about each control, which
names both channels, before you teach the next one.

Do not begin a show with `"learn"` in the file. The control is ready again
after every still second, so a cue that moves one free channel alone teaches
it in the middle of the show, and that is saved. Whoever or whatever moves a
channel alone teaches it. So an effect that rests for longer than a second
between its steps can teach a wrong channel, and until then it can give two
lines at each step, up to about 6,900 an hour. A slow fade that changes a level
less than once a second can teach too, and so can a very slow group master:
if its second channel runs at half the level of the first and the whole way
takes over a minute, the first is taken before the second has moved. That
teaches one wrong channel at most, because the next control waits for a still
desk. In two universes one control each can be ready at the same time, so a
fader that is patched in both teaches both. To learn a control anew, write
`"learn": true` again and start the daemon again. To teach it is to trust the
network at that moment: whoever can send as the desk can teach a wrong channel,
though never another target.

The target `visual.SCENE.LAYER.KEY.CONTROL` lets a channel drive one control
of an effect, from its lowest to its highest value. The name is the one that
a surface button uses, without the value at its end. Such a channel can be
learned too. Each movement is an edit of the layer: it is saved with the
project, and what is moved without a rest of a second is one undo step. If
the layer no longer has the effect or the control, the daemon's standard
error says so once. While the project's disk is slow the value waits until
nothing else does, and then the newest one is set. Which of two people was
later is judged for faders and mutes only: if a person sets the same effect
control while the desk's value waits, the desk's value comes last. T-bars,
replay and cameras cannot be driven by a lighting desk.

While a source is present, the last position of each granted fader and
mute reaches the mixer, also when somebody else edits the show or its
disk is slow. If a person sets the same fader or mute after the desk did,
while the desk's position still waits, the person's setting stays until
the desk moves that control again. What counts is the order in which both
reach the daemon, not the order in which a slow disk lets them through.
A vMix function or a console key that may set a fader counts from when it
came, also while it still waits for its turn. Until it is sent, every later
position of the desk waits for it, also one of another fader: 10 seconds at
most. A `SetVolumeFade` ends when the desk moves its fader. A mute from the
desk neither ends the fade nor waits for its end. Whoever moves the fader ends
the fade: the gain stays where they put it, nobody is told that the fade has
ended, and nothing is sent back to the desk. The order does not
hold for the faders of a MIDI surface yet: while the disk is slow, those count
from when they are sent.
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
- **An Art-Net desk that does not list FreeMix** did not get that answer. A
  desk that sends only to the receivers it has found then sends no levels,
  and `lighting.live_desk` stays 0. If this computer could not send the
  answer, the daemon's standard error says so with the reason, once for each
  desk, and again if it fails after it has worked. Without such a line look
  at `polls` and `peers`, and at the network between the two. A desk in which
  you can enter a receiver by hand needs no answer: enter the address of
  `bind`.
- A synchronization address is ignored and the levels are used at once.
  sACN preview data is refused.
- `freemix-cli remote ... stats` shows for each universe which desk is live, by
  its place in `peers` (`lighting.live_desk`, 0 for none), and how often
  another one took over. For each port it counts the packets from senders
  that no row names (`lighting.packets_refused`) and the turns in which more
  came than could be read (`lighting.reads_cut`). For each port that sends it
  counts the packets that this computer could not send
  (`lighting.sends_failed`).
- If levels for the lights cannot be sent, the daemon's standard error says so
  with the reason, at most once in ten seconds for each port, and again when
  they have left for a second. After a failure the first picture is black, so
  even one failure can show as a moment of dark. **No line does not mean that
  the lights hear FreeMix.** A pulled cable, a switch or a light without power
  and a wrong address on the same network usually give no error. Look at the
  lights, or at the receiver's own display.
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
A slow bridge keeps the newest waiting frame. A source may send only
when its picture changes: after its first picture it stays live, with
its last picture, for as long as its node and its link exist, also
while it is paused and has no format. A program that hangs with its
node still in the graph therefore keeps its last picture on the input.
The last picture is sent again about twice a second and counted in
`presented`, so a count that rises by about two a second means a still
or hung source. A source that sends no picture within eight seconds of
the connection or of a changed format is tried again. When the
node or the link goes, the input is lost at once. On loss the camera input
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
