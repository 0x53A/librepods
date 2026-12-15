# Provenance and selected work

The containing fork is librepods-org/librepods, branch linux/rust, baseline
672e65ad36eebf21ff1c1a508066f9197ee56d17. Existing upstream files and authorship
are preserved. This directory is GPL-3.0-or-later, like the upstream project.
Local integration author: Lukas Rieger <code@lukasrieger.com>.

- Luan Ademi, [PR #655](https://github.com/librepods-org/librepods/pull/655),
  head 99b0e580a93f2a26647f89816895ca1e5f70a3ec: AACP 0x58 commands, framing,
  AudioSpecificConfig and FFmpeg decoder. `decoder.rs` is adapted from its
  `audio/eld.rs`; `protocol.rs` implements its documented wire format. Preserve
  credit to Kavish Devar and the reverse-engineering contributors.
- [PR #774](https://github.com/librepods-org/librepods/pull/774): native
  PipeWire Audio/Source integration approach. The new source does not reuse its
  blocking mutex queue, FDK decoder, or optimistic initialization behavior.
- borislisandro, [PR #888](https://github.com/librepods-org/librepods/pull/888),
  dfe6d2395a6d9e535267eaf9c23d16edf2588976: lifecycle/backpressure problems informed
  bounded queues, connection-owned workers, fault latching, and restart handling.
  Global service restarts, default changes, routing and 60-second capture linger
  were deliberately not incorporated.
- [Kase #15](https://github.com/DaBarkle/kase/pull/15),
  39e177c9447a5df5c40fe171608f32155cf84710: state-machine isolation and fake-host
  testing informed capture policy separation. No hardcoded FFmpeg ABI offsets,
  stem gesture takeover, manual default routing, or Kase source copied.
- [LuanAdemi #2](https://github.com/LuanAdemi/librepods/pull/2),
  b9e5793ec791b24fe52a4fedd7e59ad7b036c426, and
  [Omarchy #74](https://github.com/thisisgm/omarchy-pods/pull/74),
  8ee811e85f6fb0a89d72f4b637002483dc4f08cd: reset disagreement and disconnect
  lifecycle informed explicit validation requirements. No Qt or subprocess
  audio bridge imported.

This is a reviewed reassembly of relevant mechanisms, not a merge of all PR
histories. No contributors are attributed as endorsing this implementation.
The native backend, service, client, and tests were implemented with Codex.

Additional native integration provenance: settings encodings, battery/ear fields
and metadata layout follow the baseline's `AAP Definitions.md` and
`linux-rust/src/bluetooth/aacp.rs`; UI controls follow `linux-rust/src/ui/airpods.rs`.
Parsing, validation, bounded command receipts and daemon/client separation are new.
Optional per-player MPRIS policy is a new implementation with explicit opt-in,
unique-owner targeting and compare-and-restore volume handling. The old global
media-controller behavior is not imported. All implementations remain GPL-3.0-or-later.

Follow-up review of open work (2026-11-03):

- [PR #892](https://github.com/librepods-org/librepods/pull/892),
  7980d892e2394077fad6e618105a35368939bcae: metadata envelope validation and
  preservation of empty positional fields informed additional parser regressions.
- [PR #871](https://github.com/librepods-org/librepods/pull/871),
  107ebb839c9cbbf38c605b51c4e10e51240b4567: BlueZ battery-provider integration
  inspired the optional independent actor. Implementation follows BlueZ's public
  BatteryProvider/Manager APIs, selects the actual adapter and preserves 0%.
- [PR #797](https://github.com/librepods-org/librepods/pull/797): early metadata
  motivated retaining notifications during paced AACP initialization.
- [Issue #738](https://github.com/librepods-org/librepods/issues/738): Wayland
  window identity is set through Iced's window platform settings.
- [Omarchy #58](https://github.com/thisisgm/omarchy-pods/pull/58): conversation
  levels 1/2 start ducking, intermediate levels retain state, 6/8/9 restore.
  Regression coverage protects against premature restore at level 3.

These reports guide source behavior, not a claim that firmware quirks have been
verified on physical AirPods. Broad per-model controls, experimental protocols,
BLE proximity and global routing/profile workarounds have not been imported.

Physical timing regression: `tests/pro2-packet-gaps-us.txt` contains inter-packet
delivery intervals from Lukas's A2698 Pro 2 on 2026-11-03 (1920 decoded samples
per packet). It contains no audio or device identifiers. Measured batching/jitter
motivated the 160 ms reservoir and output-block-aware priming. Optional
`LIBREPODS_TRACE_TIMING=1` logs packet sample counts and decode-thread intervals,
never audio contents; it is disabled in normal operation.

STOP/playback investigation (2026-11-03):

- PR #888 above motivated a targeted suspend diagnostic, without its profile-cycle
  fallback or player resume policy. The new `recovery.rs` uses native PipeWire.
- PipeWire 1.6.6 [Pulse server](https://github.com/PipeWire/pipewire/blob/1.6.6/src/modules/module-protocol-pulse/pulse-server.c)
  `do_suspend` sends Suspend only for the suspend request; resume is a no-op.
  [Node implementation](https://github.com/PipeWire/pipewire/blob/1.6.6/src/pipewire/impl-node.c)
  handles Suspend by deactivating and clearing port formats for renegotiation.
- [USBPods Pico AACP implementation](https://github.com/han-um/USBPods-Pico2W-2-way-audio-implement/blob/main/src/btstack/btstack_aacp.c)
  was compared for START/STOP bytes, which match this implementation. This is a
  protocol comparison, not evidence that recovery works on Pro 2.

Local Pro 2 baseline is the user's direct iPad reading: earbuds 8B41, case 9A348.
An internal metadata string is not a reliable public firmware-version mapping.

The opt-in post-STOP experiment follows the sink reset observation and 800 ms
debounce described in [LibrePods PR 888](https://github.com/librepods-org/librepods/pull/888)
at d12d4111eca85e69c6993d3fc015991f0eefec8b. Our native PipeWire implementation
does not cycle profiles, resume players or retain capture after demand ends.
