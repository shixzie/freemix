# FreeMix

FreeMix is a cross-platform, GPU-first live production system written in
[Blood](blood/README.md), targeting the complete public vMix 29 Pro/Max
feature surface.

## Current development

- `freemixd` owns the production: the show, the mixers, recording, streaming
  and the control protocol (currently 2.201, project schema 119).
- `freemix-studio` supervises or connects to the daemon.
- `freemix-cli` runs simulated shows, controls a daemon remotely, and is the
  MCP server for agents (two tools, `search` and `execute`).
- Helpers such as `freemix-capture-node`, `freemix-browser`,
  `freemix-dsp-host` and `freemix-plugin-host` run beside the daemon as
  separate processes.

Everything lives under [`blood/`](blood/). The status of each feature, with
the tests that prove it and what is still missing, is in the
[coverage table](blood/coverage.md), generated from
[`blood/roadmap.toml`](blood/roadmap.toml). No production profile is
certified; what only people and real devices can prove is in
[CERTIFICATION.md](blood/CERTIFICATION.md).

The [DeckLink setup](blood/README.md#decklink-capture-and-playout)
describes how to select a local FFmpeg and grant individual connectors.

Linux x64 is the only system on which whole shows have been tested. On an
Apple M5 the Metal and Vulkan picture tests and VideoToolbox trials pass, but
no full show has run there. Linux arm64 is in progress and Windows is
untested. On Linux the CPU still draws every picture that goes on air.

## Simulated quick start

With the Blood toolchain 0.0.23 on `PATH`:

```sh
cd blood
blood pkg fetch      # once for each machine: the packages that package.lock names
blood build --db "$TMPDIR/freemix-db" freemix_cli_main.main -o dist/freemix-cli
dist/freemix-cli demo demo.freemix program.ppm
dist/freemix-cli status demo.freemix
```

`dist/freemix-cli help` lists the commands. The daemon build needs about
10 GiB of memory.

## Development

See the [repository guide](AGENTS.md) for the layout, checks and CI, and the
[Blood workspace guide](blood/README.md) for building and testing. The
[specification index](docs/spec/README.md) links the product contract; the
[Blood architecture](docs/blood-architecture.md) describes the
implementation.

## License

MIT OR Apache-2.0, at your choice.
