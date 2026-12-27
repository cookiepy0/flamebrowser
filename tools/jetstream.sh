#!/usr/bin/env bash
# Roda o JetStream 3.0 no FlameBrowser e imprime o score do console.
# Uso: ./tools/jetstream.sh <tag> [timeout_s] [tests] [iteracoes] [env...]
#   tests     = "all" ou lista separada por virgula
#   iteracoes = testIterationCount (0 = default do benchmark)
# Resto dos argumentos = pares VAR=VAL passados ao navegador.
set -uo pipefail
cd "$(dirname "$0")/.."

TAG=${1:?tag}
TO=${2:-1800}
TESTS=${3:-all}
ITER=${4:-0}
shift 4 2>/dev/null || true

xauth=$(cat /tmp/flame-xauth 2>/dev/null || true)
if [[ -z "$xauth" || ! -r "$xauth" ]]; then
  for p in /proc/[0-9]*/environ; do
    d=$(tr '\0' '\n' < "$p" 2>/dev/null | sed -n 's/^DISPLAY=//p') || continue
    x=$(tr '\0' '\n' < "$p" 2>/dev/null | sed -n 's/^XAUTHORITY=//p')
    if [[ "$d" == :0 && -n "$x" && -r "$x" ]]; then xauth=$x; echo "$x" > /tmp/flame-xauth; break; fi
  done
fi
export DISPLAY=:0 XAUTHORITY="$xauth"

for p in $(pgrep -x flamebrowser); do kill "$p" 2>/dev/null; done
sleep 1
for p in $(pgrep -x WebKitWebProces) $(pgrep -x WebKitNetworkPr); do
  kill -CONT "$p" 2>/dev/null; kill -9 "$p" 2>/dev/null
done
sleep 2

q="?startAutomatically=1&dumpJSONResults=1"
[[ "$TESTS" != "all" ]] && q+="&testList=$TESTS"
[[ "$ITER" != "0" ]] && q+="&testIterationCount=$ITER"
log=/tmp/js_$TAG.log
url="https://browserbench.org/JetStream/$q"

(DISPLAY=:0 XAUTHORITY="$xauth" setsid env FLAME_ISOLATED=1 FLAME_CONSOLE=1 FLAME_STATS=1 \
  FLAME_STATS_SECS=30 "$@" ./build/flamebrowser "$url" >"$log" 2>&1 </dev/null &)

# espera o score aparecer no stdout (console do site)
deadline=$((SECONDS + TO))
while (( SECONDS < deadline )); do
  if grep -q 'Overall Score' "$log" 2>/dev/null; then break; fi
  if ! pgrep -x flamebrowser >/dev/null; then echo "$TAG|navegador-morreu"; break; fi
  sleep 10
done

echo "== $TAG"
grep -E 'Overall|Total-Time|^Score|Running|error|Error' "$log" | tail -40
s=$(grep -E 'pss=.*webprocs=' "$log" | tail -1)
echo "pico-ram: ${s:-sem-amostra}"
pgrep -x WebKitWebProces >/dev/null && for p in $(pgrep -x WebKitWebProces); do
  printf '  pid=%s pss=%sMB\n' "$p" "$(awk '/^Pss:/{s+=$2}END{printf "%.0f",s/1024}' /proc/$p/smaps_rollup 2>/dev/null)"
done
