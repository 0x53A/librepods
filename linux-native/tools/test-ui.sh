#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ ${1:-} != --inside ]]; then
  exec dbus-run-session -- xvfb-run -a -s "-screen 0 1024x900x24" env LIBREPODS_PRIVATE_BUS_TEST=1 bash tools/test-ui.sh --inside
fi
[[ ${LIBREPODS_PRIVATE_BUS_TEST:-} == 1 ]]
output=${TEST_OUTPUT:-$(mktemp -d /tmp/librepods-ui.XXXXXXXX)}
mkdir -p "$output"
pids=()
cleanup() {
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  for pid in "${pids[@]}"; do wait "$pid" 2>/dev/null || true; done
}
trap cleanup EXIT
timeout 30 target/debug/examples/mock-service > "$output/service.log" 2>&1 & pids+=("$!")
for _ in {1..50}; do target/debug/librepodsctl status > "$output/status.json" 2>/dev/null && break; sleep .1; done
target/debug/librepodsctl status > "$output/status.json"
timeout 30 target/debug/librepods-ui > "$output/ui.log" 2>&1 & pids+=("$!")
sleep 3
kill -0 "${pids[1]}"
target/debug/librepodsctl set noise-control transparency
sleep 2
magick import -window root "$output/client.png"
kill -0 "${pids[1]}"
desktop-file-validate deploy/org.librepods.Client.desktop
echo "GUI smoke-test artifacts: $output"
