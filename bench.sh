#!/usr/bin/env bash
# Bench do FlameBrowser: PSS/RSS/CPU por processo, contagem de WebProcess,
# estado das abas. Sempre reporta PSS (não RSS) para memória atribuível.
#
# Uso: ./bench.sh <rotulo> [url1 url2 url3]
#   BENCH_SETTLE=25  segundos de espera antes de medir
#   BENCH_WIN=10     janela de amostragem de CPU
set -uo pipefail
cd "$(dirname "$0")"

label="${1:?rotulo}"; shift || true
urls=("$@")
[[ ${#urls[@]} -eq 0 ]] && urls=("https://github.com")
SETTLE=${BENCH_SETTLE:-25}
WIN=${BENCH_WIN:-10}

xauth=""
if [[ -r /tmp/flame-xauth ]]; then
  xauth=$(cat /tmp/flame-xauth)
fi
if [[ -z "$xauth" || ! -r "$xauth" ]]; then
  for p in /proc/[0-9]*/environ; do
    { d=$(tr '\0' '\n' < "$p" 2>/dev/null | sed -n 's/^DISPLAY=//p'); } 2>/dev/null || continue
    x=$(tr '\0' '\n' < "$p" 2>/dev/null | sed -n 's/^XAUTHORITY=//p')
    if [[ "$d" == ":0" && -n "$x" && -r "$x" ]]; then xauth="$x"; break; fi
  done
  [[ -n "$xauth" ]] && echo "$xauth" > /tmp/flame-xauth
fi
export DISPLAY="${DISPLAY:-:0}" XAUTHORITY="$xauth"

# limpa instância anterior
for p in $(pgrep -x flamebrowser); do kill "$p" 2>/dev/null; done
for p in $(pgrep -x WebKitWebProces) $(pgrep -x WebKitNetworkPr); do
  kill -CONT "$p" 2>/dev/null; kill -9 "$p" 2>/dev/null
done
sleep 2

start_ts=$(date +%s%3N)
(DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" setsid env FLAME_ISOLATED=1 ./build/flamebrowser "${urls[0]}" \
   >"/tmp/bench_$label.log" 2>&1 </dev/null &)
sleep 12
ui=$(pgrep -x flamebrowser | head -1)
wid=$(xdotool search --onlyvisible --name '^FlameBrowser$' 2>/dev/null | tail -1)
xdotool windowactivate --sync "$wid" 2>/dev/null

# abre as demais abas via Ctrl+T + digitação (teclas vão para a janela focada;
# xdotool key --window usa XSendEvent, que o GTK ignora)
for ((i = 1; i < ${#urls[@]}; i++)); do
  xdotool windowactivate --sync "$wid" 2>/dev/null
  sleep 1
  xdotool key --clearmodifiers ctrl+t 2>/dev/null; sleep 2
  xdotool key --clearmodifiers ctrl+l 2>/dev/null; sleep 1
  xdotool type --clearmodifiers --delay 12 "${urls[$i]}" 2>/dev/null
  xdotool key --clearmodifiers Return 2>/dev/null
  sleep 8
done
load_ms=$(( $(date +%s%3N) - start_ts ))
ntabs=$(grep -oE 'idx=[0-9]+' "/tmp/bench_$label.log" 2>/dev/null | sort -u | wc -l)
printf 'Abas_vistas_no_log\t%s\n' "$ntabs"

sleep "$SETTLE"

# --- coleta ---
pss_of() { awk '/^Pss:/{p+=$2}END{print p+0}' "/proc/$1/smaps_rollup" 2>/dev/null; }
rss_of() { awk '/^Rss:/{p+=$2}END{print p+0}' "/proc/$1/smaps_rollup" 2>/dev/null; }
cpu_of() { awk '{print $14+$15}' "/proc/$1/stat" 2>/dev/null; }   # jiffies

pids_engine() { pgrep -x WebKitWebProces 2>/dev/null; }
np=$(pgrep -x WebKitNetworkPr 2>/dev/null | head -1)

# CPU: duas amostras
declare -A c0
allp=("$ui")
for p in $(pids_engine); do allp+=("$p"); done
[[ -n "${np:-}" ]] && allp+=("$np")
for p in "${allp[@]}"; do c0[$p]=$(cpu_of "$p"); done
sleep "$WIN"
hz=$(getconf CLK_TCK)

tot_pss=0; tot_rss=0; tot_cpu=0; peak=0; peak_pid=""
printf '%s\n' "--- $label ---"
printf '%-8s %-18s %8s %8s %7s\n' PID NOME PSS_MB RSS_MB CPU_pct
for p in "${allp[@]}"; do
  [[ -r "/proc/$p/stat" ]] || continue
  name=$(cat "/proc/$p/comm" 2>/dev/null)
  pss=$(pss_of "$p"); rss=$(rss_of "$p")
  c1=$(cpu_of "$p"); c=$(( ${c1:-0} - ${c0[$p]:-0} ))
  pct=$(awk -v c="$c" -v hz="$hz" -v w="$WIN" 'BEGIN{printf "%.1f", 100*c/(hz*w)}')
  printf '%-8s %-18s %8.1f %8.1f %7s\n' "$p" "$name" \
    "$(awk -v k="$pss" 'BEGIN{print k/1024}')" "$(awk -v k="$rss" 'BEGIN{print k/1024}')" "$pct"
  tot_pss=$((tot_pss + pss)); tot_rss=$((tot_rss + rss))
  tot_cpu=$(awk -v a="$tot_cpu" -v b="$pct" 'BEGIN{printf "%.1f", a+b}')
  if awk -v a="$pct" -v b="$peak" 'BEGIN{exit !(a>b)}'; then peak=$pct; peak_pid=$p; fi
done

nweb=$(pids_engine | wc -l)
printf '\nRESUMO\t%s\n' "$label"
printf 'PSS_total_MB\t%.1f\n' "$(awk -v k=$tot_pss 'BEGIN{print k/1024}')"
printf 'RSS_total_MB\t%.1f\n' "$(awk -v k=$tot_rss 'BEGIN{print k/1024}')"
printf 'CPU_total_pct\t%.1f\n' "$(awk -v c=$tot_cpu 'BEGIN{print c}')"
printf 'CPU_pico_pct\t%s (pid %s)\n' "$peak" "${peak_pid:-}"
printf 'WebProcesses\t%s\n' "$nweb"
printf 'NetworkProcess_MB\t%.1f\n' "$(awk -v k="$(pss_of "${np:-0}")" 'BEGIN{print k/1024}')"
printf 'UI_MB\t%.1f\n' "$(awk -v k="$(pss_of "$ui")" 'BEGIN{print k/1024}')"
printf 'ZRAM_usada_MB\t%s\n' "$(free -m | awk '/^Swap:/{print $3}')"
printf 'RAM_disponivel_MB\t%s\n' "$(free -m | awk '/^Mem:/{print $7}')"
printf 'Load_ms\t%s\n' "$load_ms"

# CPU agregada dos WebProcess (para o total da linha)
tot=$(for p in "${allp[@]}"; do :; done; echo)
echo
echo "== pressão de memória: $(head -1 /proc/pressure/memory)"
echo "== ZRAM/swap: $(free -m | awk '/^Swap:/{print "usada="$3"MB livre="$4"MB"}')"
