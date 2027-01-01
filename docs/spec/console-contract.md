# Studio console contract

[Specification index](README.md)

Last updated: 2026-12-26

This is the list of controls that Studio shall offer: what each needs, what it sends,
what it shows while it waits, and why it may refuse. It is a product contract. Where
the Blood tree was checked, the text says what exists.

**State of the evidence.** Studio is an AppKit program for macOS. Its models are tested
without a window. Automated checks on a Mac
have exercised offscreen Switcher, Multiview, Outputs and Replay windows. Physical
display routing, touch, VoiceOver and live operator acceptance remain open. Lines
marked *not evidenced* are requirements for which no counterpart was found in the Blood
tree. That does not prove that there is none.

## 1. Where things are

| Area | Place under `blood/` |
|---|---|
| Gates, refusals, switching, T-bar, Fade to Black, Stingers | `pkgs/ui/switching.blood` |
| Command queue and undo | `pkgs/ui/commands.blood` |
| Mixer values and meters | `pkgs/ui/mixer.blood`, `pkgs/ui/dsp_desk.blood` |
| Overlays, titles, shortcuts, secondary mixes | `pkgs/ui/overlay_desk.blood`, `title_draft.blood`, `shortcuts.blood`, `secondary_mixes.blood` |
| Connection card, toasts, panels, cue rows | `pkgs/ui/chrome.blood`, `chrome_console.blood` |
| Sessions with the daemon | `pkgs/studio_admin`, `pkgs/client` |
| Start and supervision of the daemon | `pkgs/studio/supervisor.blood` |
| Windows and drawing | `pkgs/desktop`, `apps/freemix-studio` |
| Key maps | `pkgs/automation/keymap_*.blood` |
| Permissions, which decide | `pkgs/auth/policy.blood`, `pkgs/control/mapping.blood` |
| Command types | `pkgs/protocol/messages.blood` |
| Spanish words | `apps/freemix-studio/studio_words*.blood` |
| The 40 pages with their keys and options | [CERTIFICATION.md](../../blood/CERTIFICATION.md) section 1.1 |

## 2. Shared rules

### 2.1 Roles and permissions

| Role | Permissions |
|---|---|
| `Viewer` | `view_status` |
| `Graphics` | `view_status`, `edit_project` |
| `Audio` | `view_status`, `control_audio` |
| `Replay` | `view_status`, `control_replay` |
| `Operator` | `view_status`, `select_preview`, `transition`, `control_replay`, `control_audio` |
| `Admin` | all, with `edit_project` and `manage_users` |

The daemon decides. Studio reads the permissions of its session to turn controls off
before they are used. A command without the permission is refused with
`permission_denied`. Cues, scripts and shortcuts also need the permission of every
action they can run.

### 2.2 Order of the gates

A control checks, in this order: connection, a synchronized view, permission, and
then, for Preview and transitions only, a manual transition and a timed transition in
progress. The first gate that fails gives the reason.

| Reason | English text |
|---|---|
| `ProtocolMismatch` | the daemon did not select the current protocol |
| `ConnectionFailed` | the control connection failed |
| `NoConnection` | there is no control connection |
| `NotReady` | the control connection is not ready yet |
| `NotSynchronized` | project state is not synchronized yet |
| `PermissionDenied` | this session lacks the select_preview permission (or `transition`, `control_audio`, `edit_project`) |
| `ManualTransitionInFlight` | a manual T-bar transition is in progress |
| `TransitionInFlight` | a transition is in progress; wait for it to finish |
| `NoManualActive` | no manual transition is active |
| `StateDisallows` | the current state does not allow it |
| `PreviewOnProgram` | this input is on Program |
| `UnknownInput` | the input no longer exists |

These reasons and texts are in the tree (`SwitchingRefusal`). Evidence:
`freemix.ui#switching: gate order is connection, view, permission, then in-flight`.

A control that is off shall say why, in the language of Studio. A refusal by the
daemon shall be worded from its typed reason, not from its English text.

### 2.3 From a press to a result

1. An action becomes a typed command with an idempotency key and, where it matters,
   the revision that was on screen.
2. The command waits in a bounded queue. A full queue refuses; it never drops. The
   tree holds 128 commands (`COMMAND_QUEUE_CAPACITY`).
3. Only values that replace each other may be merged: faders, levels, one T-bar
   position after another. Cut, Fade, start, commit and cancel are never merged or
   reordered.
4. The control shows the wanted state at once, marked as not confirmed.
5. The daemon accepts or refuses. After an acceptance, the control waits for the change
   itself before it shows it as real.
6. A refusal takes the marked state back and gives the reason.
7. If the connection breaks and nobody can say whether the command took effect,
   Studio shall say so. It must not send the command again by itself with a new key.

Evidence: `freemix.ui#command tracker queues, sends in order, and rejects duplicate ids
and keys`, `freemix.ui#rejected command removes the entry, rolls back optimistic state
and records reason`.

Toasts are bounded: four are visible. A notice stays 5 s, an error 8 s, a pending one
20 s.

### 2.4 Loss of the connection

- States: launching, connecting, synchronizing, ready, waiting to retry, disconnected,
  failed, protocol mismatch. Controls work only in `ready`.
- While not ready, a card shows the state, the last error and the time to the next
  try. Old values must not look live.
- Tries are spaced from 250 ms up to 30 s.
- After a break the state comes from a resume or a new snapshot. Commands that were
  waiting are settled from it.
- A daemon that Studio started and that ends is started again, with growing pauses.
- Closing or crashing Studio must not end the show.

Evidence: `freemix.ui#switching: connection states map to typed refusals and labels`;
`tools/e2e/studio_rejoin.sh` for start, crash and return, on Linux without a window.

## 3. Controls

Unless a section says otherwise: no question is asked before an action, the gates of
2.2 apply, and after a break the state comes from the snapshot.

### 3.1 Preview, Cut and Fade

- **Permission:** `select_preview` for Preview, `transition` for Cut and Fade.
- **Commands:** `SelectPreview { input }`, `Cut`, `Fade { duration_frames }`. A length
  is 1 to 3,600 frames.
- **Shows:** wanted and real Program and Preview, apart. A monitor says when its
  picture is simulated or old.
- **Refuses:** an input that is gone, an input already on Program (for Preview), a
  transition in progress.
- **Evidence:** `freemix.ui#studio: Preview select queues wire command, shines
  optimistically, then reconciles on event`.

### 3.2 Other transitions, favourites and Stingers

- **Permission:** `transition` to fire. Setting up a Stinger slot needs `edit_project`
  in the tree.
- **Commands:** `Transition { kind, duration_frames }` for wipe, vertical wipe, slide,
  vertical slide, zoom, cross zoom, fly, fly with turn, cube, cube zoom, merge and
  alpha fade; `Bank` commands to fire, set up and remove a Stinger.
- **Shows:** each of the eight Stinger slots as ready, loading and how far, refused with
  its reason, missing, not set up or unknown. A slot whose input is offline has the
  reason that the list of inputs has. A slot fires only when it is ready.
- **Refuses:** a slot that is not set up; setup under the project's padlock.
- **Favourites:** four keys that hold a cut, a transition with its length, or a
  Stinger. *Not evidenced:* the ledger (SW-002) says they are not offered yet.
- **Evidence:** `freemix.ui#stinger: readiness labels, card click policy and descriptor
  bounds`.

### 3.3 Fade to Black

- **Permission:** `transition` for the fade, `edit_project` for its settings.
- **Command:** `SetFadeToBlack { active, duration_frames }`. The key asks for the
  opposite of the last confirmed target, and refuses if there is none.
  `FadeToBlackSettings { operation }` leaves an output out or takes it back, gives it a
  length of its own, and sets the curve of all outputs. It is on the Routing page.
- **Shows:** Program live, black, fading, restoring, or requested. The Program monitor
  carries a mark. The Routing page tells the settings of the chosen output,
  and says so when only its sound fades because it does not show Program.
- **Refuses:** the fade while the T-bar is held; a setting that is already so, a length
  outside 1 to 3600 frames, an unknown output, and any setting under the project's
  padlock. A fade that runs keeps its length and curve.
- **Known fault:** the fade runs backwards in 8-bit shows.
- **Evidence:** `freemix.ui#fade to black: availability and toggle rules plus pending
  projection`.

### 3.4 Manual T-bar

- **Permission:** `transition`.
- **Commands:** start with a kind, position (0 to 10,000), commit, cancel. On the wire
  they are `Bank` commands for a numbered mix.
- **Rules:** one position is on its way at a time, and only the newest waits behind it.
  Reaching the end does not commit. Letting go keeps the bar where it is. One key step
  is 10 %.
- **Shows:** kind, sources, position, and the difference between wanted and real.
- **Refuses:** start while any transition runs; the rest without an active one.
- **Evidence:** `freemix.ui#t-bar intents start, move, step clamp and coalesce only
  positions`. A physical T-bar was never tried.

### 3.5 Secondary mixes

- **Permission:** `edit_project` to set up or remove, under the padlock;
  `select_preview` for Preview; `transition` for cut, fade, Fade to Black, T-bar.
- **Commands:** `Bank` commands with the number of the mix. A show has up to 15.
- **Shows:** Preview, Program and position of each mix, from the daemon.
- **Evidence:** `freemix.ui#studio: secondary banks separate editing from live
  operations and track only the current engine and revision`.

### 3.6 Mixer, meters, buses and processing

- **Permission:** `control_audio` for gain, mute, solo, sends, processing, microphone
  groups and routes. `edit_project` for names of buses and for the set-up of groups. An
  output patch needs more than the audio permission.
- **Commands:** `Mixer`, `Dsp`, `MicAutomix`, `AudioRoute` and `Plugins`, each with one
  operation.
- **Controls:** fader (double click for 0 dB, arrow keys for 0.5 dB), dB entry,
  balance, pan, mute, solo, audio follows video, label, group; group fader, mute, solo;
  monitor with device, level and solo mode; Master; sends; buses with name, device and
  processing; polarity, high pass, equalizer, gate, expander, compressor, limiter,
  bypass, copy and paste, loudness reset, plugin chain.
- **Range:** -96 to +12 dB.
- **Meters** are display only. A peak is held 1.5 s and then falls 20 dB/s. A clip mark
  stays until it is clicked. Meters are shown as old after 1 s without a value, and are
  never invented.
- **Evidence:** `freemix.ui#meter ballistics: attack holds 1500 ms then decays toward
  floor and clips latch`, `freemix.ui#dsp desk: every number reaches both ends of its
  range as one valid command`.

### 3.7 Recording

- **Permission:** `transition`.
- **Commands:** `RecordStart { recorder }`, `RecordStop { recorder }`, for two
  recorders; `OutputGroup` for several outputs at once.
- **Shows:** recording, stopped, not configured, or failed with the reason; free space
  and time left when known. It shows recording only when it really runs.
- **Refuses:** a second press while the first is pending; start of a recorder that is
  not configured. Stop is always offered when a recording is wanted.
- **Evidence:** `freemix.ui#studio: output samples respect engine identity, sequence,
  wide ids and desired state`.

### 3.8 Streaming

- **Permission:** `transition` to start, stop and retry; `edit_project` to change a
  destination.
- **Commands:** `StreamStart { target }`, `StreamStop { target }`, and `OutputGroup` to
  start, stop or retry several. A show has up to five destinations. The tree has no
  command that adds or removes a destination: *not evidenced*.
- **Shows:** live, starting, reconnecting, congested, failed, wanted but not live, off,
  or unknown. Red is used only when the destination reports live. A failure says what
  to do about it.
- **Asks first:** before a destination is removed. Cancel has the focus.
- **Refuses:** removal of a destination that runs or is used in a cue; retry of one
  that is not wanted.
- **Secrets:** a stream key can be typed but never read back.
- **Evidence:** `freemix.ui#stream delivery: every failure says what to do about it, in
  one line and both languages`.

### 3.9 Inputs

- **Permission:** `select_preview` for a click on a tile, and `transition` too for a
  cut. `edit_project` to add, rename, move, group, replace and remove. Live operations,
  such as freeze, need `transition`.
- **Commands:** `AddInput`, `RemoveInput`, `RenameInput`, `ReorderInputs`, and `Inputs`
  for categories, colour, pause, close, duplicate, replace, import and freeze. A show
  has up to 256 inputs.
- **Shows:** order, name, category, colour, tally, thumbnail with its age, and paused,
  closed and offline marks.
- **Asks first:** before an input is removed.
- **Refuses:** removal of an input on Program, on Preview, in a transition, on an
  overlay or used by a Stinger; a name that is empty, too long (128 bytes) or taken;
  edits under a padlock.
- **Evidence:** the `inputs board:` tests of `apps/freemix-studio`, among them
  `inputs board: Program, Preview and playlist use protect lifecycle changes and
  removal`.

### 3.10 Titles

- **Permission:** `edit_project` for fields, rows and designs; `transition` for Take and
  Off Air. Take with changed fields needs both.
- **Commands:** `Title` with fields, take, off air or animate. Edits name the revision
  they started from.
- **Shows:** draft, preview, on air or not, and where.
- **Conflict:** when somebody else changed the same field, the draft is kept, and the
  operator chooses. A change elsewhere is taken in quietly.
- **Rules:** one command for each title at a time. A draft survives a lost connection.
- **Evidence:** `freemix.ui#title draft: unrelated server change catches up, field
  change conflicts`.

### 3.11 Overlays

- **Permission:** `transition` for take, update, off, next and the queue. In the tree,
  the transition, position, border and choice of outputs need `edit_project`.
- **Commands:** `SetOverlay` and `OverlayDesk`. There are eight channels.
- **Rules:** on and off with `SetOverlay` play the transition that the channel is set up
  with, as take and off of `OverlayDesk` do, whoever sends it: keys, the console, HTTP or a
  vMix function. A take with a length of more than one frame (`duration_ms` in HTTP) gives
  the channel that length first and keeps its kind; only a channel set to cut becomes a
  fade. Off ignores the length. Off again while it goes off ends that at once. A title on a
  channel that cuts plays in and out by itself.
- **Turning round:** taking the same input while it goes off, or off while it comes on,
  goes on from the picture that is seen. A wipe or another motion goes back over its own
  steps. A fade starts at the opacity of now and takes the whole length of the channel from
  there. A title goes back over its own poses while its credit rolls run on. A title that is at rest, as one without a way out, stays whole.
  Another input comes in from the beginning, and a channel that is set to cut meanwhile cuts.
- **Steps:** scripts, cues, saved shortcuts and triggers, and the title desk's take and off,
  put an overlay on and off as `OverlayDesk` does: with the transition that the channel is
  set up with, and its title plays in and out. A channel that is set to cut, or that nobody
  has set up, comes on at once, and goes off when its title has played out (300 ms in the
  newsroom designs). Until then the channel is in use: a list "title off, wait one frame,
  title on" puts the next title on another channel, with that channel's place and border.
  Without the wait it keeps the channel. A title that is only playing out is brought back. An
  input that is on the channel already, or a channel that is off or going off already,
  leaves the step of a script, cue, shortcut or trigger nothing to do: nothing changes and
  the list goes on. A cue or shortcut that puts a title on names no channel: it uses the one
  that shows the title, also while it goes off, and else the lowest free one. A title that
  is on another channel already is put on the second one with a cut.
- **Steps that cut:** each overlay and title step of a cue or a shortcut holds a flag `cut`, and
  the lists of cues and shortcuts, the preview of a GO and the agents' reads show it. A new
  step plays unless its author chooses the cut. A step saved before there was the flag keeps
  what it did: overlay on, title on and title off cut, and overlay off plays. A step that cuts
  is the plain command: "title on" plays the title in again if it is on already, from a
  shortcut on the lowest free channel, and "title off" for a title that is not on air refuses
  the list. "Overlay off" for a channel that is off already does nothing, cut or not. Scripts
  are text and hold no flag: `overlay`, `overlay_off`, `title_on` and `title_off` play, and
  `overlay_cut`, `overlay_off_cut`, `title_on_cut` and `title_off_cut` cut. These four are
  reserved words, so no variable of a script can have such a name. A trigger fires a saved
  shortcut and does what that holds; the title desk plays.
- **What cuts:** an overlay of several mixes at once
  (`SetMixOverlay`) with Main among them fades there over its own length: it ends a wipe or
  another motion where it is, and plays no title.
- **vMix functions:** `OverlayInputN`, `In` and `Last` bring back a channel that is going
  off, and `Out` leaves it to end. `Off` and `AllOff` cut, also in the middle of a
  transition; `AllOff` tries every channel and then reports the first that was refused. On
  the web server's address one request waits about 100 ms: when the disk is slower, `AllOff`
  names the first channel without an answer "and those after it". They may still go off, so
  look at the show before you repeat it. vMix's own listeners wait at most ten seconds and
  then say "outcome unknown" without naming a channel. On the
  mixes 2 to 16 `OverlayInputN`, `In`, `Last` and `Out` fade over the length of a channel
  that is set to fade; one that is set to a wipe or another motion cuts there. Another
  input in place of one that is on changes at once there. `Off` cuts
  there too, also in the middle of a fade. `AllOff` takes no mix and is for Main.
- **Controls:** take, update, off (with or without a transition), next; add, move and
  remove in the queue; transition and length; position; border; outputs.
- **Shows:** wanted and confirmed state for each channel. Confirmed means the state of
  the show, not proof of a picture at an output.
- **Refuses:** take without a source, update without a change, next with an empty
  queue, off when already off.
- **Evidence:** `freemix.ui#overlay desk: controls that cannot work are off`.

### 3.12 Cues

- **Permission:** `edit_project` to edit lists. `transition` to run, and the permission
  of everything that the GO sets off.
- **Commands:** `CueEdit` for lists, `Cue` for go, arm, standby, back, skip, stop, reset, hold
  and confirm. Stop also drops an armed GO, and confirm releases a hold.
- **Shows:** the cue on standby, the ones that ran, waits, time to an armed GO, faults.
  The daemon keeps the time, so an armed GO fires even if Studio is closed.
- In **Cue Editor**, add a **Go to page** step, choose a slideshow and enter
  a page from 1 to 16384. Preview, Program and Selected input resolve when
  the cue runs. Save writes the zero-based index in the existing cue step.
  It leaves the slide on screen unchanged until the cue runs.
- **After a restart** running timers are held until somebody confirms them.
- **Refuses:** GO without a cue on standby; an edit that names an old revision.
- **Evidence:** `freemix.control#cue desk: a GO needs the rights of its waits, follows
  and fired cues`.

### 3.13 Shortcuts of the show

- **Permission:** `edit_project` to save and remove. `transition` to fire, and the
  permission of every action it runs.
- **Command:** `Shortcut`. A show has up to 64.
- **Rules:** a shortcut belongs to the show and travels with it. It cannot take a key
  that Studio keeps for itself. It does not fire while text is typed or while a key
  repeats. Some shortcuts need a selected input.
- In **Shortcuts**, choose **Everywhere** or the page where the key should
  work. Studio checks that the window is visible and has focus. For example,
  `F8@replay` answers on Replay Angles only. Outputs, Routing and Projection
  share `outputs`. A binding for a separate window stays inactive here.
  Renaming the shortcut keeps that binding intact.
- For **Go to page**, choose a slideshow and enter an absolute page from 1
  to 16384. Use `page:TARGET:NUMBER` in the CLI or an agent step, with
  `first` allowed in place of 1. Relative turns are available in Console Keys.
- For **Visual control**, enter `scene/layer/key/index`, for example
  `1/3/tint/0`, and a value from 0 to 1 with up to six decimal places.
  The equivalent CLI or agent step for 0.5 is `visual:1:3:tint:0:500000`.
  Applying it requires `edit_project` and the same effect and control.
  Press **Add Step** for each action. **Save** stores the steps without
  running them. An agent saving these steps needs the `edit` grant and
  also `media` for a page step.
- **Evidence:** `freemix.ui#shortcut control: Studio names conflicts before sending and
  keeps its own keys first`.

### 3.14 Project guides

- **Permission:** `edit_project`.
- **Command:** `SetProjectGuides { guides }`: action safe, title safe, the centres of 4:3,
  16:9 and 9:16, and up to 8 boxes in percent of the picture. It is in the Multiview
  window, below the pictures that show the guides.
- **Shows:** the guides of the show until the operator changes a control, then whether the
  change is set, or that another session changed them.
- **Refuses:** a selection that is already so, a box that is empty, outside the picture or
  there twice, a ninth box, and any change under the project's padlock.
- **Evidence:** `freemix.ui#studio: project guides need an editor and an unlocked project,
  and follow the event`.

### 3.15 Visual controls in Layer Designer

An editor selects a visible input layer and opens **Visual plug-in**. Save the local
effect key with **Active** on. Once the daemon has an approved helper for that
layer, **Approved controls** lists the editable indices by name. Choosing a saved
control opens its base value. Choosing another index starts a draft with an empty
**Base %**. Enter a value from 0 to 100 and save. Save or reload before switching
controls. **Use default** removes an override after its routes have been removed.

**Modulation** offers saved control targets as `fx.N` with their names. The numeric
index distinguishes controls with the same name. A transition's progress control
belongs to the transition and stays off the list. The project stores the key,
indices, values and routes. Helper names stay on the live connection.

Studio requests names only for the inspected layer, every two seconds while
either section is open. It clears unanswered names after five seconds. Before
approval or while the helper is cold, the operator can enter an **Index** from
0 to 255 manually. An edit started with a named control requires the same scene,
layer, input, key, index and label at Save and again before submission. If that
control changed, reload and inspect the new list. Existing edit permissions,
padlocks and revision checks still apply.

## 4. Keys, MIDI, HID and OSC

### 4.1 Keys of the console

Keys belong to the person at the desk, not to the show. They are kept in a file of the
console (`freemix-keymap`, version 1).

- Up to 256 bindings. A binding is up to four strokes, with 1.5 s between them. It can
  be limited to a page or to a multiview tile. It can include the mouse and its wheel.
- Three ready-made maps: `freemix`, `vmix` and `atem`. In `freemix`, `1` to `0` choose
  Preview, Shift with `1` to `9` takes, Space cuts, Enter fades and `B` fades to black.
- vMix shortcut templates can be imported, with a reason for each shortcut left out.
- Conflicts are shown before saving. `freemix-cli keymap` edits the same file.
- Choose Grades (`page=color`), Media Lists (`page=media`) or Overlays
  (`page=overlays`) to limit a key to that page. The same key can have a
  different action on each page. Omit `page=` for a binding across Studio.
  For `keymap FILE press`, quote a sequence such as `"G 2"` as one argument.
- A key can move a PTZ camera while it is held (`camera left 300 2`), stop it, send it
  to its middle or to a preset, and keep a position in a virtual input (`camera store`,
  `camera go`). See 4.3.
- In **Console Keys**, `page next id:5` advances a slideshow or disc chapter.
  Replace `next` with `previous`, `first`, `last` or a page number from 1 to
  16384. The target can also be a place, an unambiguous name such as
  `name:Opening slides`, `preview`, `program`, `selected` or a `pointed` tile.
  Operator and Admin can turn pages. Each turn requires a fresh local press
  within 400 ms at the displayed revision. It never repeats while held,
  runs while typing, works system-wide or waits behind another command.
  The command line accepts the same actions. Agents need the media grant
  to bind one. Shortcuts saved with a show still store an absolute page.
- Use `page=clocks` to limit a key to Clocks. Tempo and clip keys require Operator
  or Admin access. They ignore key repeat, typing focus and system-wide bindings.
  A fresh press expires in 400 ms, including any wait for the grid. A busy console
  asks for a new press instead of queueing a late beat.
- System-wide keys work on Linux with X11 and GNOME 48. On macOS they are only
  type-checked.

Evidence: `tools/e2e/keymap_daemon.sh`, `keys_x11.sh`, `keys_gnome.sh`. Nobody has
pressed a physical key in a Studio window.

### 4.2 Controllers

The daemon reads controllers, so they work without Studio.

| Way in | What exists | Limits |
|---|---|---|
| MIDI | Profiles, learn and bind, lamps, motors, displays; page Control Surfaces | No maker's controller was connected |
| HID | Shuttle devices and Stream Deck on Linux | Tested with stand-ins on real kernel nodes |
| OSC | `--osc-listen`: `/freemix/user/NAME` fires a saved shortcut | This machine only. Each packet carries the Operator token. 20 commands a second |

#### Beat clock and clip grid

The same control has a name in Console Keys, a button target in Control Surfaces
and an address on the local OSC receiver.

| Console key action | MIDI button target | OSC address |
|---|---|---|
| `beat tap` | `beat.tap` | `/freemix/beat/tap` |
| `pad 2 5` | `pad.2.5` | `/freemix/pad/2/5` |
| `column 4 bar` | `column.4.bar` | `/freemix/column/4/bar` |

- Other beat verbs are `slower`, `faster`, `halve`, `double`, `resync`, `start`,
  `stop` and `continue`. Slower and faster move by 0.1 BPM.
- Pads take layer 1–4 and column 1–8. Columns launch as one command. Append
  `beat`, `bar` or `phrase` to schedule a launch on a running beat clock. An
  external clock must be locked. Press the same armed target again to cancel it.
  A different pending target stays armed. Pressing an active Hold pad again
  releases its exact press. The daemon checks the grid at the requested revision.
- An accepted launch protects the chosen clips from Stinger eviction while it
  waits for its beat. The host keeps one reference per distinct input in the
  selected pad or column, up to four. Cancellation, revocation or a missed beat
  releases the reservation. A playing layer keeps its own clip after launch.
  A Stinger that cannot fit waits for space within the existing cache limits.
- Choose Operator access on a MIDI controller and bind a **button**. The menu
  offers every immediate control. Use **Another target** for a timed launch.
- Start the daemon with `--osc-listen 127.0.0.1:PORT --osc-clock` and an operator
  token of at least 32 random bytes. Without `--osc-clock`, the receiver only
  accepts saved shortcuts. Send one OSC message with type tags `,ssss`, carrying
  the token, a unique request ID, the decimal show revision and the literal `-`.
  An optional fifth argument (`,ssssi`) is a nonnegative sequence number. The
  receiver drops a repeated sequence among the last 256. Each new press needs
  a new request ID. The receiver never sends a reply.

The `clock buttons:` tests cover keyboard events, MIDI bindings and OSC messages
in memory. Physical timing and controller operation still need certification.

#### Setting up clips in Studio

Open **Clocks → Clips**. Graphics and Admin can switch the **Launch** menu
to one of three editing views. Each has its own **Apply** button state.

| View | What to set |
|---|---|
| **Output** | Choose a colour input that no pad uses. Changing or clearing the output requires all layers to be stopped. Clearing removes pads, layer settings and fader motion. |
| **Pad** | Choose a layer, a column and an input. Set the trigger to Retrigger, Toggle, Hold or One shot. Choose Loop or Ping-pong and enter the speed and length. Unbind removes just this pad. |
| **Layer** | Assign the layer to group A or B. Set the blend mode, opacity, solo, bypass, brightness, contrast, saturation and blur. |

Speed ranges from 0.25 to 4 in either direction. For a length of 1–64 beats,
use speed 1 or −1. Zero beats keeps the entered speed. Zero frames uses the
full prepared movie or one second of a still or live source. A positive
length can be up to 3600 frames.

Press **Apply** twice to set or clear the output, replace a bound pad or
unbind it. Stop the selected pad before editing it. A pending beat launch
blocks setup changes. If the selected input changes, select its new source
explicitly. If another editor changes the same pad, layer or output, use
**Reload saved** to discard the draft and see the current settings.

Return to **Launch** to use the 32 pads, eight column buttons, timing menu
and crossfader. The command field accepts up to 4096 bytes, including
`stop 1` to stop the first layer. **Launch** keeps the previous command
when another view is open.

#### Crossfader motion

In Studio, open **Clocks → Clips**, choose a colour input for the grid
output and return to **Launch**. Open **Fader motion**. Graphics and Admin can load the saved
routes or stage a preset. The menu fills the command field. Edit it and
press **Apply**. Replacing or clearing saved routes takes a second press.
If another editor changes the output or routes first, reload the saved
settings or choose a preset. An operator can still move the manual fader.

| Command in Clips | What it does |
|---|---|
| `motion triangle ms=4000` | Sweep from A to B and back in four seconds with the manual fader at A. |
| `motion fall beats=1 amount=0.75` | Pulse towards B on each beat. |
| `motion steps:0,0.5,1,0.5 beats=1 glide=0.1` | Hold each step for a beat and glide for its last tenth. |
| `motion level tap=strip:7 rise=30 fall=350` | Follow input 7 with separate rise and fall times in milliseconds. |
| `motion triangle beats=4 amount=0.6 + onset amount=0.4` | Combine a slow sweep with sound transients. |
| `motion clear` | Remove all routes and expose the manual fader. |

Use the same text after `clock grid` on the command line or as the
`edit` argument of `clocks.editGrid`. The agent returns the editable text
in `clocks.list`. A command sets the complete list of up to four routes.
Use a space on either side of each `+`. Each route adds an offset to the
manual fader. The renderer rounds and clamps their sum once. The displayed
base remains the manual position. A missing audio block or unavailable beat
contributes nothing from the corresponding route. Locking the project or
the grid output suspends modulation.

- Timed sources take `beats=0.01..256` or `ms=10..600000`. Waves are
  `sine`, `triangle`, `rise`, `fall`, `square:DUTY` and `random:SEED`,
  with optional `phase`. A sequence takes 1–64 values and optional `glide`.
  For `envelope:ATTACK,HOLD,RELEASE`, the fractions must sum to at most one.
- Audio sources are `level`, `follower`, `onset`, `band:0..7` and `bin:0..512`.
  The first route sets the shared `tap` to `program` (default), `master`,
  `monitor`, `aux:1..7`, `strip:INPUT_ID` or `bus:BUS_ID`. It also accepts
  `trim=0..16` and `follow=on|off`.
- Set `amount` and `offset` from −1 to 1. Fractions including `low`,
  `high`, duty and phase are in [0, 1] with up to six decimal places.
  `curve` accepts `straight`, `slow`, `fast` or `inverted`. `rise` and
  `fall` are 0–10000 milliseconds. `enabled=off` keeps a route muted.
  Scene layers and the fader share 64 saved routes and four active analyses.

`freemix.studio` also has decoders for direct OSC routes (`/freemix/switcher/...`,
`/freemix/cue/...`, `/freemix/page/...`), MIDI and HID inside Studio. No program uses
them. Reading controllers in Studio itself is therefore *not evidenced*.

A button can do what a camera key does, with the input's id: `camera.left.300.2`,
`camera.recall.3.2`, `camera.stop.2`.

A controller goes through the same gates as a key, and shall never be able to do more
than a session of its role.

### 4.3 Camera keys and buttons

They use the PTZ desk of the daemon (`PtzControlRequest`) and add nothing to the wire.

- Motion, presets and stop need the Operator role, as on the PTZ page. `store` is an edit
  of the show and needs what edits need; on a controller, a device with the Graphics role.
- A move is a lease of 500 ms, renewed every 150 ms with the epoch of the press. The
  release sends a stop at once. Two held keys add up to a diagonal.
- If anyone stops the camera, or another operator holds it, the key has no effect until
  it is released and pressed again.
- A release that never comes ends the move: at once when the session closes or the
  controller is unplugged, after 400 ms when Studio or `keymap listen` no longer says
  that the key is held, and after 60 s in every case.
- What has no release, such as a notch of the wheel, moves the camera for 300 ms.
- A press that waited for more than a second because the daemon stood still moves
  nothing. A stop and a release always count.
- Nothing is sent to a camera that another operator moves, except a stop key.
- A button of a controller must be momentary. One that latches moves the camera until it
  is pressed again. Where a desktop portal does not tell when a key goes up, a second
  press stops the camera. In both cases 60 s are the limit.
- `home` and `recall` are for network cameras; a USB camera refuses them. While a USB
  camera is on its way to a kept position, a new key stops it first.
- `store` needs a camera at rest and waits 1.5 s for it. A USB camera that does not tell
  its position can need up to 75 s before it counts as resting.
- There is no focus key.

## 5. Languages

- Studio is in English and Spanish, and more languages can be loaded from catalogue
  files. The language is local and never sent to the daemon.
- At the last count 148 of 7,325 texts of Studio had no Spanish. They appear in
  English. The Arabic file leaves Studio out.
- No native speaker has reviewed the words.
- Numbers, dates and right-to-left names shall follow the language
  (`freemix.ui#operator guidance: numbers and dates follow the locale without losing
  digits`).

Words of the contract. The last column says what was found in the tree.

| Control | English | Spanish | In the tree |
|---|---|---|---|
| Tally | `PREVIEW` / `PROGRAM` | `PREVIO` / `PROGRAMA` | `PROGRAMA`; `PREVIO` not found |
| Switching | `CUT` / `FADE` | `CORTE` / `FUNDIDO` | as `Corte`, `Fundido` |
| Wipe | `WIPE` | `CORTINA` | as `Cortina` |
| Alpha fade | `Alpha fade` | `Fundido alfa` | yes |
| Fade to Black | `Fade to black` | `Fundido a negro` | also `Fundir a negro` |
| Program state | `PROGRAM LIVE` / `PROGRAM BLACK` | `PROGRAMA EN VIVO` / `PROGRAMA EN NEGRO` | English only |
| T-bar | `COMMIT` / `CANCEL` | `COMPLETAR` / `CANCELAR` | not found in this form |
| Meters | `METERS UNAVAILABLE` | `MEDIDORES NO DISPONIBLES` | not found |
| Recording | `Recording` / `STOPPED` | `Grabación` / `DETENIDO` | yes |
| Streams | `Streams` | `Transmisiones` | yes, also `Emisiones` |
| Stream state | `NOT LIVE` / `OFF` | `NO EN VIVO` / `APAGADO` | not found in this form |
| Inputs | `Add input` / `Remove input` | `Añadir entrada` / `Quitar entrada` | second is `Eliminar entrada` |
| Overlays | `ON AIR` | `AL AIRE` | yes |
| Overlays | `TAKE` / `TAKE OFF` | `TOMAR` / `RETIRAR` | not found in this form |
| Titles | `Take` | `Tomar` | also `Al aire` and `Sacar al aire` |
| Title conflict | `CONFLICT` | `CONFLICTO` | yes |
| Cues | `GO` / `Reset` | `GO` / `Reiniciar` | yes, also `LANZAR` |

One action should have one word. The tree uses several for take and for streams. That
needs a decision by a Spanish-speaking operator.

## 6. Help and pictures as evidence

Every control shall say on hover what it does, its key, and why it is off, in every
shipped language.

- The browser pages were checked for this in real browsers (ledger row RC-018).
- Studio's help has not been seen on a Mac. The menu Help can explain a control
  without the mouse. This is type-checked only.
- `freemix-studio` can draw a page into a file (`--grades-snapshot FILE` and the like).
  No picture is kept in the repository and none is compared by a machine.
- The checks by hand are in [CERTIFICATION.md](../../blood/CERTIFICATION.md) section
  1.1. No person has done them.

## 7. Shared models

A window shall hold no rules of its own. Gates, drafts, conflicts and refusals are in
packages without a toolkit, so that a window for Linux or Windows would behave alike.

These models are tested in the tree: switching, T-bar, Fade to Black, Stingers, mixer,
processing, grades, overlays, titles, templates, playlists, cues, triggers, shortcuts,
scoreboard, outputs, statistics and the connection. Four of them are also checked as
state models (`freemix.ui#model: ...`).

There is no test that drives a real window, a key, OSC and the protocol through one
script and compares the results.

## 8. Known gaps

1. No person has used a Studio window. Layout, focus, VoiceOver, hover help and the
   system's keys are unproven.
2. There is no Studio window for Linux or Windows.
3. Favourites and adding a stream destination have no evidence in Studio.
4. The model of the T-bar in `freemix.ui` sends no command itself. The mixes use the one
   in `freemix.studio_admin`.
5. The decoders for controllers in `freemix.studio` are not used by a program.
6. The Spanish words are incomplete, unreviewed and not uniform.
7. Two permissions differ from the earlier version of this contract: Stinger setup, and
   the look of an overlay. Both need `edit_project` in the tree and needed only
   `transition` before. This document follows the tree.
