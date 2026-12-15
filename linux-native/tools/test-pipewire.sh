#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ ${SKIP_BUILD:-0} != 1 ]]; then cargo build --locked --examples -j 2; fi
runtime=$(mktemp -d /tmp/librepods-test.XXXXXXXX)
export XDG_RUNTIME_DIR="$runtime" PIPEWIRE_RUNTIME_DIR="$runtime" PIPEWIRE_REMOTE=librepods-test
rate="${TEST_RATE:-64000}"
[[ $rate == 64000 || $rate == 48000 || $rate == 44100 ]] || { echo "Unsupported test rate" >&2; exit 1; }
unset PULSE_SERVER
pids=()
cleanup() {
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  for pid in "${pids[@]}"; do wait "$pid" 2>/dev/null || true; done
  if [[ ${KEEP_TEST_ARTIFACTS:-0} == 1 ]]; then echo "Test artifacts: $runtime"; else rm -rf "$runtime"; fi
}
trap cleanup EXIT
cat > "$runtime/pipewire.conf" <<CONFIG
context.properties = { core.daemon = true core.name = librepods-test default.clock.rate = $rate default.clock.quantum = 480 }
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
 { factory = spa-node-factory args = { factory.name = support.node.driver node.name = Dummy-Driver node.group = pipewire.dummy node.always-process = true priority.driver = 20000 } }
]
CONFIG
# No WirePlumber, BlueZ monitor, ALSA nodes, or access to the desktop graph.
pipewire -c "$runtime/pipewire.conf" > "$runtime/server.log" 2>&1 & pids+=("$!")
for _ in {1..100}; do [[ -S "$runtime/librepods-test" ]] && break; sleep .05; done
target/debug/examples/source-probe > "$runtime/source.log" 2>&1 & pids+=("$!")
pw-cat --record --raw --rate="$rate" --channels=1 --format=s16 --target=0 --properties='{"node.name":"librepods_test_recorder"}' - > "$runtime/capture.pcm" 2> "$runtime/recorder.log" & pids+=("$!")
# With no session manager, configure the two adapter ports explicitly.
for _ in {1..100}; do
  source_id=$(pw-dump | jq -r '.[] | select(.info.props["node.name"] == "librepods_mic_00_00_00_00_00_00") | .id')
  recorder_id=$(pw-dump | jq -r '.[] | select(.info.props["node.name"] == "librepods_test_recorder") | .id')
  [[ -n $source_id && -n $recorder_id ]] && break
  sleep .05
done
pw-cli set-param "$source_id" PortConfig '{ direction = Output mode = dsp format = { mediaType = audio mediaSubtype = raw format = F32P rate = 64000 channels = 1 position = [ MONO ] } }'
pw-cli set-param "$recorder_id" PortConfig "{ direction = Input mode = dsp format = { mediaType = audio mediaSubtype = raw format = F32P rate = $rate channels = 1 position = [ MONO ] } }"
linked=0
for _ in {1..100}; do
  if pw-link 'librepods_mic_00_00_00_00_00_00:capture_MONO' 'librepods_test_recorder:input_MONO' 2> "$runtime/link.log"; then linked=1; break; fi
  sleep .1
done
if [[ $linked == 0 ]]; then pw-link -io; pw-cli ls Node; cat "$runtime/server.log" "$runtime/source.log" "$runtime/link.log"; exit 1; fi
sleep 3
kill -INT "${pids[2]}"
wait "${pids[2]}" || true
target/debug/examples/check-pcm "$runtime/capture.pcm" "$rate"
wait "${pids[1]}"
cat "$runtime/source.log"
if pw-dump | jq -e '.[] | select(.info.props["node.name"] == "librepods_mic_00_00_00_00_00_00")' >/dev/null; then
  echo "Source remained published after shutdown" >&2
  exit 1
fi
if [[ ${TEST_RECOVERY:-0} == 1 ]]; then
  timeout 30 target/debug/examples/backend-probe > "$runtime/recovery.log" 2>&1 & pids+=("$!")
  for _ in {1..200}; do rg -q '^READY$' "$runtime/recovery.log" && break; sleep .05; done
  rg -q '^READY$' "$runtime/recovery.log"
  kill "${pids[0]}"
  wait "${pids[0]}" || true
  for _ in {1..200}; do rg -q '^LOST$' "$runtime/recovery.log" && break; sleep .05; done
  rg -q '^LOST$' "$runtime/recovery.log"
  pipewire -c "$runtime/pipewire.conf" > "$runtime/restarted-server.log" 2>&1 & pids+=("$!")
  wait "${pids[3]}"
  cat "$runtime/recovery.log"
fi
