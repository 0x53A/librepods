# Native Linux architecture

## Ownership and system integration

`librepodsd` runs in user mode on the session bus. BlueZ owns pairing, controllers
and normal A2DP transport; PipeWire/WirePlumber own playback/routing/defaults.
The daemon opens only the proprietary AACP BR/EDR L2CAP PSM 0x1001 on the adapter
with the selected paired, connected headset. It never scans, pairs, powers radios,
spoofs VendorID, resets profiles, restarts services or requests cross-host takeover.
A paired-device listing is available to choose the address explicitly.

One exclusive session-bus name prevents duplicate instances. Losing that bus or
SIGINT/SIGTERM mutes the source and shuts down the connection. The GUI and CLI
use D-Bus for service controls. The CLI also provides paired-device discovery and
an explicit native PipeWire recovery diagnostic described below.
The GUI has no Bluetooth or audio ownership. No media
passes over D-Bus. There is currently one configured headset per user session.

## Bluetooth/control actor

Connection setup has deadlines. A stable connection resets reconnect backoff;
failures back off to 30 seconds. Existing connected adapters are preferred over
stale cached devices on another adapter. No commands are queued while disconnected.
A connection-scoped bounded queue carries validated requests with deadlines and
one-shot receipts. Expired/cancelled queued requests are skipped. A successful
receipt means socket delivery, not firmware acceptance; status changes only from
validated device notifications. Notifications are parsed atomically. Disconnect
clears observed device information and closes the queue, preventing stale replay.
Only allowlisted controls with defined ranges have write APIs. No raw-packet API,
proximity secrets or optimistic settings cache is exposed.

## Audio path and clocking

AACP sequenced packets -> bounded decoder channel -> FFmpeg AAC-ELD worker ->
preallocated SPSC PCM ring -> native PipeWire `Audio/Source` process callback.

The worker owns all FFmpeg state, with bindings generated from installed headers.
Startup is acknowledged after decoder initialization. Channel/frame shapes are
validated. Entire SDUs are checked before decoding; at most 64 access units per
SDU bound work and temporary memory. Persistent decode errors or channel overflow
latch a fault; they do not cause endless in-call reset loops.

The realtime callback performs no allocation, locking, I/O or logging. It bounds
writes by mapped buffer capacity and requested frame count. A precomputed,
normalized 32-tap windowed-sinc phase bank follows independent headset/graph
clocks, with a 160 ms target reservoir and +/-1000 ppm correction. PipeWire handles
conversion to the graph/consumer rate. Queue feedback and initial priming account for the current
output block. The reservoir covers measured Pro 2 delivery jitter (30 ms batches
with gaps above 100 ms); a timing-only fixture guards this behavior. Overflow drops stale audio; underruns insert silence and reprime.
Permission and capture-state atomics gate output immediately; muted buffers are
zeroed and queued PCM discarded. No fixed gain, AGC or system-wide processing is
applied. Packet timestamps are parsed but their undocumented clock semantics are
not guessed for loss concealment.

## Independent backend lifecycle

PipeWire and decoder startup happen off the Bluetooth event loop. Settings remain
available while the audio backend is unavailable. PipeWire loss removes the old
source/worker and retries the backend after five seconds without reconnecting the
headset. Shutdown joins pending startup, decoder and source work; it does not
leave detached threads publishing old sources. Stream publication is acknowledged
before reporting readiness. Format negotiation follows when the source is linked.

Capture demand requires both a streaming source and an active outgoing PipeWire
link. Registry/link listeners track consumers on the main loop, including multiple
recorders and level meters; paused or removed links do not count. The realtime
callback reads only an atomic demand flag and immediately zeros/discards output
when the last active link disappears. A busy playback driver alone is not demand.
Demand plus permission starts capture unless both earbuds are known to be out of
the ears. One-ear insertion permits capture again without changing audio profiles. Demand loss/disable/fault mutes locally and
requests STOP. A START failure is latched until demand ends or capture is disabled.
Connection cleanup sends STOP only when this connection attempted START without
a successful STOP; an idle settings session does not send speculative STOPs.
Socket writes and queue operations have deadlines. One-ear playback loss after
STOP has been reproduced on Pro 2; recovery still requires physical validation.

## Playback recovery

The CLI and opt-in `recover_after_stop` experiment share `recovery.rs`.
The daemon schedules only after a successful ordinary STOP while the headset
remains worn or its ear state is unknown. A connection-local deadline is
discarded on restart, ear removal, backend loss or disconnect. A blocking
worker rechecks its cancellation token and source demand before sending
Suspend. A command already sent cannot be recalled. No retry or fallback. Default invocation inspects; `--apply` sends native Suspend to
one healthy sink matching the explicit Bluetooth address, BlueZ API and A2DP
profile. Selection never falls back to the default sink. A bound proxy and checked
object serial prevent numeric-ID reuse from redirecting the operation. Registry
enumeration and command processing use bounded server roundtrips.

PipeWire 1.6.6's Pulse suspend handler uses this same command; its resume request
does nothing. Native Suspend deactivates the node and clears negotiated formats,
allowing existing graph links to renegotiate. There is no profile-cycle fallback,
autoplay, routing change or Bluetooth reconnect. Processing acknowledgement does
not prove acoustic recovery; a timeout leaves delivery uncertain and must not
trigger an automatic retry. Synthetic graph tests verify retained node/link
identities and an untouched unrelated sink, not the headset transport itself.

## Optional media policy

A separate opt-in actor consumes a bounded latest-state channel, so a slow player
cannot block microphone transport or control requests. It targets one explicitly
configured MPRIS player. Both-bud removal can pause a currently playing player;
there is no automatic resume. Conversation status can reduce that player's volume.
Saved volume is restored only on the same unique D-Bus owner and only when current
volume still matches the applied value. Manual changes are preserved by this
compare-and-restore rule (same-value user intent cannot be distinguished). Errors
are visible separately from audio errors. Defaults do not enable media policy.

## Optional desktop battery reporting

A separate latest-state actor registers the standard BlueZ BatteryProvider API on
the selected device's adapter. It exports ObjectManager and BatteryProvider1 over
a dedicated system-bus connection; the lower known earbud charge is used, with
unknown sentinels excluded and 0% preserved. Case charge is never headset charge.
Registration is opt-in and requires host API/policy support. Failures are reported
separately, retried with backoff, and never block the Bluetooth/audio actor. BlueZ
owner replacement forces registration again; disconnect unregisters the provider.
No experimental BlueZ setting or system policy is changed by the daemon.

## API and configuration

Session bus/interface `org.librepods.Service1`, object `/org/librepods/Service1`.
`ApiVersion` is 1. `Status()` returns JSON matching `control::Status`.
`SetEnabled(bool)` controls microphone permission. `SetSetting(name,value)`,
`Rename(name)` and `Refresh()` perform bounded device requests. State distinguishes
Bluetooth connectivity, microphone health, media-policy errors and reported
headset values. Clients currently poll status while open; no PCM or notification
history is accumulated. The experimental JSON schema permits additive fields.

Startup configuration is strict JSON with an explicit device, microphone default
and optional MPRIS policy. CLI device overrides configuration; `--disabled` wins.
Runtime microphone permission is not persisted. Headset preferences are owned by
the headset and not overwritten on reconnect. Packaging installs user units,
launcher and documentation, with no post-install activation.

## Validation boundary

Pure tests, simulated transport/session tests, native FFmpeg decoding tests,
private session-bus control/MPRIS tests and real private PipeWire graph tests are
available. They do not access physical Bluetooth/audio devices. Firmware quirks,
end-to-end acoustic quality, suspend/resume and other hardware need further testing.
