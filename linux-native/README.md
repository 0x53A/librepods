# LibrePods native Linux integration

Use the AirPods microphone while keeping stereo A2DP playback on Linux.
`librepodsd` publishes a native PipeWire source and handles headset controls.
The GUI and CLI talk to it over the session bus. BlueZ and WirePlumber keep
control of playback and routing.

Tested on AirPods Pro 2. If one ear goes silent after recording, see the
[optional stereo workaround](#playback-recovery). Run only one LibrePods
implementation against a given headset.

## Features

- Independent Iced GUI, CLI and systemd user service.
- AAC-ELD microphone uplink, bounded decoder/PCM transport, native PipeWire source,
  clock-drift correction, demand-driven capture and immediate output mute.
  A 160 ms jitter reservoir prioritizes continuous capture over minimum latency.
- Noise control, Conversation Awareness, Personalized Volume, Off-mode option,
  adaptive filtering strength, stem noise-mode cycle and rename.
- Reported battery, primary/secondary ear state, device/model/firmware and settings.
- Optional standard BlueZ battery provider for desktop battery indicators.
- Optional pause-on-removal and Conversation Awareness volume reduction for one
  explicitly configured MPRIS player. No automatic resume or global volume changes.
See [architecture](ARCHITECTURE.md) for design details and
[sources](SOURCES.md) for attribution and related upstream work.

## Build and run

Run these commands from `linux-native/`. On Nix, enter `nix-shell` in each
terminal. Other distributions need Rust with edition 2024 support, pkg-config,
libclang and development libraries for D-Bus, PipeWire and FFmpeg.

```sh
cargo build --locked --features iced
target/debug/librepodsctl devices
target/debug/librepodsd --device AA:BB:CC:DD:EE:FF
```

Replace the example address with your paired device. In a second terminal,
run the GUI or use the CLI. Omit `--features iced` for a headless build.

```sh
target/debug/librepodsctl status
target/debug/librepodsctl settings
target/debug/librepods-ui
```

Use system Bluetooth settings to pair/connect your Pro 2. Select its normal A2DP
output and **AirPods high-quality microphone** as the recording input. Opening the
GUI does not activate capture. A recorder or volume meter activating the source
does. Closing the GUI leaves the daemon running. `librepodsctl disable` immediately
mutes the source and requests microphone STOP; `enable` permits capture again.
Known removal of both earbuds also suspends capture until one returns to an ear.

`set` success means the command was written, not that firmware accepted it. The
UI/status always show reported settings, never optimistic replacements. `refresh`
requests notifications again. Rename may only be reported after reconnecting.
Commands fail while disconnected and are never replayed on another connection.

## Configuration and services

The daemon reads `$XDG_CONFIG_HOME/librepods/config.json` if present.
The usual path is `~/.config/librepods/config.json`. Copy
[the example](deploy/config.example.json) and set your device address.

`--config PATH` selects another file. `--device` overrides the address.
`--disabled` starts with microphone capture disabled. Runtime permission
changes last until the daemon restarts. Headset settings stay on the headset.

Optional media integration is configured explicitly, for example:

```json
{
  "device":"AA:BB:CC:DD:EE:FF",
  "microphone_enabled":true,
  "media":{
    "player":"org.mpris.MediaPlayer2.vlc",
    "pause_on_removal":true,
    "duck_on_conversation":true
  }
}
```

Choose the exact MPRIS service name for your player. Volume reduction affects only
that player, to 25% of its previous volume. Restoration targets the same unique
D-Bus owner and occurs only if the value still equals the service's applied value;
other volume changes are preserved. No autoplay is performed. Conversation
Awareness works as a headset setting without this optional host-volume policy.

Set `"publish_battery":true` to register with BlueZ's optional BatteryProvider API.
It publishes the lower known earbud charge (including a real 0%); case charge stays
separate in LibrePods. Unsupported APIs or denied registration appear in status
and the GUI without interrupting controls or audio. This option does not enable
BlueZ experimental features or alter system-bus policy.

## Nix and systemd

Build with `nix-build package.nix` or add `--arg withGui false` for a headless
package. The package includes user units in `lib/systemd/user`.

On NixOS, adjust the path to the checkout in this configuration snippet.

```nix
{ pkgs, ... }:
let
  librepods = pkgs.callPackage ./librepods/linux-native/package.nix {};
in {
  environment.systemPackages = [ librepods ];
  systemd.packages = [ librepods ];
}
```

After rebuilding, create the configuration file above, stop any foreground
daemon and enable the service for your account.

```sh
systemctl --user daemon-reload
systemctl --user enable --now librepodsd.service
librepodsctl status
```

Alternatively, enable `librepodsd@AA:BB:CC:DD:EE:FF.service` with your own
address. Both units claim the same session-bus name, so enable only one.

## Source-only checks

```sh
nix-shell --run 'tools/check.sh'
```

Tests cover wire parsing, malformed inputs, settings validation, simulated AACP
sessions, bounded queues, decoder startup/faults, filter response and clock drift.
Private D-Bus tests exercise actual clients, exclusive ownership, MPRIS policy and the BlueZ battery-provider contract.
Private PipeWire graphs record a synthetic tone at multiple rates, check mute and
resume, demand/idle transitions, source teardown and recovery after server loss.
They do not open Bluetooth or touch your desktop audio graph. Set
`KEEP_TEST_ARTIFACTS=1` to retain the synthetic PCM and logs.

## Playback recovery

On AirPods Pro 2, one ear can go silent when recording ends even while Linux
reports stereo. Set `"recover_after_stop": true` in the configuration and
restart the daemon to try the workaround from
[PR #888](https://github.com/librepods-org/librepods/pull/888). It defaults off.

After a normal microphone STOP, the daemon waits 800 ms and requests a single
PipeWire Suspend on the matching A2DP sink. Existing links renegotiate playback.
In a local listening test both ears appeared to work after a brief audible gap.
The cause and the minimum necessary delay remain unknown. A new capture session,
disconnect or backend loss cancels pending recovery.

To inspect the sink manually, use the first command. The second deliberately
interrupts playback. Use it only after recording stops, with automatic recovery
disabled.

```sh
librepodsctl recover-playback --device AA:BB:CC:DD:EE:FF
librepodsctl recover-playback --device AA:BB:CC:DD:EE:FF --apply
```

The command requires one healthy matching sink. Success confirms that PipeWire
processed the request. Listen to both channels to verify the result.

## Limitations

Selecting the ordinary Bluetooth microphone may switch playback to HFP.
The daemon leaves system profile policy unchanged. Long calls, suspend and
resume, one-ear transitions and other headset models need more testing.
