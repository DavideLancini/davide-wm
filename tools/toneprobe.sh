#!/usr/bin/env bash
# Prove the MSI monitor is really alive by listening to it.
#
# Every software check we tried answered the wrong question. The kernel can
# report DP-1 connected while the panel shows nothing, and a watcher that only
# reports state *changes* stays silent through an outage that never ends. The
# monitor drives a soundbar over its own DP audio path, so a tone we can still
# hear is proof that the link carries data all the way to the sink.
#
# The analog sink is muted for the duration, otherwise the tone leaves through
# the laptop speakers and we would be listening to ourselves.
set -uo pipefail

TONE_HZ=${TONE_HZ:-1000}
WINDOW=${WINDOW:-1.0}          # seconds of microphone audio per verdict
RATE=48000
LOG=${LOG:-/home/davidelancini/0Projects/dawn/scripts/toneprobe.log}
HDMI_SINK=alsa_output.pci-0000_04_00.1.hdmi-stereo
MIC=alsa_input.pci-0000_04_00.6.analog-stereo
ANALOG_SINK=alsa_output.pci-0000_04_00.6.analog-stereo
DURATION=${DURATION:-1200}
REPEAT_DOWN=${REPEAT_DOWN:-30}  # re-announce an ongoing outage this often
HEARTBEAT=${HEARTBEAT:-300}

say() { printf '%s %s\n' "$(date +%H:%M:%S)" "$*" | tee -a "$LOG"; }

analog_was_muted=$(pactl get-sink-mute "$ANALOG_SINK" | awk '{print $2}')
cleanup() {
  [[ -n ${tone_pid:-} ]] && kill "$tone_pid" 2>/dev/null
  [[ $analog_was_muted == no ]] && pactl set-sink-mute "$ANALOG_SINK" 0
  say "probe stopped"
}
trap cleanup EXIT INT TERM

pactl set-sink-mute "$ANALOG_SINK" 1
say "probe start: ${TONE_HZ}Hz on the monitor, listening on the laptop mic"

# The tone is regenerated whenever the HDMI sink comes back, because the sink
# object is destroyed and recreated on every DP re-enumeration.
start_tone() {
  [[ -n ${tone_pid:-} ]] && kill "$tone_pid" 2>/dev/null
  ffmpeg -nostdin -hide_banner -loglevel error \
    -f lavfi -i "sine=frequency=${TONE_HZ}:sample_rate=${RATE}" \
    -f pulse -device "$HDMI_SINK" tone >/dev/null 2>&1 &
  tone_pid=$!
}

listen() {
  parec --device="$MIC" --rate=$RATE --channels=1 --format=s16le \
        --raw --latency-msec=100 2>/dev/null |
  timeout "$WINDOW" cat |
  python3 -I -c '
import sys, numpy as np
raw = sys.stdin.buffer.read()
n = len(raw) // 2
if n < 4096:
    print("NODATA"); raise SystemExit
x = np.frombuffer(raw[:n*2], dtype="<i2").astype(np.float64)
x -= x.mean()
spec = np.abs(np.fft.rfft(x * np.hanning(len(x))))
freqs = np.fft.rfftfreq(len(x), 1/'"$RATE"')
target = '"$TONE_HZ"'
band = (freqs > target-25) & (freqs < target+25)
noise = (freqs > 200) & (freqs < 8000) & ~band
peak = spec[band].max()
floor = np.median(spec[noise]) + 1e-9
print(f"{peak/floor:.1f}")
'
}

# Calibrated against the room: the tone sits 100x over the noise floor when it
# plays, and under 10x when it does not. Anything in between is treated as down,
# because a half-heard tone has never meant a working screen.
THRESHOLD=${THRESHOLD:-25}

start_tone
sleep 2

state=unknown
since=$SECONDS
last_report=0
last_beat=$SECONDS
started=$SECONDS

while (( SECONDS - started < DURATION )); do
  dp=$(cat /sys/class/drm/card*-DP-1/status 2>/dev/null | head -1)
  pactl list sinks short | grep -q "$HDMI_SINK" || { start_tone; }
  kill -0 "$tone_pid" 2>/dev/null || start_tone

  ratio=$(listen)
  if [[ $ratio == NODATA ]]; then
    verdict=down; detail="no microphone data"
  elif awk "BEGIN{exit !($ratio >= $THRESHOLD)}"; then
    verdict=up; detail="snr=${ratio}x dp=$dp"
  else
    verdict=down; detail="snr=${ratio}x dp=$dp"
  fi

  if [[ $verdict != "$state" ]]; then
    if [[ $verdict == down ]]; then
      say "DOWN: tone no longer audible ($detail)"
    else
      held=$(( SECONDS - since ))
      [[ $state == down ]] && say "UP: tone audible again after ${held}s ($detail)" \
                           || say "UP: tone audible ($detail)"
    fi
    state=$verdict; since=$SECONDS; last_report=$SECONDS
  elif [[ $state == down ]] && (( SECONDS - last_report >= REPEAT_DOWN )); then
    say "STILL DOWN for $(( SECONDS - since ))s ($detail)"
    last_report=$SECONDS
  elif (( SECONDS - last_beat >= HEARTBEAT )); then
    say "heartbeat: $state for $(( SECONDS - since ))s ($detail)"
    last_beat=$SECONDS
  fi
done

say "probe finished: last state $state, held $(( SECONDS - since ))s"
