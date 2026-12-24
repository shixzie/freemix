import Foundation
import SwiftMIDIControlSurfaces
import SwiftMIDICore

// A software HUI of another project, to hold FreeMix's HUI against.
//   hui-reference surface      what that HUI sends for a fixed list of actions
//   hui-reference host HEX     what that HUI shows after these bytes of a host

func hex(_ bytes: [UInt8]) -> String { bytes.map { String(format: "%02X", $0) }.joined(separator: " ") }

final class Sent: @unchecked Sendable {
    private let lock = NSLock()
    private var bytes: [UInt8] = []
    func add(_ events: [MIDIEvent]) { lock.withLock { for event in events { bytes += event.midi1RawBytes() } } }
    func take() -> [UInt8] { lock.withLock { let out = bytes; bytes = []; return out } }
}

final class Zones: @unchecked Sendable {
    private let lock = NSLock()
    private var texts: [Int: String] = [:]
    func add(_ event: HUIHostEvent) {
        guard case let .largeDisplay(slices) = event else { return }
        lock.withLock { for (zone, letters) in slices { texts[Int(zone)] = letters.map(\.string).joined() } }
    }
    func all() -> [(Int, String)] { lock.withLock { texts.sorted { $0.key < $1.key } } }
}

let arguments = CommandLine.arguments
if arguments.count == 2 && arguments[1] == "surface" {
    let actions: [HUISurfaceEvent] = [
        .ping,
        .switch(huiSwitch: .channelStrip(2, .faderTouched), state: true),
        .faderLevel(channelStrip: 2, level: 16383),
        .switch(huiSwitch: .channelStrip(2, .faderTouched), state: false),
        .switch(huiSwitch: .channelStrip(1, .mute), state: true),
        .switch(huiSwitch: .channelStrip(1, .mute), state: false),
        .vPot(vPot: .channel(0), delta: 2),
        .vPot(vPot: .channel(2), delta: -1),
        .jogWheel(delta: -1),
        .switch(huiSwitch: .transport(.play), state: true),
        .switch(huiSwitch: .transport(.play), state: false),
        .switch(huiSwitch: .transport(.punchIn), state: true),
        .switch(huiSwitch: .transport(.punchIn), state: false),
    ]
    for action in actions { print(hex(action.encode().flatMap { $0.midi1RawBytes() })) }
} else if arguments.count == 3 && arguments[1] == "host" {
    let bytes = arguments[2].split(separator: " ").compactMap { UInt8($0, radix: 16) }
    let sent = Sent()
    let surface = HUISurface(midiOutHandler: { sent.add($0) })
    try await Task.sleep(for: .milliseconds(100))
    _ = sent.take()
    for event in MIDI1Parser().parsedEvents(in: bytes) { surface.midiIn(event: event) }
    try await Task.sleep(for: .milliseconds(500))
    print("reply \(hex(sent.take()))")
    for (i, strip) in surface.model.channelStrips.enumerated() {
        print("strip \(i + 1) name [\(strip.nameDisplay.stringValue)] fader \(strip.fader.level) mute \(strip.mute) select \(strip.select) rec \(strip.recordReady) lights \(strip.vPotDisplay.leds) meter \(strip.levelMeter.left) \(strip.levelMeter.right)")
    }
    print("time [\(surface.model.timeDisplay.timeString.stringValue)] timecode light \(surface.model.timeDisplay.timecode)")
    print("top [\(surface.model.largeDisplay.top.stringValue)]")
    // Its model takes no zone above 3 (`update(slice:newChars:)`), so the lower
    // line is read from its decoder.
    let zones = Zones()
    let decoder = HUIHostEventDecoder(eventHandler: { zones.add($0) })
    for event in MIDI1Parser().parsedEvents(in: bytes) { decoder.midiIn(event: event) }
    for (zone, text) in zones.all() { print("zone \(zone) [\(text)]") }
    print("play \(surface.model.transport.play) record \(surface.model.transport.record) punch-in \(surface.model.state(of: .transport(.punchIn)))")
} else {
    FileHandle.standardError.write(Data("usage: hui-reference surface | host HEX\n".utf8))
    exit(2)
}
