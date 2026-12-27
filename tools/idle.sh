#!/usr/bin/env bash
# Protocolo de repouso prolongado: 3 abas (GitHub, YouTube parado, Discord),
# amostra PSS/RSS/CPU a cada 60 s por 11 min, para achar o piso real de RAM.
# Uso: ./tools/idle.sh [minutos]
set -uo pipefail
cd "$(dirname "$0")/.."

MINS=${1:-11}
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

(DISPLAY=:0 XAUTHORITY="$xauth" setsid env FLAME_ISOLATED=1 FLAME_STATS=1 FLAME_STATS_SECS=60 \
  ./build/flamebrowser "https://github.com" >/tmp/idle.log 2>&1 </dev/null &)
sleep 16
wid=$(xdotool search --onlyvisible --name '^FlameBrowser$' | tail -1)
xdotool windowactivate --sync "$wid" 2>/dev/null; sleep 1
for u in "https://www.youtube.com" "https://discord.com/app"; do
  xdotool key --clearmodifiers ctrl+t; sleep 2
  xdotool key --clearmodifiers ctrl+l; sleep 1
  xdotool type --clearmodifiers --delay 10 "$u"; sleep 1
  xdotool key --clearmodifiers Return; sleep 18
done
# deixa GitHub (estática) em foco: pior caso para CPU idle é site dinâmico,
# melhor caso é este; o alvo do teste é memória em repouso
xdotool key --clearmodifiers ctrl+shift+Tab; sleep 1
xdotool key --clearmodifiers ctrl+shift+Tab

for ((i = 1; i <= MINS * 60; i += 60)); do
  sleep 60
  s=$(grep -E 'pss=.*webprocs=' /tmp/idle.log | tail -1)
  printf 't=%3ds %s\n' "$i" "${s#\[stats\] }"
done
