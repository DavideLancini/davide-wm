#!/bin/bash
# Samples the dock's video and USB endpoints once a second, alongside battery
# charge and draw, and logs every transition.
#
# Why this exists: on a Type-C dock, video and USB share the link, so they
# frequently fall inside the same dmesg window without one causing the other.
# Reading a single window produced two wrong root causes (see the dock row in
# sec. 11 of the README). The timeline is what settles it:
#
#   dp=disconnected with hub2=up  -> the video path (or the dock's DP side)
#   dp=disconnected after a USB disconnect -> the dock as a whole
#
# The battery columns test the power-budget hypothesis: a 68 W supply feeding a
# laptop that pulls up to ~60 W while charging leaves ~8 W for the dock, its
# hubs and everything on them. If drops cluster below some charge level, the
# answer is a bigger PSU, not a new dock. bat= is the charge percentage, w= the
# draw (negative while discharging), ac= whether the dock is feeding power.
#
# Usage: scripts/dockwatch.sh [logfile]   (Ctrl-C to stop)

log=${1:-/tmp/dockwatch.log}
conn=${DOCKWATCH_CONNECTOR:-/sys/class/drm/card1-DP-1/status}

# Dock USB hubs and the webcam hanging off them.
HUB2=05e3:0610   # GenesysLogic USB2 hub
HUB3=05e3:0625   # GenesysLogic USB3 hub (SuperSpeed path, the first to starve)
CAM=046d:08e5    # Logitech C920

up_or_down() { lsusb -d "$1" >/dev/null 2>&1 && echo up || echo DOWN; }

read_first() { cat $1 2>/dev/null | head -1; }

# Power draw in watts, signed: positive charging, negative discharging.
battery_watts() {
    local c v s
    c=$(read_first '/sys/class/power_supply/BAT*/current_now')
    v=$(read_first '/sys/class/power_supply/BAT*/voltage_now')
    s=$(read_first '/sys/class/power_supply/BAT*/status')
    [ -n "$c" ] && [ -n "$v" ] || { echo '?'; return; }
    awk -v c="$c" -v v="$v" -v s="$s" \
        'BEGIN { w = (c/1e6)*(v/1e6); printf "%+.1f", (s == "Discharging" ? -w : w) }'
}

prev=""
printf 'watching %s -> %s\n' "$conn" "$log"
while :; do
  dp=$(cat "$conn" 2>/dev/null)
  h2=$(up_or_down $HUB2)
  h3=$(up_or_down $HUB3)
  cam=$(up_or_down $CAM)
  bat=$(read_first '/sys/class/power_supply/BAT*/capacity')
  ac=$(read_first '/sys/class/power_supply/ACAD/online')
  w=$(battery_watts)
  # Kernel error counters: cheap to read, and the ratio between them is the
  # signal (345 "Cannot enable" vs 27 link failures pointed at the USB3 side).
  cannot=$(dmesg 2>/dev/null | grep -c 'Cannot enable')
  lnk=$(dmesg 2>/dev/null | grep -c 'enabling link . failed')
  # Battery percentage is deliberately part of the key: it moves slowly, and a
  # transition logged at each change is what correlates drops with charge.
  cur="$dp/$h2/$h3/$cam/$cannot/$lnk/$bat/$ac"
  if [ "$cur" != "$prev" ]; then
    printf '%s dp=%s hub2=%s hub3=%s cam=%s bat=%s%% w=%s ac=%s cannot_enable=%s link_err=%s\n' \
      "$(date '+%H:%M:%S')" "$dp" "$h2" "$h3" "$cam" "$bat" "$w" "$ac" "$cannot" "$lnk" | tee -a "$log"
    prev="$cur"
  fi
  sleep 1
done
