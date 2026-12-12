#!/bin/bash
# Verifies an external display stays up, and REPORTS WHILE IT IS DOWN.
#
# Usage: scripts/display-watch.sh            (watches DP-1 by default)
#        DISPLAY_WATCH_CONNECTOR=/sys/class/drm/card1-HDMI-A-1/status \
#          scripts/display-watch.sh
#
# The previous version only emitted on state *changes*, so once DP-1 had gone
# and stayed gone it fell silent — indistinguishable from a healthy run. That
# is why a long outage went unreported. Two fixes:
#   - DOWN is re-emitted every 30s for as long as it lasts, so silence can only
#     ever mean "present".
#   - A heartbeat every 5 min proves the sampler itself is still alive, so a
#     dead sampler cannot masquerade as a clean run either.
SD="$(cd "$(dirname "$0")" && pwd)"
log=$SD/verify.log
WINDOW=1200
DOWN_REPEAT=30
HEARTBEAT=300

conn=${DISPLAY_WATCH_CONNECTOR:-/sys/class/drm/card1-DP-1/status}

present() { [ "$(cat "$conn" 2>/dev/null)" = connected ]; }

bat() { cat /sys/class/power_supply/BAT*/capacity 2>/dev/null | head -1; }

# dmesg is root-only on this system (kernel.dmesg_restrict), so the error
# counters are best-effort: the connector state alone answers "is it up?".
kcount() { dmesg 2>/dev/null | grep -c "$1" || echo 0; }

base_lnk=$(kcount 'enabling link . failed')
base_usb=$(kcount 'USB disconnect')
state=""; since=$SECONDS; last_down=0; last_beat=$SECONDS
echo "$(date '+%H:%M:%S') START link=$base_lnk usbdisc=$base_usb" >> $log

while :; do
  if present; then cur=up; else cur=down; fi
  lnk=$(kcount 'enabling link . failed')
  usb=$(kcount 'USB disconnect')

  if [ "$cur" != "$state" ]; then
    if [ "$cur" = down ]; then
      echo "$(date '+%H:%M:%S') REGRESSION display DOWN (was up $((SECONDS-since))s) bat=$(bat)% usbdisc+$((usb-base_usb)) link+$((lnk-base_lnk))" >> $log
      last_down=$SECONDS
    else
      echo "$(date '+%H:%M:%S') RECOVERED display back up after $((SECONDS-since))s bat=$(bat)%" >> $log
    fi
    state=$cur; since=$SECONDS; base_lnk=$lnk; base_usb=$usb
  elif [ "$cur" = down ] && [ $((SECONDS-last_down)) -ge $DOWN_REPEAT ]; then
    # Keep shouting: an outage must never look like a clean run.
    echo "$(date '+%H:%M:%S') REGRESSION display STILL DOWN for $((SECONDS-since))s bat=$(bat)%" >> $log
    last_down=$SECONDS
  elif [ "$cur" = up ] && [ $((SECONDS-since)) -ge $WINDOW ]; then
    echo "$(date '+%H:%M:%S') PASS: ${WINDOW}s continuously up" >> $log
    exit 0
  fi

  # The dock is unpowered in this configuration, so a dropping charge changes
  # the conditions under test; flag it rather than silently comparing apples
  # with oranges.
  b=$(bat)
  if [ -n "$b" ] && [ "$b" -lt 40 ] && [ $((SECONDS-last_beat)) -ge $HEARTBEAT ]; then
    echo "$(date '+%H:%M:%S') REGRESSION battery low ($b%) - unpowered dock, conditions no longer comparable" >> $log
  fi
  if [ $((SECONDS-last_beat)) -ge $HEARTBEAT ]; then
    echo "$(date '+%H:%M:%S') HEARTBEAT state=$cur for $((SECONDS-since))s bat=$(bat)%" >> $log
    last_beat=$SECONDS
  fi
  sleep 1
done
