# FreeMix

FreeMix is a cross-platform, GPU-first, Rust live production system
targeting the complete public vMix 29 Pro/Max feature surface.

## Current development

- `freemixd` owns the production. Native media requires both the
  `native-media` Cargo feature and the `--native-media` runtime option.
- `freemix-studio` supervises or connects to the daemon. Its current
  egui/eframe shell is scheduled for replacement by Anomaly Rune. The
  daemon keeps its wgpu video compositor.
- `freemix-cli` runs simulated shows and supports remote control.

Start with the [active plan](docs/spec/implementation-roadmap.md#whats-next)
and [capability matrix](docs/spec/capability-matrix.md). No production
profile is certified.

## Simulated quick start

Run a complete simulated show, restart it, and render Program to a PPM image:

```sh
cargo run -p freemix-cli -- demo demo.freemix program.ppm
cargo run -p freemix-cli -- status demo.freemix
```

Use `cargo run -p freemix-cli -- help` for the individual `new`, `preview`,
`cut`, `fade`, `status`, and `render` commands.

## Development

See [repository checks](AGENTS.md#toolchain-and-checks) for the pinned Rust
toolchain and full workspace commands. The [specification index](docs/spec/README.md)
links the architecture, product contracts and platform requirements.
