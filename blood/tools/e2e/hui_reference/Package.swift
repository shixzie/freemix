// swift-tools-version: 6.0
import PackageDescription

// The HUI surface of an independent project (MIT license), fixed to one version.
let package = Package(
    name: "hui-reference",
    platforms: [.macOS(.v14)],
    dependencies: [
        .package(url: "https://github.com/orchetect/swift-midi-controlsurfaces", revision: "d3a62520a7b254c038987d7538f688d97470e3a3"),
        .package(url: "https://github.com/orchetect/swift-midi-core", revision: "8ca67a4aa5dc59169b4f0abb654d4ac8340a94bf"),
    ],
    targets: [
        .executableTarget(name: "hui-reference", dependencies: [
            .product(name: "SwiftMIDIControlSurfaces", package: "swift-midi-controlsurfaces"),
            .product(name: "SwiftMIDICore", package: "swift-midi-core"),
        ]),
    ]
)
