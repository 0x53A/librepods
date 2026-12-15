#!/usr/bin/env bash
# Synthetic private graph only: no BlueZ, desktop graph, physical audio or headset.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --bin librepodsctl -j 2
runtime=$(mktemp -d /tmp/librepods-recovery.XXXXXXXX)
export XDG_RUNTIME_DIR="$runtime" PIPEWIRE_RUNTIME_DIR="$runtime" PIPEWIRE_REMOTE=librepods-recovery
pids=()
cleanup() {
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  for pid in "${pids[@]}"; do wait "$pid" 2>/dev/null || true; done
  if [[ ${KEEP_TEST_ARTIFACTS:-0} == 1 ]]; then echo "Artifacts: $runtime"; else rm -rf "$runtime"; fi
}
trap cleanup EXIT
cat > "$runtime/pipewire.conf" <<'CONFIG'
context.properties = { core.daemon = true core.name = librepods-recovery default.clock.rate = 48000 default.clock.quantum = 480 }
context.spa-libs = { support.* = support/libspa-support audio.convert.* = audioconvert/libspa-audioconvert }
context.modules = [
 { name = libpipewire-module-protocol-native }
 { name = libpipewire-module-client-node }
 { name = libpipewire-module-metadata }
 { name = libpipewire-module-spa-node-factory }
 { name = libpipewire-module-adapter }
 { name = libpipewire-module-link-factory }
 { name = libpipewire-module-access args = { access.force = unrestricted } }
]
context.objects = [
 { factory = spa-node-factory args = { factory.name = support.node.driver node.name = Dummy-Driver priority.driver = 20000 } }
 { factory = adapter args = { factory.name = support.null-audio-sink node.name = recovery_target media.class = Audio/Sink audio.position = [ FL FR ] device.api = bluez5 api.bluez5.address = "00:00:00:00:00:01" api.bluez5.profile = a2dp-sink } }
 { factory = adapter args = { factory.name = support.null-audio-sink node.name = recovery_decoy media.class = Audio/Sink audio.position = [ FL FR ] device.api = bluez5 api.bluez5.address = "00:00:00:00:00:02" api.bluez5.profile = a2dp-sink } }
]
CONFIG
pipewire -c "$runtime/pipewire.conf" > "$runtime/server.log" 2>&1 & pids+=("$!")
for _ in {1..100}; do [[ -S "$runtime/librepods-recovery" ]] && break; sleep .05; done
pw-cat --playback --raw --rate=48000 --channels=2 --format=s16 --target=0 --properties='{"node.name":"recovery_player"}' /dev/zero > "$runtime/player.log" 2>&1 & pids+=("$!")
for _ in {1..100}; do
  pw-dump > "$runtime/graph.json"
  sink=$(jq -r '.[]|select(.info.props["node.name"]=="recovery_target")|.id' "$runtime/graph.json")
  player=$(jq -r '.[]|select(.info.props["node.name"]=="recovery_player")|.id' "$runtime/graph.json")
  [[ -n $sink && -n $player ]] && break
  sleep .05
done
pw-cli set-param "$sink" PortConfig '{ direction = Input mode = dsp format = { mediaType = audio mediaSubtype = raw format = F32P rate = 48000 channels = 2 position = [ FL FR ] } }' > "$runtime/ports.log"
pw-cli set-param "$player" PortConfig '{ direction = Output mode = dsp format = { mediaType = audio mediaSubtype = raw format = F32P rate = 48000 channels = 2 position = [ FL FR ] } }' >> "$runtime/ports.log"
pw-link recovery_player:output_FL recovery_target:playback_FL
pw-link recovery_player:output_FR recovery_target:playback_FR
sleep .2
pw-dump > "$runtime/before.json"
target/debug/librepodsctl recover-playback --device 00:00:00:00:00:01 > "$runtime/inspect.json"
jq -e '.action == "inspection-only" and .initial_state == "running"' "$runtime/inspect.json" >/dev/null
target/debug/librepodsctl recover-playback --device 00:00:00:00:00:01 --apply > "$runtime/recover.json"
jq -e '.action | startswith("suspend-processed;")' "$runtime/recover.json" >/dev/null
for _ in {1..40}; do
  pw-dump > "$runtime/after.json"
  jq -e '.[]|select(.info.props["node.name"]=="recovery_target" and .info.state=="running")' "$runtime/after.json" >/dev/null && break
  sleep .05
done
jq -e '.[]|select(.info.props["node.name"]=="recovery_target" and .info.state=="running")' "$runtime/after.json" >/dev/null
# No node or link replacement, and the unrelated sink's identity/state is unchanged.
for snapshot in before after; do
  jq '[.[]|select(.type=="PipeWire:Interface:Link" or (.type=="PipeWire:Interface:Node" and (.info.props["node.name"]|startswith("recovery_"))))|{id,serial:.info.props["object.serial"],type,name:.info.props["node.name"],state:.info.state}]|sort_by(.id)' "$runtime/$snapshot.json" > "$runtime/$snapshot-identities.json"
done
diff -u "$runtime/before-identities.json" "$runtime/after-identities.json"
if target/debug/librepodsctl recover-playback --device 00:00:00:00:00:03 --apply > "$runtime/missing.log" 2>&1; then
  echo 'Recovery accepted a missing device' >&2; exit 1
fi
cat "$runtime/recover.json"
echo 'Native recovery preserved target, unrelated sink and active playback links'
