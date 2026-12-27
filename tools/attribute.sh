#!/usr/bin/env bash
# Atribui WebProcess -> site com evidência:
#  1) parte com 1 site; cada site novo é adicionado e os PIDs novos são
#     registrados (o processo criado na navegação é do site navegado);
#  2) para cada WebProcess, imprime smaps_rollup completo (Pss_Anon = heap JS/DOM,
#     Pss_File = código/recursos mapeados, Pss_Shmem = superfícies compartilhadas).
# Uso: ./tools/attribute.sh
set -uo pipefail
cd "$(dirname "$0")/.."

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
for p in $(pgrep -x WebKitWebProces) $(pgrep -x WebKitNetworkPr); do
  kill -CONT "$p" 2>/dev/null; kill -9 "$p" 2>/dev/null
done
sleep 2

snap() {
  echo "-- snapshot: $1"
  printf '   %-8s %-18s %8s %8s %8s %8s %8s\n' PID NOME PSS_KB ANON FILE SHMEM DIRTY
  for p in $(pgrep -x WebKitWebProces) $(pgrep -x WebKitNetworkPr) $(pgrep -x flamebrowser); do
    r=/proc/$p/smaps_rollup
    [[ -r $r ]] || continue
    pss=$(awk '/^Pss:/{print $2}' "$r")
    anon=$(awk '/^Pss_Anon:/{print $2}' "$r")
    file=$(awk '/^Pss_File:/{print $2}' "$r")
    shm=$(awk '/^Pss_Shmem:/{print $2}' "$r")
    dirt=$(awk '/^Private_Dirty:/{print $2}' "$r")
    printf '   %-8s %-18s %8s %8s %8s %8s %8s\n' "$p" "$(cat /proc/$p/comm)" "${pss:-0}" "${anon:-0}" "${file:-0}" "${shm:-0}" "${dirt:-0}"
  done
}

declare -A before
map_pids() { for p in $(pgrep -x WebKitWebProces || true); do echo "$p"; done; }
for p in $(map_pids); do before[$p]=1; done

(DISPLAY=:0 XAUTHORITY="$xauth" setsid env FLAME_ISOLATED=1 ./build/flamebrowser "https://github.com" \
  >/tmp/attr.log 2>&1 </dev/null &)
sleep 20
wid=$(xdotool search --onlyvisible --name '^FlameBrowser$' | tail -1)
xdotool windowactivate --sync "$wid" 2>/dev/null; sleep 2
snap "1 aba: github"

for u in "https://discord.com/app" "https://www.youtube.com"; do
  new=()
  for p in $(map_pids); do [[ -z ${before[$p]:-} ]] && new+=("$p"); done
  xdotool key --clearmodifiers ctrl+t; sleep 2
  xdotool key --clearmodifiers ctrl+l; sleep 1
  xdotool type --clearmodifiers --delay 10 "$u"; sleep 1
  xdotool key --clearmodifiers Return
  sleep 20
  after=()
  for p in $(map_pids); do [[ -z ${before[$p]:-} ]] && after+=("$p"); done
  echo "== $u -> novos WebProcess: ${after[*]:-nenhum}"
  for p in "${after[@]}"; do before[$p]=1; done
  snap "apos $u"
done

echo "== mapa final por PID (ordem de criação = ordem de navegação)"
for p in $(pgrep -x WebKitWebProces); do
  echo "   pid=$p cmdline=$(tr '\0' ' ' < /proc/$p/cmdline)"
done
