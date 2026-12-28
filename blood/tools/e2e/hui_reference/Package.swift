// swift-tools-version: 6.0
import PackageDescription

// The HUI surface of an independent project (MIT license), fixed to one version: hui_reference.sh puts it beside this file.
let package = Package(
    name: "hui-reference",
    platforms: [.macOS(.v14)],
    dependencies: [
        .package(path: "swift-midi-controlsurfaces"),
        .package(path: "swift-midi-core"),
    ],
    targets: [
        .executableTarget(name: "hui-reference", dependencies: [
            .product(name: "SwiftMIDIControlSurfaces", package: "swift-midi-controlsurfaces"),
            .product(name: "SwiftMIDICore", package: "swift-midi-core"),
        ]),
    ]
)
