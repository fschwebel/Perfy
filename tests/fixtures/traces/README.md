# Replay traces

Recorded replay traces used as test and analytics fixtures (VR-09): what may be committed here, how a trace is
produced and scrubbed, and the record each trace needs. Synthetic traces are not stored here: `ScenarioBuilder`
builds them in code from a one-line reason ([../../../docs/dev/testing.md](../../../docs/dev/testing.md) §5).

Status: M2a.46, 2026-10-04; checked against the code 2026-12-31 (0.3.485). One trace is committed: the end-to-end
fixture of the replay path. No classifier fixture is committed here; testing.md §5 names the source of each (the M10
scenario runs S1-S7, real sessions, or `ScenarioBuilder`).

## Rules

- **Format**: the `perfy-replay` trace format, current version 6; versions 1 to 6 read, and the committed trace is
  version 2, with process rows (magic `PERFYTRC`; layout in `crates/perfy-replay/src/trace.rs`), file extension
  `.ptrace`. The header origin is `recorded`.
- **Origin**: recorded from a real run with `perfy-collector --console --record target\captures\<name>.ptrace`
  (M2a.44) and scrubbed (`perfy export` writes CSV only). Raw recordings stay under the gitignored
  `target\captures\`.
- **Content**: only the series the classifier uses, and only the time window of the scenario.
- **Series**: metric names, units, resolutions and sources from the metric catalogue
  ([../../../docs/design/metrics.md](../../../docs/design/metrics.md)), as the providers write them.
- **Size**: at most 1 MB (1 000 000 bytes) per file.
- **Scrubbing**: no serial number, UUID, MAC address, SID, user name or user-profile path
  ([../../../docs/dev/conventions.md](../../../docs/dev/conventions.md) §4), and image names generic. Scrub a recording
  with `cargo run -p perfy-replay --example trace -- scrub <in> <out> --note <text> [--keep <metric>[@<entity>],...]
  [--seconds <n>]` (M2a.45, `perfy_replay::scrub`): GPU keys keep the PCI vendor and device ids, disk keys the
  model, with placeholder serials and instance parts; network keys get placeholder GUIDs; image names outside a
  list of Windows and toolchain names become `appNN.exe`; `--keep` and `--seconds` cut the trace to the series and
  window of the fixture. `cargo xtask leakcheck` must pass on the staged file. Do not run `cargo xtask scrub` on a
  trace: it overwrites identifiers with `X` bytes in place, which breaks keys that must stay canonical (a network
  GUID becomes invalid and the trace no longer reads). `cargo run -p perfy-replay --example trace -- info <trace>`
  prints the version, groups, series per metric, frame count and tick range for the row below.
- **Machine profile**: the row below names the kind of machine the trace was recorded on, never a computer name. The
  hw tier's machine profile is kept outside the repository; `tests/machines/example-desktop.toml` shows its format
  (VR-02).
- **Note**: the header note names the scenario or fixture (for example `S2 compile, F2`), in printable ASCII.
- **Naming**: `<fixture or scenario>-<yyyymmdd>.ptrace`, for example `f2-s2-compile-20261120.ptrace`.
- **Record**: every file has one row in the table below, added in the commit that adds the file.

The test `committed_traces_follow_the_rules` (crate `perfy-replay`, default tier) reads every file in this folder: it
fails on a file that is not a `.ptrace` trace or this README, on a trace above 1 MB, on a trace that does not decode
or is not `recorded`, and on a trace without a row below or a row without a file.

## Traces

| File | Scenario or fixture | Recorded (UTC date) | Machine profile | Export command | Bytes |
|---|---|---|---|---|---|
| `e2e-native-20261004.ptrace` | console host end to end (replay, query and pipe goldens, M2a.46): 90 s of this machine's desktop with builds running, 18 series (CPU package busy and power, memory, 2 GPUs, network, 2 disks, process count) and process rows | 2026-10-04 | the development desktop (profile not committed, VR-02) | `perfy-collector --console --source native --duration-s 90 --record target\captures\e2e-native-raw.ptrace`, then `cargo run -p perfy-replay --example trace -- scrub ... --keep cpu.busy@cpu/pkg0,cpu.power.package,mem.used,mem.available,mem.commit,gpu.util.3d,gpu.vram.dedicated,net.rx,net.tx,disk.read.bytes,disk.write.bytes,disk.temp,proc.count` | 116115 |
