#!/usr/bin/env bash
# Roda o JetStream 3.0 teste a teste (um WebProcess novo por teste) porque a
# suite completa derruba o WebProcess com SIGILL dentro do codigo gerado pelo
# JIT do JavaScriptCore nesta CPU (Wolfdale/E5300 nao tem SSE4.1/SSE4.2).
# Cada teste isolado passa; a morte acontece no encadeamento/teardown.
#
# Uso: ./tools/jsbench.sh [tests|all] [saida.tsv] [timeout_por_teste]
# Saida: TSV  teste  score  avg_ms  total_ms  wall_ms
set -uo pipefail
cd "$(dirname "$0")/.."

ALL_TESTS="cdjs first-inspector-code-load multi-inspector-code-load octane-code-load
crypto delta-blue earley-boyer gbemu mandreel navier-stokes pdfjs raytrace regexp-octane
richards splay typescript-octane validatorjs hash-map doxbee-promise doxbee-async
ai-astar gaussian-blur stanford-crypto-aes stanford-crypto-pbkdf2 stanford-crypto-sha256
json-stringify-inspector json-parse-inspector bigint-noble-bls12-381 bigint-noble-secp256k1
bigint-noble-ed25519 bigint-paillier bigint-bigdenary proxy-mobx proxy-vue mobx-startup
jsdom-d3-startup web-ssr raytrace-public-class-fields raytrace-private-class-fields
typescript-lib async-fs sync-fs lazy-collections js-tokens threejs quicksort-wasm
gcc-loops-wasm tsf-wasm richards-wasm sqlite3-wasm transformersjs-bert-wasm
transformersjs-whisper-wasm tfjs-wasm tfjs-wasm-simd argon2-wasm babylonjs-startup-es5
babylonjs-startup-es6 babylonjs-scene-es5 babylonjs-scene-es6 bomb-workers segmentation
8bitbench-wasm zlib-wasm dotnet-interp-wasm dotnet-aot-wasm j2cl-box2d-wasm
prismjs-startup-es6 prismjs-startup-es5 intl"

TESTS=${1:-all}
OUT=${2:-/tmp/jsbench.tsv}
TO=${3:-300}
[[ "$TESTS" == "all" ]] && TESTS=$(tr '\n' ' ' <<<"$ALL_TESTS")
TESTS=${TESTS//,/ }

xauth=$(cat /tmp/flame-xauth 2>/dev/null || true)
if [[ -z "$xauth" || ! -r "$xauth" ]]; then
  for p in /proc/[0-9]*/environ; do
    d=$(tr '\0' '\n' <"$p" 2>/dev/null | sed -n 's/^DISPLAY=//p') || continue
    x=$(tr '\0' '\n' <"$p" 2>/dev/null | sed -n 's/^XAUTHORITY=//p')
    if [[ "$d" == :0 && -n "$x" && -r "$x" ]]; then xauth=$x; echo "$x" >/tmp/flame-xauth; break; fi
  done
fi
export DISPLAY=:0 XAUTHORITY="$xauth"

kill_all() {
  for p in $(pgrep -x flamebrowser); do kill "$p" 2>/dev/null; done
  sleep 1
  for p in $(pgrep -x WebKitWebProces) $(pgrep -x WebKitNetworkPr); do
    kill -CONT "$p" 2>/dev/null; kill -9 "$p" 2>/dev/null
  done
  sleep 1
}

: >"$OUT"
for t in $TESTS; do
  log=/tmp/jsb_$t.log
  kill_all
  (DISPLAY=:0 XAUTHORITY="$xauth" setsid env FLAME_ISOLATED=1 FLAME_PROBE=1 \
    ./build/flamebrowser \
    "https://browserbench.org/JetStream/?startAutomatically=1&testList=$t" \
    >"$log" 2>&1 </dev/null &)
  end=$((SECONDS + TO))
  while ((SECONDS < end)); do
    grep -q "^TESTE $t ::" "$log" 2>/dev/null && break
    grep -q 'terminou' "$log" 2>/dev/null && break
    sleep 3
  done
  sleep 2
  line=$(grep "^TESTE $t ::" "$log" 2>/dev/null | head -1)
  if [[ -n "$line" ]]; then
    score=$(sed -E 's/.*Score=([^ ]+).*/\1/' <<<"$line")
    avg=$(sed -E 's/.*Average-time=([0-9.]+) ms.*/\1/' <<<"$line")
    tot=$(sed -E 's/.*Total-time=([0-9.]+) ms.*/\1/' <<<"$line")
    wall=$(sed -E 's/.*Wall-time=([0-9.]+) ms.*/\1/' <<<"$line")
    printf '%s\t%s\t%s\t%s\t%s\n' "$t" "${score:-?}" "${avg:-?}" "${tot:-?}" "${wall:-?}" >>"$OUT"
    echo "[$SECONDS] $t score=$score wall=${wall}ms"
  else
    printf '%s\tCRASH\t-\t-\t-\n' "$t" >>"$OUT"
    echo "[$SECONDS] $t CRASH"
  fi
done
kill_all
echo "== tabela: $OUT"
sort -t$'\t' -k5,5 -gr "$OUT" | column -t -s$'\t'
