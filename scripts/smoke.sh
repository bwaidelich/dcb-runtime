#!/usr/bin/env bash
# Smoke test: serves the playground's course-simple fixture and checks
# each status the API answers with, projections, and a race for one seat.
#
#   scripts/smoke.sh memory             the host built here, events in its memory
#   scripts/smoke.sh http               the host built here, over the DCB HTTP API that
#                                       DCB_STORE names – an empty store, without a c1 or a race
#   scripts/smoke.sh compose <store>    examples/<store>.yml – postgres, umadb, tephra,
#                                       axonserver, eventsourcingdb – and what happens when
#                                       the store goes away
#
# `compose` runs the image named by DCB_IMAGE, the published one by
# default, with the model it fetches by URL.
#
# Needs curl and jq; `compose` Docker, the others `npm run build`, and
# `cargo build --release` in hosts/rust.
set -euo pipefail
cd "$(dirname "$0")/.."

HTTP_PORT="${HTTP_PORT:-18081}"
NAME="dcb-runtime-smoke-$$"
HOST=hosts/rust/target/release/dcb-runtime-host
MODEL=playground/fixtures/course-simple.dcb.json
API="http://127.0.0.1:$HTTP_PORT"
# Failures only, unless asked for more.
export DCB_LOG="${DCB_LOG:-error}"

usage() {
  echo "usage: $0 memory | http (with DCB_STORE) | compose <store>" >&2
  exit 2
}
MODE="${1:-}"
case "$MODE" in
  memory) export DCB_STORE="memory://" ;;
  http) [[ -n "${DCB_STORE:-}" ]] || usage ;;
  compose) EXAMPLE="examples/${2:-}.yml"; [[ -f "$EXAMPLE" ]] || usage ;;
  *) usage ;;
esac
echo "$*"

server=""
OVERRIDE=""
compose() { docker compose -p "$NAME" -f "$EXAMPLE" -f "$OVERRIDE" "$@"; }
cleanup() {
  [[ -n "$server" ]] && kill "$server" 2>/dev/null || true
  if [[ -n "$OVERRIDE" ]]; then
    compose down -v >/dev/null 2>&1 || true
    rm -f "$OVERRIDE"
  fi
}
trap cleanup EXIT

if [[ "$MODE" == compose ]]; then
  OVERRIDE="$(mktemp)"
  # A store that went away is noticed by the timeout at the latest.
  cat >"$OVERRIDE" <<YAML
services:
  runtime:
    image: ${DCB_IMAGE:-ghcr.io/bwaidelich/dcb-runtime:latest}
    environment:
      DCB_INSTANCES: "8"
      DCB_STORE_TIMEOUT: 3s
    ports: !override
      - "127.0.0.1:$HTTP_PORT:8080"
YAML
  compose up -d --quiet-pull
else
  "$HOST" serve "$MODEL" --listen "127.0.0.1:$HTTP_PORT" --instances 8 --with-docs --with-projections &
  server=$!
fi
# A store may take half a minute to start, and the image compiles the
# component on its first start.
for _ in $(seq 1 600); do
  curl -sf "$API/health" >/dev/null 2>&1 && break
  if [[ -n "$server" ]] && ! kill -0 "$server" 2>/dev/null; then echo "the host did not start" >&2; exit 1; fi
  sleep 0.2
done

failures=0
expect() {
  local want="$1" what="$2" got
  shift 2
  got="$(curl -s --max-time 20 -o /dev/null -w '%{http_code}' "$@" || true)"
  if [[ "$got" == "$want" ]]; then
    echo "  ✓ $what → $want"
  else
    echo "  ✗ $what: expected $want, got $got"; failures=$((failures + 1))
  fi
}

# What a jq filter makes of a response.
shows() {
  local want="$1" what="$2" filter="$3" got
  shift 3
  got="$(curl -s --max-time 20 "$@" | jq -r "$filter" 2>/dev/null || true)"
  if [[ "$got" == "$want" ]]; then
    echo "  ✓ $what → $want"
  else
    echo "  ✗ $what: expected $want, got $got"; failures=$((failures + 1))
  fi
}

expect 200 'health' "$API/health"
shows 'ok null' 'health, empty store' '"\(.status) \(.store.head)"' "$API/health"
shows 'true' 'health, the store has a name' '.store.name | length > 0' "$API/health"
shows 'true' 'health, durationMs' '.store.durationMs | type == "number"' "$API/health"
expect 200 'contract' "$API/openapi.json"
shows 'true' 'contract describes /health' '.paths["/health"].get != null' "$API/openapi.json"
expect 200 'docs' "$API/docs"
expect 200 'define c1' -X POST "$API/commands/DefineCourse" -H 'content-type: application/json' -d '{"courseId":"c1","capacity":1}'
expect 422 'define c1 again' -X POST "$API/commands/DefineCourse" -H 'content-type: application/json' -d '{"courseId":"c1","capacity":1}'
expect 400 'mistyped arguments' -X POST "$API/commands/DefineCourse" -H 'content-type: application/json' -d '{"courseId":"c2","capacity":"1"}'
expect 400 'an undeclared argument' -X POST "$API/commands/DefineCourse" -H 'content-type: application/json' -d '{"courseId":"c2","capacity":1,"x":1}'
expect 400 'no JSON' -X POST "$API/commands/DefineCourse" -H 'content-type: application/json' -d '{'
expect 404 'no such command' -X POST "$API/commands/Nope" -H 'content-type: application/json' -d '{}'
expect 200 'subscribe s1' -X POST "$API/commands/SubscribeStudentToCourse" -H 'content-type: application/json' -d '{"courseId":"c1","studentId":"s1"}'
expect 422 'subscribe s2, course full' -X POST "$API/commands/SubscribeStudentToCourse" -H 'content-type: application/json' -d '{"courseId":"c1","studentId":"s2"}'

# The last event appended is the head, and what a projection last folded:
# positions are the store's own strings, so all that can be said of them
# is where they turn up again.
head="$(curl -s --max-time 20 "$API/health" | jq -r '.store.head')"
shows 'string' 'health, head' '.store.head | type' "$API/health"
expect 404 'no /read' -X POST "$API/read"

# Projections, over the same two events.
shows 'true' 'contract describes projections' '.paths["/projections/CourseCapacity"].get != null' "$API/openapi.json"
shows '1 string' 'project capacity' '"\(.value) \(.position | type)"' "$API/projections/CourseCapacity?courseId=c1"
shows "[\"s1\"] $head" 'project subscribed students' '"\(.value | tojson) \(.position)"' "$API/projections/CourseSubscribedStudentIds?courseId=c1"
shows '0 null' 'project, nothing folded' '"\(.value) \(.position)"' "$API/projections/CourseCapacity?courseId=c9"
shows 'no-store' 'project, not cached' '.' -o /dev/null -w '"%header{cache-control}"' "$API/projections/CourseCapacity?courseId=c1"
expect 400 'project, a tag missing' "$API/projections/CourseCapacity"
expect 400 'project, an unknown parameter' "$API/projections/CourseCapacity?courseId=c1&x=1"
expect 400 'project, a parameter twice' "$API/projections/CourseCapacity?courseId=c1&courseId=c2"
expect 404 'no such projection' "$API/projections/Nope"

# A race for the last seat: the append condition must let exactly one
# subscription through; the others are refused (422) or, having lost
# every retry, told to retry (409) – never accepted twice.
curl -s --max-time 20 -o /dev/null -X POST "$API/commands/DefineCourse" -H 'content-type: application/json' -d '{"courseId":"race","capacity":1}'
statuses="$(for i in $(seq 1 40); do
  curl -s --max-time 20 -o /dev/null -w '%{http_code}\n' -X POST "$API/commands/SubscribeStudentToCourse" \
    -H 'content-type: application/json' -d "{\"courseId\":\"race\",\"studentId\":\"r$i\"}" &
done; wait)"
accepted="$(grep -c '^200$' <<<"$statuses" || true)"
others="$(grep -vc '^\(200\|409\|422\)$' <<<"$statuses" || true)"
if [[ "$accepted" == 1 && "$others" == 0 ]]; then
  echo "  ✓ 40 racing for one seat → 1 accepted ($(sort <<<"$statuses" | uniq -c | tr -s ' ' | paste -sd, -))"
else
  echo "  ✗ 40 racing for one seat: $(sort <<<"$statuses" | uniq -c | tr -s ' ' | paste -sd, -)"; failures=$((failures + 1))
fi

if [[ "$MODE" != compose ]]; then
  if out="$("$HOST" run "$MODEL" DefineCourse '{"courseId":"c3","capacity":1}')" && [[ "$out" == *'"position"'* ]]; then
    echo "  ✓ run → published"
  else
    echo "  ✗ run: $out"; failures=$((failures + 1))
  fi
else
  for gone in store gateway; do
    compose stop "$gone" >/dev/null 2>&1
    expect 503 "health, $gone gone" "$API/health"
    shows 'true' "health, $gone gone, still named" '.store.name | length > 0' "$API/health"
    expect 503 "project, $gone gone" "$API/projections/CourseCapacity?courseId=c1"
    expect 503 "define, $gone gone" -X POST "$API/commands/DefineCourse" -H 'content-type: application/json' -d '{"courseId":"c4","capacity":1}'
  done
fi

[[ $failures -eq 0 ]] && echo "all passed" || { echo "$failures failed"; exit 1; }
