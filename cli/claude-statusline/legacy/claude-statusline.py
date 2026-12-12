#!/usr/bin/env python3
"""Claude Code status line: model/effort, cwd, and remaining rate-limit quota."""
import json
import os
import sys
import time


def fmt_reset(seconds):
    mins = max(0, (int(seconds) + 59) // 60)
    d, h, m = mins // 1440, (mins % 1440) // 60, mins % 60
    out = f"{d}d" if d else ""
    out += f"{h}h" if h else ""
    out += f"{m}m" if m else ""
    return out or "0m"


def limit(data, key, now):
    lim = (data.get("rate_limits") or {}).get(key) or {}
    remaining = round(100 - lim.get("used_percentage", 0))
    return remaining, fmt_reset(lim.get("resets_at", now) - now)


data = json.load(sys.stdin)
now = int(time.time())

model = (data.get("model") or {}).get("display_name", "?")
effort = (data.get("effort") or {}).get("level", "?")
cwd = (data.get("workspace") or {}).get("current_dir", "")
dirname = os.path.basename(cwd.rstrip("/")) or "/"

five, five_reset = limit(data, "five_hour", now)
week, week_reset = limit(data, "seven_day", now)

ctx = data.get("context_window") or {}
ctx_used = ctx.get("total_input_tokens", 0) + ctx.get("total_output_tokens", 0)
ctx_used_pct = round(ctx.get("used_percentage", 0))
ctx_used_str = f"{ctx_used // 1000}k" if ctx_used >= 1000 else str(ctx_used)

print(f"{model}/{effort} {dirname} - {five}% [{five_reset}] - {week}% [{week_reset}] - {ctx_used_str} ({ctx_used_pct}%)")
