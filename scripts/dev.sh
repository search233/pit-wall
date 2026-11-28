#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "$0")/.."
if ! command -v curl >/dev/null; then
  echo 'scripts/dev.sh requires curl to check backend readiness' >&2
  exit 1
fi
if [[ ! -x frontend/node_modules/.bin/vite ]]; then
  (unset F1_TV_JWT; cd frontend && npm ci)
fi

# Give each service its own process group, including Cargo/Vite helpers.
set -m
backend_pid=
frontend_pid=
cleanup() {
  trap - EXIT
  trap '' INT TERM HUP
  for pid in "$backend_pid" "$frontend_pid"; do
    if [[ -n $pid ]]; then
      kill -TERM -- "-$pid" 2>/dev/null || true
    fi
  done
  wait || true
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

cargo run --locked -p pit-wall-backend -- serve 127.0.0.1:3000 "$@" </dev/null &
backend_pid=$!
# On a cold build, expose the UI only after its proxy target is ready.
until curl --noproxy '*' --max-time 1 -fsS http://127.0.0.1:3000/api/status >/dev/null 2>&1; do
  if ! kill -0 "$backend_pid" 2>/dev/null; then
    wait "$backend_pid"
    exit 1
  fi
  sleep 0.2
done

(
  cd frontend
  unset F1_TV_JWT
  exec ./node_modules/.bin/vite --host 127.0.0.1 --port 5173 --strictPort
) </dev/null &
frontend_pid=$!
wait -n
