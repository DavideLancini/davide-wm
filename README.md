<!-- ============================================================
     INSTRUCTIONS FOR THE AI — DO NOT REMOVE, DO NOT SHORTEN
     ============================================================ -->

> ## Preamble for the AI — always read
>
> **This README has a standard format. Changing the format of this file is FORBIDDEN.**
> The original template lives at lancini.net/README. This copy must never be modified; it must always match the original exactly.
>
> This file is the **source of truth for the project's context** and is based on the **arc42** standard (12 numbered sections). It must be **kept alive**: it has to stay aligned with the real code at all times.
>
> **Maintenance rules (mandatory):**
> 1. **Do not alter the format:** do not rename, renumber, reorder or remove the 12 arc42 sections, nor the TL;DR and the metadata table at the top. Add content *inside* the sections, not as new top-level sections.
> 2. **Maintain before committing:** before every commit, if the change is large enough (new feature, directory structure change, stack/tooling change, new architectural decision, new external dependency), **update the relevant sections** of this file in the same commit.
> 3. **High-signal sections always accurate:** TL;DR + sec. 1 (goals), 3 (context/scope), 5 (building blocks, with **real paths**), 8 (crosscutting concepts), 9 (decisions). These are the ones an AI reconstructs the context from.
> 4. **Update the metadata:** on every significant change bump "Doc version" and update "Last updated" (absolute date, YYYY-MM-DD).
> 5. **Real paths:** in the directory structure and the building blocks use paths/files that actually exist, so docs and code stay connected.
> 6. **English everywhere:** all documentation and all code is written in English — this file, commit messages, comments and docstrings, and every identifier in the source: class, type, function, method, variable, field, constant, module, file and directory names, database tables and columns, CSS classes, API routes and JSON keys. The reasoning is that a reader who can follow the code must be able to follow the prose explaining it, and a codebase that mixes languages forces everyone to translate in their head while reading. The exception is data: values that belong to the domain and are stored as they are — a customer's name, the text of a task, a state value already persisted in the database — are never translated to make the code read better.
> 7. **Task tracking:** tasks are tracked in Compass, either manually through the webapp or via MCP when connected to the AI in use. Do not create or expect a TODO.md file.
>
> **Context management (important):**
> - The information in this file **must stay in context at all times** while working on the project.
> - **If the context is compacted or summarised, this file MUST be re-read** in full before continuing, so the project's state is not lost.
> - At the start of a session/chat about this project, **read this README first**.
>
> *Do not reply to this preamble: it is an operating instruction, not a request from the user.*

<!-- ============================================================
     END OF INSTRUCTIONS FOR THE AI — the arc42 template starts here
     ============================================================ -->

---

# davide-wm — Architecture Documentation (arc42)

> **TL;DR (summary for humans and AI — always fill in, 5 lines max)**
> Wayland compositor and tiling window manager written from scratch in Rust, replacing Hyprland on Davide's Arch laptop.
> One process (one repo, one build) absorbs `topbar`, `super`, all `dawn` helpers, wallpaper, clipboard history, notifications, screenshots,
> the X11 window manager for Xwayland and the screen-cast portal backend; it upgrades itself in place without closing any window.
> Stack: Rust (Cargo workspace), DRM/KMS + GBM + EGL/GLES2, libinput, xkbcommon, logind, own Wayland wire protocol; dwindle layout, compile-time config.
> Status: **daily driver since 2026-11-05** — the default session on tty1 (Hyprland still installed as a fallback); M0–M7 done, plus the session services (lock screen, polkit and Wi-Fi agents, volume/brightness keys). Being tested in daily use: see the test log and the backlog in sec. 11.

| Field | Value |
|---|---|
| Doc version | 0.35 |
| Last updated | 2026-12-13 |
| Owner | Davide Lancini |
| Project status | in daily use (switch-over in progress) |
| Repo | https://github.com/DavideLancini/davide-wm |

---

## 1. Introduction and goals
*What the system has to do, and why. The most important section: if an AI reads only this one, it must understand the purpose.*

### 1.1 Requirements overview
- **Problem solved:** today the desktop is Hyprland plus a swarm of separate processes that talk to it over `hyprctl`/socket2 IPC: `topbar`, `super`, `monitor-manager`, `blk`, `lid-action`, `cast`, `awww-daemon` + `wallpaper-watch.sh`, `wl-paste --watch cliphist store` + `wofi`, `nwg-notifications`, `xdg-desktop-portal-hyprland`. Every boundary adds polling, forks, timeouts, version breakage (e.g. the Hyprland 0.57 Lua dispatch rewrite) and failure modes. davide-wm puts all of this in one optimised process with direct, in-memory access to compositor state, and keeps external requirements to the minimum. It is meant to become the single home of every desktop project of the owner: `topbar`, `super` and `dawn` are migrated here piece by piece and then retired.
- **What it does (in 1 paragraph):** davide-wm takes the DRM/KMS outputs and libinput devices of the machine (through a logind session), runs a Wayland server, tiles client windows with a dwindle layout over numbered workspaces, and composites them with GLES2 (direct scanout when possible). Inside the same process it draws the top bar and the launcher overlay, manages monitors (hotplug rules, DPMS, idle blanking, lid), shows the wallpaper, keeps the clipboard history, acts as the freedesktop notification server, manages Xwayland windows as their X11 WM, and serves screen casting to browsers through its own xdg-desktop-portal backend and a PipeWire stream.
- **Main features:**
  - Compositor core: DRM/KMS multi-monitor with hotplug, libinput (keyboard `it`, per-keyboard key swaps that replace keyd, touchpad natural scroll, flat accel), xkbcommon, hardware cursor, damage tracking, direct scanout for fullscreen.
  - Window management: dwindle tiling, maximize, fullscreen, floating overlays, workspaces 1–41 plus `chat` and the special `resize`, all keybinds currently in `~/.config/hypr/hyprland.lua`, window rules, urgency (system bell, xdg-activation).
  - Bar (from `topbar`): one bar per output, every current widget and click action, workspace urgency.
  - Launcher (from `super`): tap-Super overlay with `.desktop` apps, `~/2Bookmarks`, `=` calculator.
  - Clipboard: selection + primary selection, history persisted across reboots and picker (replaces cliphist/wl-paste/wofi), data-control for external tools.
  - Notifications: `org.freedesktop.Notifications` server with popups and a panel (replaces nwg-notifications).
  - Monitor management (from `dawn`): per-monitor rules, DPMS, idle blanking, black screen (`blk`), lid handling, headless outputs for casting and the wallpaper (replaces awww).
  - Xwayland: in-process X11 window manager; only the `Xwayland` binary stays external.
  - Screen sharing: own `org.freedesktop.impl.portal.ScreenCast` backend + PipeWire video stream.
  - Screenshots: own taker (region, window or output → file + clipboard), no annotations (replaces grim/slurp/swappy).
  - Live upgrade: a new build replaces the running binary in place; clients, windows, Xwayland and outputs survive.

### 1.2 Quality goals (top 3-5)
*The architectural qualities that take priority, in order. They drive the decisions.*

| # | Quality | Rationale / scenario |
|---|---------|----------------------|
| 1 | Reliability | A compositor crash or freeze takes the whole session down with it. Nothing may block the main loop; every wait has a timeout; panics in non-core features (bar widgets, launcher, notifications) must not kill the compositor. |
| 2 | Responsiveness | Input to photon within one refresh; no dropped frames at 120 Hz on the MSI monitor; render only on damage. |
| 3 | Low footprint | Idle CPU and RSS lower than today's Hyprland + topbar + super + helpers combined; no polling where an event source exists. |
| 4 | Minimal external requirements | Every external daemon/tool replaced unless it is a system service clients themselves depend on (PipeWire, xdg-desktop-portal, D-Bus, logind) or a full program (Xwayland). |
| 5 | Maintainability | Single maintainer working with AI: small explicit modules, compile-time config, no frameworks hiding behaviour. |

### 1.3 Stakeholders
| Role | Who | Expectations |
|------|-----|--------------|
| End user | Davide Lancini (only user, one laptop) | Same workflow as the current Hyprland setup, faster and with fewer moving parts; never lose the session. |
| Developer | Davide Lancini, with AI assistance | Code readable without a compositor framework; can develop nested inside the running Hyprland. |
| Owner | Davide Lancini | Fewer packages installed; one process to build, install and debug. |

---

## 2. Constraints
*What is NOT negotiable: it narrows the choices. Helps the AI not to propose solutions that are out of scope.*

- **Technical:**
  - Rust only. Written from scratch: no compositor framework (no smithay, no wlroots). Thin bindings to system libraries are allowed; in practice they are hand-written FFI (ADR-020) and the Wayland protocol is our own (ADR-019).
  - Target: Arch Linux, Huawei MateBook KLVL-WXX9, AMD Renoir (amdgpu, Mesa), eDP-1 2160x1440@60 scale 1; external MSI MAG 273Q 2560x1440@120 (DP-1, 8-bit) and a Hisense TV. Scale 1 everywhere, no HDR, no VRR.
  - No lock screen (blanking with `blk` is enough). No animations, borders, gaps, rounding, blur or shadows.
  - Configuration is compile-time `const`s, like `topbar` and `super`; no config file, no scripting language.
  - External requirements allowed: Linux DRM/KMS, Mesa (GBM, EGL, GLES2), libinput, libxkbcommon, systemd-logind, D-Bus session bus, PipeWire (libpipewire), xdg-desktop-portal (frontend) + xdg-desktop-portal-gtk (file chooser only), the `Xwayland` binary. Anything else needs an ADR.
- **Organisational:** one repository and one binary for everything, always built together (Cargo workspace, ADR-015); the other desktop projects are migrated here and retired. Single maintainer; personal project, no deadline. Hyprland stays installed and in use until davide-wm covers the daily workflow (see milestones, sec. 4).
- **Conventions:** commits in English, imperative, concise. All code, comments, docstrings and identifiers in English. Tasks tracked in Compass, no TODO.md.

---

## 3. Context and scope
*The system's boundary: what is inside, what is outside, who it talks to. High value for the AI.*

### 3.1 Business context
*External actors (users, other systems) and what they exchange with the system.*

```
                 keyboard/touchpad/lid            displays (eDP-1, DP-1, TV, headless)
                        |                                   ^
                        v                                   |
[logind] <--D-Bus--> [ davide-wm: compositor + WM + bar + launcher + clipboard + ]
                     [ notifications + monitors + wallpaper + XWM + portal impl ]
                        ^        ^            ^                 |
          Wayland socket|  X11   |    D-Bus   |                 | PipeWire video stream
                        |        |            |                 v
              [Wayland clients] [Xwayland] [apps sending      [PipeWire] <-- [browser]
               foot, chromium,   (spawned)   notifications,       ^              |
               code, thunar...]              MPRIS, BlueZ,         |   ScreenCast portal
                                             mega, ...]     [xdg-desktop-portal] <-+
```

| External partner | Input | Output |
|------------------|-------|--------|
| User (keyboard, touchpad, lid) | key/pointer/switch events via libinput | windows, bar, launcher, popups on screen |
| Wayland clients | protocol requests, shm/dmabuf buffers | input events, configure, frame callbacks |
| Xwayland (child process) | X11 window events, wl_surfaces via xwayland-shell | X11 WM decisions (map, configure, focus, stacking) |
| systemd-logind | device fds (DRM, evdev), session active/pause, lid | TakeDevice/ReleaseDevice, VT switch requests |
| Applications sending notifications | `org.freedesktop.Notifications.Notify` | popups, panel, workspace urgency |
| xdg-desktop-portal frontend | ScreenCast `CreateSession`/`SelectSources`/`Start` | PipeWire node id of the cast stream |
| PipeWire | stream negotiation | video frames (dmabuf or shm) |
| PulseAudio protocol (pipewire-pulse), BlueZ, MPRIS, mega-cmd-server, Spotify Web API, sysfs/procfs | bar data | mute toggles, bar text |
| Shell scripts / CLI | commands on the IPC socket (`davide-wm msg ...`) | replies, event stream |

### 3.2 Technical context
*Interfaces, protocols, channels (HTTP, gRPC, files, queues, etc.).*

| Interface | Protocol / format | Notes |
|-----------|-------------------|-------|
| Wayland core | `wl_compositor`, `wl_subcompositor`, `wl_shm`, `wl_seat`, `wl_output`, `wl_data_device_manager` | Baseline for every client. |
| Windows | `xdg_wm_base` (toplevel, popup), `xdg-decoration` (always server-side, drawn as nothing), `xdg-activation-v1`, `xdg-system-bell-v1` | Activation and bell drive focus requests and workspace urgency. |
| Buffers and timing | `linux-dmabuf-v1` (version 4: feedback with the render node, which Xwayland's glamor needs), `wp_viewporter`, `wp_presentation`, `xdg-output` | dmabuf is mandatory for GPU clients (Chromium, VS Code). |
| Input extras | `wp_cursor_shape_v1`, `zwp_idle_inhibit_manager_v1`, `wp_primary_selection`, `zwp_pointer_constraints_v1` + `zwp_relative_pointer_v1` (later) | Idle inhibit feeds the idle blanking. |
| Clipboard for external tools | `ext-data-control-v1` (+ `zwlr_data_control` if needed) | Lets `wl-copy`/`wl-paste` (used by `tts --clipboard`) keep working. |
| Screenshots for external tools | `ext-image-copy-capture-v1` (optional, later) | Only if an external tool still needs it; screenshots are built in. |
| Xwayland | X11 core protocol + Composite + XFixes on the `-wm` socketpair (own client, `crates/x11`); `xwayland-shell-v1` (only Xwayland may bind it) | The compositor listens on `/tmp/.X11-unix/X<n>` (path and abstract), starts `Xwayland :<n> -rootless -listenfd … -displayfd … -wm …` with a private Wayland socket and exports `DISPLAY` to what it spawns. |
| Session | logind over D-Bus (`TakeControl`, `TakeDevice`, `PauseDevice`, `ResumeDevice`, `SwitchTo`) | No libseat/seatd. |
| Devices | DRM ioctls (atomic KMS), GBM, EGL + GLES2; libinput (path backend, fds from logind); netlink uevents for hotplug | |
| Notifications | D-Bus `org.freedesktop.Notifications` (server side) *(planned)* | Own D-Bus implementation, extended from `topbar/src/dbus.rs`. |
| Screen cast | The public portal API on `org.freedesktop.portal.Desktop` (ADR-053): `ScreenCast` (CreateSession, SelectSources, Start, OpenPipeWireRemote; Session.Close, Request.Close, `Response` signals) and `Screenshot` (Screenshot; PickColor answers "failed"), properties via `org.freedesktop.DBus.Properties`; PipeWire video source via libpipewire (RGBx, memfd buffers) | xdg-desktop-portal and its document portal and permission store are masked; `~/.local/share/dbus-1/services/` overrides their D-Bus activation with `Exec=/bin/false`. |
| IPC | Unix socket `$XDG_RUNTIME_DIR/davide-wm-<wayland socket>.sock` (path exported to children as `DAVIDE_WM_SOCKET`): one text command per connection (`workspace`, `exec`, `close`, `windows`, `focus-app`, `upgrade`, `exit`; test helpers `pointer`, `click`, `press`, `release`, `key`, `focused`, `screenshot <file.png>` (renders the primary output offscreen), `cast [window]` (starts a cast without asking, prints the PipeWire node), `cast-stop <id>`), one reply; event stream *(planned)* | For scripts that remain outside; replaces `hyprctl`/socket2. Client: `davide-wm msg <command>`. |
| Signals | `signalfd`: TERM/INT (clean exit), USR1/USR2 kept for compatibility (bar toggle/refresh) | |

---

## 4. Solution strategy
*The fundamental decisions in brief: key technologies, patterns, approach. The condensed "why".*

- **Main stack:** Rust (stable). The only crate dependency is `libc`. Own Wayland wire protocol (`crates/wire`, tables generated from the vendored XML in `protocols/`, ADR-019); hand-written FFI to libEGL, libGLESv2, libgbm and libxkbcommon (`crates/sys`, ADR-020); own epoll event loop. libpipewire through the same kind of FFI (`crates/pipewire`, ADR-041). Own minimal X11 client for the XWM (`crates/x11`, ADR-039); `fontdue` for text.
- **Architectural patterns:** modular monolith, single-threaded epoll event loop owning all state, with every potentially blocking operation (HTTP, process exec with output, file decoding, D-Bus calls with replies) moved to worker threads that post results back as events. Backends behind a small trait: `drm` (real hardware), `nested` (runs as a window inside an existing Wayland compositor, for development), `headless` (tests and cast outputs).
- **Key technology decisions:** from scratch instead of smithay/wlroots (ADR-001); GLES2 renderer with direct scanout instead of software compositing (ADR-002); logind directly over D-Bus instead of libseat (ADR-003); compile-time config (ADR-004); topbar/super/dawn code ported as in-process modules (ADR-005); own XWM (ADR-008); own portal backend + PipeWire (ADR-009).
- **How it meets the quality goals (sec. 1.2):** single process and in-memory state remove IPC, forks and polling (footprint, responsiveness); the non-blocking rule and per-feature panic isolation protect the session (reliability); every replaced daemon is one package less (minimal requirements); explicit modules with no framework and compile-time config keep it readable (maintainability).
- **Milestones (each one usable before the next starts):**
  - **M0 — Nested skeleton (done 2026-11-04):** nested backend (dmabuf to the host), own wire protocol, `wl_compositor`/`wl_subcompositor`/`wl_shm`/`wl_seat`/`wl_output`/`xdg_wm_base` (toplevels, basic popups)/xdg-decoration (always server-side)/`wl_data_device_manager` stub, GLES composition, dwindle tiling, keyboard (xkb `it`) and pointer, keybinds, spawn `foot`.
  - **M1 — Daily-driver core on a TTY:** *done in nested mode (2026-11-04):* workspaces 1–41 + `chat` + special `resize`, keybind parity with `hyprland.lua`, move/swap windows, maximize/fullscreen, window rules, clipboard + primary selection + ext-data-control, xdg-activation and system bell (urgency), idle-inhibit, linux-dmabuf import, SIGBUS guard, IPC socket, compiled-in wallpaper. *Tested on the TTY (2026-11-04):* logind session (own D-Bus), atomic KMS with raw ioctls, libinput (flat accel, tap, natural scroll on touchpads), DRM hotplug via netlink uevents, VT switching, Ctrl+Alt+Backspace emergency exit. *Remaining:* hardware cursor, damage tracking, done since: synchronised subsurfaces. One output at a time until M4 (eDP-1 first).
  - **M1b — Live upgrade (done 2026-11-04, tested nested; DRM path untested):** `davide-wm msg upgrade`, Super+Shift+C or `./run.sh` re-exec the binary on disk with state and fd handover (ADR-014). About 170 ms in a debug build with Chromium and foot open; windows, clipboard, workspaces and the wallpaper survive.
  - **M2 — Bar (done 2026-11-04):** `topbar` ported to `crates/bar`, running on its own thread (ADR-029); the compositor reserves its strip, draws its frames, routes clicks and feeds it workspaces, urgency and windows. Caps Lock hides/shows it (remapped to F19 before the keymap, `config::KEY_REMAP`). Topbar's systemd service is retired at switch-over.
  - **M3 — Launcher (done 2026-11-04):** `super` ported to `crates/launcher` (desktop entries, `~/2Bookmarks`, `=` calculator). Tapping the main modifier (Super; Alt when nested) toggles it; while open it has the keyboard, Esc or a click outside closes it, Enter launches through the compositor's spawn.
  - **M4 — Monitors (done 2026-11-04, tested nested; the DRM paths still need a TTY test with the MSI):**
    - *Inventory of `dawn`:* `monitor-manager` (2200 lines: hotplug via socket2, EDID classification, layouts MSI-only / Hisense mirror / other above eDP / laptop-only, eDP-1 disabled under the MSI, DP link-training check in the kernel log, watchdog, idle blanking from `/dev/input`, screensaver state 1m/5m/30m/OFF with auto/manual source, waybar JSON), `blackout-core` + `blk` (DPMS off, or a black `foot` window over the MSI, until the first input, 700 ms grace, guard loop against the MSI re-handshake), `lid-action` / `lid-inhibit-toggle` / `lid-status` (a `systemd-inhibit` process in a pidfile; eDP-1 off on close while inhibited). `cast` is left for M7; the other `dawn` crates are unrelated to the compositor.
    - *Ported:* several outputs at once (ADR-033): an exclusive monitor (`config::OUTPUT_EXCLUSIVE`, the MSI) alone at its highest refresh, else the laptop panel with other monitors mirroring it; the link check after lighting the MSI (ADR-036); DPMS per output; `blk` as an in-process black screen (black frames on the MSI, DPMS off elsewhere; ADR-034); the idle screensaver with its auto/manual policy, honouring idle inhibitors on screen; the lid inhibitor as a logind fd (ADR-035); with the lid closed the panel stays dark and an external monitor takes over. The bar's blk, screensaver and lid widgets now talk to the compositor. IPC: `blank`, `wake`, `screensaver [cycle|on|off|auto|<secs>]`, `lid-inhibit [toggle]`, `outputs`.
    - *Not ported:* HDR / 10-bit on the MSI (needs a colour pipeline), the watchdog (the compositor knows what it lit), the guard loop (the MSI is never powered down).
  - **M5 — Clipboard history + notifications (done 2026-11-04, tested nested with a private session bus):**
    - *Clipboard (ADR-037):* every new clipboard selection is read from its owner on a worker thread (text preferred, else an image; entries marked `x-kde-passwordManagerHint` skipped), kept newest first without duplicates (`config::CLIPBOARD_HISTORY`, 16 MiB per entry) and saved under `$XDG_STATE_HOME/davide-wm/clipboard.d` (mode 0600): an index with the text entries, and one file per image, read only when picked, so images take no memory. Main+P opens the picker in the launcher box: type to filter, Enter makes the entry the clipboard (the compositor serves it), Delete removes it. The clipboard survives the program it was copied from.
    - *Notifications (ADR-038):* `org.freedesktop.Notifications` on the session bus (Notify, CloseNotification, GetCapabilities `actions body persistence`, GetServerInformation; NotificationClosed, ActionInvoked). Popups at the top right below the bar, newest on top, at most `NOTIFICATION_POPUPS`; 5 s unless the app says otherwise, critical ones stay. Left click runs the default action and focuses the app's window, other buttons dismiss. Main+N or the bar's bell opens the list in the launcher box: Enter focuses and removes, Delete removes, the first row clears all. The workspace of the app that notified is marked urgent, as before.
    - *Bar:* the nwg-notifications count and the bus monitor are gone; the compositor sends the count and each new notification.
    - *Not done:* icons and images, body markup, inline replies, do-not-disturb. IPC for tests: `clipboard`, `notifications`, `key` with several codes (a chord).
  - **M6 — Xwayland (done 2026-11-05, tested nested with zenity, Chromium on X11 and tkinter):**
    - *Process (ADR-040):* the compositor claims the first free display at startup (`:1` nested inside Hyprland): listening sockets and lock file created by us, `DISPLAY` to spawned programs and to the session environment. Xwayland starts only when the first X client connects on those sockets (about 0.2 s), and is stopped after two checks a minute apart with no X client (X-Resource `QueryClients`; we and the server do not count). A client connected without windows keeps it running: Chromium keeps such a connection and Xlib exits the process when it breaks, which crashed Chromium when a screen share ended. The next client starts it again. If it dies within 10 s of starting the display is given up. It is our child: it survives a live upgrade, and so does the X connection.
    - *Window manager (`server/xwm/`):* takes WM_S0, redirects top-level windows (Composite, manual) so they get wl_surfaces, pairs them through `xwayland-shell-v1` serials (or the older `WL_SURFACE_ID`). Normal windows are tiled like xdg toplevels: title from `_NET_WM_NAME`/`WM_NAME`, app id from the `WM_CLASS` class (rules and bar icons match it), focus with `SetInputFocus` and `WM_TAKE_FOCUS`, close with `WM_DELETE_WINDOW` or `KillClient`, `_NET_WM_STATE` fullscreen both ways, `_NET_ACTIVE_WINDOW` requests, WM_HINTS urgency, `_NET_CLIENT_LIST`. Override-redirect windows and menu/tooltip/dropdown/combo/DND/notification/splash types are drawn on top at their own geometry. Focus stealing through X is reverted.
    - *Selections:* clipboard and primary bridged both ways (XFixes owner tracking, TARGETS, INCR from X; X clients reading a Wayland selection get it through the worker). X selections enter the clipboard history and survive their owner like Wayland ones.
    - *Also:* `linux-dmabuf` version 4 feedback (Xwayland uses glamor instead of software rendering), the `screenshot` IPC command.
    - *Not done:* drag and drop with X clients, INCR towards X clients (Wayland selections over 256 KiB are refused to them), floating dialogs, HiDPI scaling, `_NET_WM_MOVERESIZE`.
  - **M7 — Screen sharing (done 2026-11-05, tested nested: streams read with GStreamer's `pipewiresrc`, portal methods called with `gdbus`):**
    - *Casts (`cast.rs`, ADR-041):* a PipeWire video source per cast, of the primary output (pointer included) or of one window (drawn alone offscreen, then scaled to the stream size if the window changes size). Frames are read back after the compositor draws, at most `config::CAST_FPS` a second, with a catch-up frame when the screen stops changing; a consumer that connects gets a frame right away. A window cast ends when the window goes away.
    - *Portal backend (`portal.rs`, ADR-042):* `org.freedesktop.impl.portal.desktop.davidewm` on the session bus; Start opens a picker in the launcher box (whole screen, then every window with its workspace) and answers with the stream's node once PipeWire registered it. Esc or a click outside cancels. Closing the session stops the cast. Restore tokens are supported (persist_mode 1 and 2: the choice comes back as our restore data and is reused without asking), and a second session from the same app within 20 s reuses the last choice: Chromium opens one for its own picker and another to start sharing, which asked twice (Hyprland's portal does the same).
    - *Screenshots (ADR-043):* Print freezes the screen (drawn again without the pointer) and shows it dimmed: drag for a region, click for the window under the pointer (highlighted while hovering), Enter for the whole output, Esc or another button to cancel. The PNG (own deflate encoder, on the worker) is saved in `~/Screenshots/` and becomes the clipboard (it also enters the history). The portal's Screenshot uses the same path, interactive or not.
    - *Not done:* dmabuf buffers (frames are copied through the CPU: fine at 30 fps), cursor as metadata, restore tokens, the virtual (headless) output `cast on virtual` needs — `cast` itself (Miracast) stays a separate program and has to take its frames from `davide-wm msg cast` instead of `wf-recorder`. Casts end on a live upgrade (the session gets Closed).
  - **After M7 (2026-11-05, tested nested with Thunar):** floating windows (ADR-044): xdg dialogs (with a parent, or with equal minimum and maximum size) and X dialogs (`WM_TRANSIENT_FOR`, dialog/utility type, fixed size hints) are centred above the tiles at their own size and raised on focus; popups are kept on the output by flipping, sliding and shrinking as their positioner allows (`xdg_popup.reposition` too); drag and drop between Wayland clients (`start_drag`, offers with actions, drop, finish; the drag icon follows the pointer). Blob format 6.
  - **Session services (2026-11-05, tested nested; unlock, polkit's password check and Wi-Fi secrets still need the TTY):**
    - *Lock screen (ADR-045):* Main+L, `loginctl lock-session` and suspend lock: only a password box is drawn, no client gets input, VT switches still work. PAM (`config::LOCK_PAM_SERVICE`, Arch's `system-local-login`) checks the password on the worker; suspend waits for the lock through a logind delay inhibitor. The lock survives a live upgrade.
    - *polkit agent (ADR-046):* registered for the session on the system bus; the request shows in a password box over the desktop (Esc refuses it) and the password goes to the socket-activated `polkit-agent-helper-1` (`/run/polkit/agent-helper.socket`), which reports to polkitd. Three wrong passwords refuse the request.
    - *Wi-Fi (ADR-046):* NetworkManager secret agent (Wi-Fi passwords in the same box); Main+W and the bar's network widget list networks in the launcher box (strength, protection, the connected one first) and connect to a saved connection or create one. Replaces nmgui and nm-applet.
    - *Volume and brightness:* the keys change the volume through the bar's PulseAudio connection and the brightness of every panel (sysfs, DDC/CI for external monitors, absorbing dawn's `brightness`), with a level box at the bottom of the screen. No more `pactl` or `brightness` processes.
    - *Bar helpers:* the CPU widget cycles power levels from the compositor (dawn's `cpu-cycle`/`cpu-levels`; the privileged writes still go through `sudo -n` to `cpu-freq-set`, `ryzen-tdp-set` and the Huawei WMI interface), the Bluetooth battery is read over D-Bus and RFCOMM inside the bar (dawn's `bt-headphones-battery`), the timer is native (durations picked in the launcher box, end kept in `$XDG_STATE_HOME/davide-wm/timer`, a notification when it runs out), the backlight and screenshot widgets go through the compositor. Agents run on the DRM backend, or nested with `DAVIDE_WM_AGENTS=1`. Blob format 7.
  - **First days on davide-wm (2026-11-05):** moving a window (Main+Shift+arrow) works like Hyprland's dwindle `movewindow`: the window leaves its place and splits its neighbour's (no more swaps), and the pointer goes to the centre of the moved or newly focused window so focus-follows-mouse does not snap back. The clipboard history keeps 1000 entries and `davide-wm msg clipboard-import <file>` appends another history file below ours (used once to bring over cliphist's 750 entries).
  - **Desktop services (2026-11-05, to test on the TTY):** Main+Shift+P opens a power menu in the launcher box (lock, suspend, reboot, power off, quit; logind calls; Main+Shift+R no longer reboots on the spot); media keys go to the MPRIS player that is playing (else the first one); Main+A lists the audio outputs (sinks over the bar's PulseAudio connection, the chosen one becomes the default); the Bluetooth widgets list paired devices to connect or disconnect and switch the adapter on or off (BlueZ; replaces blueman-manager); the clock opens the month under the bar (a click elsewhere closes it); a battery watch warns at 15 % and 5 % and suspends at 3 % while discharging (`config::BATTERY_THRESHOLDS`); the night light warms the colours from 20:00 to 07:00 at 4000 K through each CRTC's GAMMA_LUT (`config::NIGHT_LIGHT`, `davide-wm msg night [on|off|auto]`; never in a modeset, and dropped for a CRTC whose driver refuses it). The bar no longer runs any program.
  - **Cheaper frames (2026-11-05, to test on the TTY):** *partial redraws:* a client commit damages only its window (or popup) on screen, the bar only its strip, a software cursor its old and new place; windows on hidden workspaces cause no frame at all. Each scanout buffer remembers the frame it last showed, and a frame redraws the union of what changed since then (buffer age; whole frames after a modeset, a blank or anything layout-wide). The renderer clears and draws inside a scissor for that region. *Hardware cursor:* on the DRM backend the pointer goes on the head's cursor plane (a dumb ARGB buffer of the size the driver reports); moving it commits the shown buffer again with the plane moved, so the scene is not redrawn. A change of outputs writes the image again: the new head's plane starts blank (the pointer was invisible on the MSI after plugging it in while blanked). The scene draws the pointer instead with mirrors, casts (embedded cursor), a drag icon, while blanked, or when the image does not fit. `davide-wm msg damage on|off` and `cursor hw|sw` switch either off to compare or to work around a glitch.
  - **Input regions (2026-11-05):** `wl_region` and `wl_surface.set_input_region` are honoured in hit testing. Betterbird (and Firefox) draw their content in a subsurface with an empty input region so clicks reach the toplevel; ignoring it sent every click to the subsurface and nothing could be clicked. Blob format 8 (format 7 still loads, without regions). `davide-wm msg debug` prints pointer focus, hit surface, keyboard focus and layout.
  - **Fewer external processes (2026-11-05):** Xwayland on demand (about 31 MiB PSS while idle without X apps); keyd replaced by `config::KEY_REMAP` (Caps Lock → F19 for the bar, the Samsung keyboard's two swapped keys); `fintie-unstick` (a `journalctl -f` on keyd plus ydotool) dropped: without keyd libinput sees the Bluetooth keyboard and releases its pressed keys when it disconnects. keyd and fintie-unstick are disabled, not removed.
  - **M8 — Built-in terminal (since 2026-11-06; the only terminal: foot's server, its binding and the launcher's use of it removed the same day):** the launcher runs `>` commands and `Terminal=true` applications in it (after a `>` command the window stays open on a shell); Main+T opens a window of `davide-term`; Ctrl+Shift+N opens another in the same directory. One in-process Wayland client (ADR-047) hosts every terminal window, like foot's server; the compositor draws each window straight from its cells into the frame — no pixel buffers per window, so a terminal costs its text (screen plus compressed scrollback) instead of ~12–24 MiB of pixels. `crates/term` is the engine (VT500 parser, xterm-compatible sequences, scrollback stored as compressed lines, key/mouse/paste encoding, selection, live-upgrade state); `terminal/` holds the client, the ptys and the glyph atlas. Fonts are mapped from disk and parsed lazily (`ab_glyph`; fontdue expanded the Nerd font to 77 MiB), glyphs rasterised once into one 2048² alpha atlas shared by all windows. Shells survive a live upgrade with their screens. Shortcuts as in foot: Ctrl+Shift+C/V copy/paste, middle click pastes, Shift+PageUp/PageDown and the wheel scroll back (fractions of a step from high-resolution wheels and touchpads add up; every mouse wheel is multiplied by `config::WHEEL_SPEED`, 5), double/triple click selects a word/line; programs asking for the mouse get it (Shift overrides). Keys follow the kitty keyboard protocol's "disambiguate" level when an application pushes it (`CSI > 1 u`), so Shift+Enter, Ctrl+letter and Escape reach Claude Code distinctly. `davide-wm msg term [dir]` and `msg term-run <cmd>` open one from outside (Thunar's "Open Terminal Here"); foot was uninstalled 2026-11-06. Pointer hit-testing counts terminal cells as content, so focus follows the mouse onto a terminal like onto any window. `davide-wm msg debug` prints a `terms:` line: windows, heap of each engine (screens plus scrollback) and glyphs cached in the atlas.
  - **M9 — File manager (2026-11-09 built in, ADR-048; since 2026-11-10 in its own process, [davide-apps](../davide-apps), ADR-049):** Main+F runs `davide-apps files` on the focused terminal's directory (else home); davide-apps keeps one instance, so the window opens in the running one. The portal's FileChooser and `org.freedesktop.FileManager1` are davide-apps' (`dist/davide-wm-portals.conf` sends FileChooser there). Terminals take dropped files (`text/uri-list`, copy action): their paths are typed, shell-quoted. Blob format 13: a format-12 blob's file manager windows are skipped and their surfaces destroyed when it is loaded.
  - **Lighter session (2026-11-16, ADR-050):** the portal backend also answers `Settings` (fixed: dark colour scheme, the GTK theme, icon and cursor themes and fonts in use), `Inhibit` (an idle inhibitor keeps the screen from blanking, like the Wayland one; it ends with Request.Close) and `Notification` (into the compositor's own list), so `xdg-desktop-portal-gtk` is no longer started: `dist/davide-wm-portals.conf` sets `default=davide-wm`, FileChooser to davide-apps and the interfaces nobody here uses (Access, Account, AppChooser, DynamicLauncher, Email, Lockdown, Print) to `none`, which stops the frontend's last-resort fallback to GTK. The session environment (`config::SESSION_ENV`, also exported to systemd and D-Bus activation) sets `NO_AT_BRIDGE=1`, `GTK_A11Y=none` and `GIO_USE_VFS=local`; the user units `at-spi-dbus-bus`, `gvfs-daemon` and `gvfs-metadata` are masked. About 20 MiB fewer resident.
  - **No dconf (2026-11-28, ADR-051):** `config::SESSION_ENV` adds `GSETTINGS_BACKEND=keyfile`, so GSettings reads and writes `~/.config/glib-2.0/settings/keyfile` in each process instead of asking the dconf daemon. The old database was moved over with `dconf dump / > ~/.config/glib-2.0/settings/keyfile` (copy kept in `~/.config/dconf/user.bak`) and the user unit `dconf.service` is masked.
  - **Own keyring (2026-11-29, ADR-052):** `secrets.rs` answers the Secret Service (`org.freedesktop.secrets`) in place of gnome-keyring: one collection, `login` (alias `default`), stored in `$XDG_DATA_HOME/davide-wm/keyring` as AES-256-GCM under a PBKDF2-HMAC-SHA256 key (600 000 rounds) derived from the login password. At session start the compositor's password prompt asks for it (dismissing it refuses it); calls that need the secrets wait until then and fail with `IsLocked` if it is refused, so an app never sees an empty keyring and overwrites its key. Only `plain` sessions (libsecret falls back to it); every prompt path is `/`. The bus connection and the key survive a live upgrade (blob format 14). `davide-wm keyring-import` copies gnome-keyring's items (it asks gnome-keyring to unlock, then the login password on the terminal, checked with PAM); afterwards `gnome-keyring-daemon.service`/`.socket` are masked and `~/.local/share/dbus-1/services/org.freedesktop.secrets.service` and `org.gnome.keyring.service` (`Exec=/bin/false`) stop D-Bus from starting it again. Tested with `secret-tool` on a private bus (`cargo test -p davide-wm secrets -- --ignored`).
  - **Own portal frontend (2026-11-29, ADR-053):** `portal.rs` owns `org.freedesktop.portal.Desktop` and answers the public API directly: Settings, ScreenCast (OpenPipeWireRemote hands out a plain connection to the PipeWire socket), Screenshot, Inhibit (the request handle lives until Request.Close; CreateMonitor reports a running session), Notification, OpenURI (`xdg-open` through `App::spawn`; OpenFile/OpenDirectory resolve the fd's path) and FileChooser, forwarded to davide-apps' `org.freedesktop.impl.portal.desktop.davideapps` with the request handle, its answer relayed as `Response`. PowerProfileMonitor reports no power saver (Chromium asks at startup). Chromium also probes GlobalShortcuts, NetworkMonitor and Secret: they stay unanswered (`UnknownInterface`) on purpose: a Secret portal would make Chromium switch its cookie key away from the keyring, and NetworkMonitor would have to track the connection state live. A restore token is the encoded source itself. The bus, the inhibitors and the open file chooser requests survive a live upgrade (blob format 15). No document ids, no permission store: no sandboxed apps run here since LocalSend moved from flatpak to `localsend-bin` (its settings copied to `~/.local/share/localsend_app/`). `xdg-desktop-portal`, `xdg-document-portal` and `xdg-permission-store` are masked, the backend's `.portal` and `portals.conf` removed. Tested on a private bus with a stand-in file chooser (`cargo test -p davide-wm portal -- --ignored`).
  - **Session bus restarts (2026-12-12):** when the session dbus-broker dies (the kernel OOM killer took it on 2026-12-12, under parallel Rust builds with no swap) every connection closes. The keyring, the portal and the notification server used to stay off until a new session, so `gh` asked to log in and Chromium, started without a Secret Service, could not decrypt its cookies. Now a closed connection is noticed on dispatch and the names are taken back on a fresh connection (`Bus::session_owning`), retried every minute until all are back: the keyring keeps its key and items (no password), the portal drops requests and inhibitors of the old connections, notifications are kept. A live upgrade does the same for a service left without its bus. Tested by restarting the bus under the libsecret test.
  - **Disk and swap on the bar (2026-12-12):** a disk widget shows the space used on `/` as `df` counts it (statvfs, every 60 s; red from 90 %), and the memory widget adds the swap in use (all of it zram) when there is at least 0.1 GiB: `45% 1.6G`. The disk icon (U+F0A0) was grafted into `crates/bar/assets/topbar-font.ttf` by `tools/graft-icons.py`, which replaces topbar's lost font scripts for new icons.
  - **tg redesign (2026-12-13):** three columns: the folders (a vertical rail, the first always "Tutte", the non-archived chats, then the account's folders and the archive), the chats of the folder, the open chat. Round profile pictures in the list, the chat header and beside a group's messages (the back end downloads `big=false` photos into `~/.cache/davide-apps/tg/avatars/<chat>_<photo id>.jpg`, halved to 80 px before reaching the window; a sender's picture is trusted for a day, a listed chat's never expires because its file name carries the photo id; four downloads at once); an initial on a colour of the person's own when there is none. Messages are bubbles (incoming on the left, outgoing on the right, runs of one sender within five minutes share a name and a gap), the time at the bubble's right edge, day separators and service messages on pills; the text is still laid out on the cell grid, so scrolling, selection and links are unchanged. `Canvas::fill_round` and `Canvas::disc` draw the rounded shapes. Offscreen snapshots (`DAVIDE_APPS_SNAPSHOTS=dir cargo test -p apps tg::tests::snapshots`) now include a group conversation.
  - **tg sound (2026-12-13):** audio messages show a player in their bubble (round button, the voice message's waveform lit as it plays, the time; music shows its title and a plain strip). Play/pause with the button or Space, a click on the waveform seeks, and a finished voice message is followed by the next incoming one. Playback is `audio::Player`: a thread decoding with libopusfile (Ogg Opus, which voice messages are) or libmpg123 (MP3) to 48 kHz stereo and writing through libpulse-simple (PipeWire answers as PulseAudio) with 150 ms of buffer, so pause and seek answer within a chunk; any other format opens in its application. Recording is `audio::Recorder`: libpulse-simple reads 20 ms of mono, libopus encodes at 32 kbit/s (VOIP), `Ogg` writes the pages, and the 63-sample waveform Telegram wants comes from the loudness of each 100 ms. The file is uploaded with `Attribute::Voice`, so the other clients show a voice message, and deleted after sending. Everything is loaded with `dlopen` on first use (ADR-056); the threads and their pipes exist only while a sound plays or records.
  - **tg sends files (2026-12-13):** a paperclip before the composer asks davide-wm's portal for a chooser (`org.freedesktop.portal.FileChooser.OpenFile` on tg's own bus connection, `multiple`; the `Response` signal comes back to it, which `file_chooser_dialogue` tests on a private bus), so the same `davide-chooser` as Chromium's opens. Files dragged over the window light it (`wl_data_offer` accepted for `text/uri-list`, copy action) and a drop reads the list; Ctrl+V sends files copied in a file manager (`x-special/gnome-copied-files`) or an image that comes with no text (saved in `~/.cache/davide-apps/tg/paste`). The back end uploads with `upload_file` (streamed, so a large file is not held in memory) on its own task, so sending never stalls the chat; the header shows "invio di …" meanwhile (`Event::Note`). Saving: a message with a file has "Salva con nome…" (menu, or `s`), which asks the same chooser's `SaveFile` for a destination with the file's name and has the back end copy the downloaded file there (`Cmd::Save`).
  - **tg presence (2026-12-14):** the header's second line says what the other side shows: "online", "visto alle 14:03" / "visto ieri alle …" / "visto il 3 dic" / "visto di recente" (from the dialog's `UserStatus` and `updateUserStatus`), "gruppo" or "canale"; "sta scrivendo…" / "registrando un vocale…" / "inviando un file…" (named in a group, from the names in the loaded messages) replaces it, also in the list; it lasts six seconds without another sign, a message from that person ends it, and a one-second tick (`Program::tick_every`, only while someone is typing) forgets it. Our own typing is announced (`messages.setTyping`) while the composer has text, at most every four seconds. Our messages end with ✓ (sent) or ✓✓ (read: the dialog's `read_outbox_max_id`, raised by `updateReadHistoryOutbox` and `updateReadChannelOutbox`); channels show none. The key hints left the header (they remain in message, filter and search modes).
  - **tg chat actions (2026-12-14):** the right button on a chat of the list (or Ctrl+P, Ctrl+M, Ctrl+E, Ctrl+U on the open or highlighted one) marks it read or unread (`markDialogUnread`), pins it (`toggleDialogPin`, a pinned chat leads the list at once), mutes it (`account.updateNotifySettings` with `mute_until` the end of time, 0 to undo) or archives it (`folders.editPeerFolders`, folder 1; the Archivio tab appears). The list changes at once and the back end then fetches the chats again to agree with the server; `updateDialogPinned`, `updatePinnedDialogs` and `updateFolderPeers` do the same for what other devices do. Pinned and muted chats without a badge show a pin and a crossed bell.
  - **tg reactions, pinned messages, colour emoji (2026-12-14):** under a message, its reactions are rounded chips (emoji and count, ours filled; a click takes ours back or adds the same one); the message's menu has "Reagisci…", a picker of the reactions `messages.getAvailableReactions` offers (arrows and Enter, or the mouse), and "Fissa il messaggio" / "Non fissare più" (`messages.updatePinnedMessage`, silently). The chat's latest pinned message (`messages.search` with the pinned filter, kept fresh by `updatePinnedMessages`) shows as a bar under the header; a click selects it when it is among the loaded messages. `emoji.rs` reads the bitmaps of Noto Color Emoji (CBDT, 109 px PNGs) straight from the mapped font file, scaled once per size, and `Glyphs::draw_text` draws every two-cell emoji of any text with it (single code points; sequences — flags, skin tones, joined people — still fall back to the text fonts).
  - **tg emoji panel, stickers, video (2026-12-14):** a smile in the composer's corner (or Ctrl+.) opens a panel of seven categories of emoji in colour (those that take two cells, from `tg/emojis.rs`); one inserts into the composer, which keeps the focus, Esc or a click elsewhere closes it. Static stickers show without a bubble on their own side, 192 px at most: the back end downloads the WebP file (`Event::Webp`) and the window decodes it with `webp.rs`, which loads libavcodec with `dlopen` (the system has no libwebp, FFmpeg's library carries a decoder; only the leading fields of `AVPacket` and `AVFrame` are touched, which have not moved since FFmpeg 4; lossy, lossless and transparent pictures are tested). Animated and video stickers show as a label. A video or GIF shows its preview with a play button and its length (or "GIF"); a click downloads it and opens it in the player, as for any file. Not done: choosing and sending stickers and GIFs.
  - **tg Stars, read only (2026-12-14):** the foot of the folders' rail shows the account's Telegram Stars balance (`payments.getStarsStatus` on the account itself, asked once the chats are known) and opens a page in place of the chat: the balance and the latest entries of the history (date, what it was for, the other party, in green or red; refunds and pending ones marked). Esc or opening a chat closes it. Not done: buying Stars (their purchase goes through the stores and @PremiumBot), sending Stars, gifts and paid reactions.
  - **tg secret chats (2026-12-14, untested against Telegram):** end-to-end chats with one person, on this device only. The library has no secret-chat support, so `crates/tg/src/secret.rs` writes it: the Diffie–Hellman exchange (`messages.getDhConfig`, the 2048-bit safe prime checked with `grammers_crypto::check_dh_prime`, our exponent mixed with the server's randomness, `g_a`/`g_b` kept in range), MTProto 2.0 message encryption (the key from `sha256` of the message and its padding, AES-256-IGE with the library's code, the sender's side picking the key offset), the secret layer's TL by hand (layer 101: `decryptedMessageLayer`, `decryptedMessage#91cc4674`, the service messages for layer, typing and read marks, `decryptedMessageMediaEmpty`; every constructor id is checked in a test against the CRC-32 of its schema line, TL's own rule) and the sequence numbers (the creator's out numbers odd, counting up; in numbers the other parity). `secret_link.rs` runs the dialogue: "Avvia una chat segreta" in the menu of a private chat sends `messages.requestEncryption`; `updateEncryption` brings the answer (we finish the key and check its fingerprint) or a request (answered at once with `acceptEncryption`); `updateNewEncryptedMessage` brings messages, decrypted, checked, logged and shown; we send `notifyLayer` first, then text, typing (`setEncryptedTyping`) and read marks (`readEncryptedHistory`). A chat is `secret/<id>.state` (key included, mode 0600) and `<id>.log` under the data directory; the window knows it as a basic group id near 9×10¹¹ (`secret_chat_id`), shown with a lock, in the same list. Tested: the exchange and the encryption between two simulated sides, the framing, the numbers, the disk. Not done: files and pictures (shown as a note), replies, editing, the self-destruct timer, a key fingerprint to compare, and messages sent while tg was not running (the account's updates are not caught up after a restart).
  - **GPU scenes, the bar first (2026-12-16, ADR-058):** `crates/ui` describes an interface as a `Scene` (filled rectangles and lines of text, in pixels and `0xRRGGBB`); `ui::Painter` paints one with the compositor's own GL context in the frame it is drawing, as one batch (solid quads, and glyph quads sampling an atlas that `fontdue` fills the first time each glyph is needed; it starts over if it fills) and `ui::cpu::raster` paints the same scene into pixels. The bar thread still does the layout (it needs the font's metrics) but can answer `ToBar::Scenes(true)` with `FromBar::Scene` instead of `FromBar::Frame`; `davide-wm msg gpu-ui [on|off]` switches (on by default since the apps moved in, ADR-059; the switch stays for the bar, the launcher and the cards). The launcher's box is a scene too (`Launcher::scene`, the painter's face 1; its pixels are exactly `draw_window`'s in a test) and follows the same switch; the cards (notifications, the volume indicator, the calendar, the mixer, the password prompt and the lock screen's) are written once for either output (a `Paint` trait: pixels or a scene; a test rasterises each scene and finds the card's own pixels, byte for byte) and follow the switch too, at the moment they are made. Tests: the bar's scene rasterised by the CPU equals what `draw_bar` always drew (to the last blended edge), and the GPU paints a scene as the CPU does (within 2 of 255, on the render node). The apps followed: see ADR-059.
  - **Apps inside the compositor, drawn by the GPU (2026-12-16, ADR-059):** the file manager, the file chooser and tg are no longer programs of their own. `apps.rs` hosts them the way the terminal is hosted: each app's Wayland client (the same `Client<A: Program>`) talks to our own server over a socket pair on the compositor's loop (`apps::client::Host` wraps the client, its worker, its timer and its bus services; the loop watches their fds, `TOKEN_APPS + fd`). Their windows are surfaces with `Content::App`, no buffer: `State::draw_tree` asks `Apps::draw`, and the app draws itself, in every frame, with a `Canvas` whose target is a `ui::Brush` (rectangles and glyph masks batched, rounded rectangles, circles and images by one shader each, `render::Renderer::shape`; masks and images found again by the ids they carry, `Mask::id` and `Image::id`, in a mask atlas and a texture per image that goes after a minute unused). The `Canvas` keeps its CPU target (tests, `DAVIDE_APPS_SNAPSHOTS`): a test draws one scene with both and compares them, and the tg snapshots are drawn twice. Input, focus, the clipboard and drag and drop need nothing new, they cross the socket as for any client. The file manager (with the bus names `org.freedesktop.FileManager1` and the portal's chooser, no D-Bus activation any more) starts with the compositor; tg starts at `msg tg` (its bus name, notifications and file dialogue unchanged) and ends 30 s after its last window. `msg files [path|URI]` and Main+F open folders; `~/7Scripts/davide-files` and `davide-tg` are two-line scripts that send those. A panic in an app, in its events or in its drawing, drops the apps with their windows and they start again two seconds later (`catch_unwind`; an abort or a stack overflow still takes the compositor along, the price of one process). Not kept across a live upgrade: the windows close. Test: `the_file_manager_shows_in_the_compositor` runs a server and the file manager against each other, draws the window with the GPU and sends it a key.
  - **wa, a WhatsApp client (2026-12-17, ADR-060):** a third app inside the compositor, with its back end in `crates/wa` as tg's is in `crates/tg`: `whatsapp-rust` (oxidezap, MIT; a Rust port of whatsmeow and Baileys, the linked-device protocol: Noise handshake, Signal, app-state and history sync) on a current-thread tokio runtime in a thread of its own, `Cmd`s in and `Event`s out over channels with a wake-up pipe. The library keeps the account's keys in `~/.local/share/davide-apps/wa/whatsapp.db` (SQLite); it keeps no chats or messages, so `store.rs` does: `chats`, `names` and `messages/<jid>` as tab-separated text (appended, deduplicated by message id, the history the phone sends at pairing and every message after), readable by the owner only. The window (`apps/src/wa`): the QR code to pair, drawn from the library's pairing string with the `qrcode` crate; then the chat list and the open chat, bubbles with the sender's name in groups, day separators, a composer; Alt+Up/Down changes chat, Esc closes it, Page Up/Down scrolls, Enter sends. Run it with `davide-wm msg wa` (`davide-wa`); it ends 30 s after its last window. **Not to be banned (the number is the user's own):** everything the account sends goes through `governor.rs` — a budget per kind of call (messages 20 a minute and 0.7 s apart, typing, receipts, presence, lookups, media), a burst refused instead of queued; read receipts only when the window has the keyboard and a chat is open, for the last few messages, never for the whole chat; "typing…" at most every 4 s while keys are typed; no lookups of contacts, groups or pictures in bulk (none at all yet); `PresencePolicy::Manual` is the plan so the client never says "online" on its own (a companion announcing itself would stop the phone's notifications); a temporary ban stops all sending until it ends. Out so far: media, replies, reactions, voice, calls, groups' member lists, notifications. Test: `snapshots` draws the QR, the list and a group on the CPU and the GPU; `cargo test -p wa -- --ignored` reaches WhatsApp with a fresh store and gets a QR. Pairing and anything after it needs the person's phone: `docs/wa-to-test.md`.
  - **Apps back in this repository (2026-12-12, ADR-054):** davide-apps' code moved to `crates/apps`, `crates/files` and `crates/tg`, and its single process became one binary per app: `davide-files` (file manager, `org.freedesktop.FileManager1`), `davide-chooser` (the FileChooser the portal forwards to, same bus name) and `davide-tg` (Telegram). Main+F runs `davide-files`. They share a Wayland client generic over the app (`Program`), so each binary carries and runs only its own; `run.sh` stays compositor-only, `dist/install-apps.sh` builds and installs the apps. The repository `davide-apps` is to be emptied and removed.
  - **Leaks and resources (2026-11-05):** a client waiting for a buffer back (Qt's shm backing store, e.g. Telegram on another workspace) spun on `wl_display.sync` because buffers of hidden windows were uploaded, and released, only when something was drawn: committed buffers are now uploaded on every loop pass. Shm buffers upload only their damaged areas (`wl_surface.damage`/`damage_buffer`, up to 16 rectangles under half the buffer, else all), and a tiled window redraws only those areas on screen (subsurfaces included; a new size or window geometry redraws the whole window). `debug` also lists the redrawn area of the last frames. Windows on other workspaces get no frame callbacks (windows being cast excepted), so their programs stop drawing until shown; their committed buffers are still uploaded and released, also while the screen is blanked or locked. Of the ~23 MiB of private memory, about 21 MiB is Mesa's own (measured on a bare renderer); its threads (glthread, threaded context) and the heap arenas made no measurable difference. Clipboard images moved out of memory (above). `malloc_trim` once a minute. `davide-wm msg debug` prints a `mem:` line (clients, surfaces, buffers, shm pools, clipboard bytes in memory, heap) to watch for leaks. Measured: 114 → 74 MiB PSS; CPU while idle at work 8 % → 0.2 %.
  - **Everyday extras (2026-11-05, to test on the TTY):** *do not disturb* (the bell toggles it; new notifications go to the list only, critical ones still pop up; the bell turns grey and shows "DND"; `davide-wm msg dnd [on|off]`); *launcher modes* — `=` calculates and converts units (`10 km in mi`, `100 f to c`, `2 gib in mb`), Enter copies; `>` runs a command in a built-in terminal that stays open; `:` finds an emoji by Italian or English name and copies it (names only: the font has no colour glyphs); `/` finds files under the home through plocate and opens them; *battery menu* (the battery widget): charge, status, power draw, time left, health, cycles, the charge limit (75–80 %, written through `sudo -n` to the battery's thresholds, off for a full charge) and the CPU level by hand or following the charger (`config::CPU_AUTO_LEVELS`); *three-finger swipe* right/left for the next/previous numbered workspace; *mixer* (Main+A or the volume and microphone widgets; replaces pavucontrol): output and input tabs, every device (monitors included), every playing or recording application and every card, nothing hidden; per-channel volume up to 150 %, mute, default device, ports, card profiles, moving streams; keyboard driven, wheel changes the selected row's volume, a click selects a row. Data and changes over the bar's PulseAudio connection, refreshed as the server reports changes.
  - **Switch-over (started 2026-11-05):** *done:* `~/.bash_profile` starts `davide-wm --session` on tty1 (the old line is kept in `~/.bash_profile.bak-hyprland`; `start-hyprland` still works from another tty), `dist/davide-wm-session.target` installed, `topbar.service` and `nwg-notifications.service` limited to Hyprland sessions by a `ConditionEnvironment=XDG_CURRENT_DESKTOP=Hyprland` drop-in, portal files installed, cliphist's history imported; the first live upgrade on DRM worked. *Still to do, after some days without problems:* remove Hyprland, xdg-desktop-portal-hyprland/-wlr, wf-recorder, awww, cliphist, wofi, nwg-notifications, grim, slurp, swappy, nm-applet, the topbar and super binaries and the absorbed dawn binaries; archive the `topbar`, `super` and `dawn` repos.
  - **Afterwards:** keep migrating the remaining `dawn` crates that touch the desktop (`cast`, see the backlog).

---

## 5. Building block view (structure)
*Static decomposition of the system. THIS is where the real paths of folders/modules go — it connects docs and code.*

### 5.1 Level 1 — the system as a whole
*A box diagram of the main modules/components and their responsibilities.*

Cargo workspace (ADR-015): one library crate per building block under `crates/`, one binary crate that wires them together. Rows marked *(planned)* do not exist yet; the Wayland server currently lives inside the binary crate (`crates/davide-wm/src/server/`) and moves to its own crate when it grows. Update the table as crates are created.

| Building block | Responsibility | Path |
|----------------|----------------|------|
| Binary / event loop | startup, backend selection (`--nested`/`--drm`, default by `WAYLAND_DISPLAY`), epoll loop, signals, socket, keybind dispatch, spawning, `outputs` debug command; later crash handling, live upgrade | `crates/davide-wm/src/main.rs`, `event_loop.rs`, `keyboard.rs`, `worker.rs` |
| Wire protocol | message codec, connections with fd passing, interface tables and opcode constants generated at build time from `protocols/*.xml` | `crates/wire/` |
| System FFI | hand-written bindings: EGL, GLES, GBM, xkbcommon | `crates/sys/` |
| JPEG decoder | baseline JPEG (Huffman, any subsampling, restart markers) for the compiled-in wallpaper; box-filter halving | `crates/jpeg/` |
| Config | all settings as `const`s: keybinds, colors, keyboard layout, render node; later window and monitor rules, fonts, paths | `crates/config/` |
| State / handover | `Persist` trait and binary encoder (`persist_struct!` lists every field), fd handover across exec; implementations live next to each type (`wm`, `wire`, `render`, `dbus`, `crates/davide-wm/src/server/persist.rs`, backends); orchestration (`encode`, `decode`, `upgrade`, `resume`) in `main.rs` | `crates/state/` |
| Backends | `nested` (client of the host compositor) and `drm`: `logind.rs` (session, TakeDevice, VT switch), `kms.rs` (atomic modesetting, scanout buffers, page flips), `input.rs` (libinput via logind); `headless` *(planned)* | `crates/davide-wm/src/backend/` |
| Renderer | EGL on GBM (surfaceless GLES 3 context), render targets exported as dmabufs, shm texture upload, solid/textured quads, scissor clip; later dmabuf import, damage, scanout planes, text | `crates/render/` |
| wa: WhatsApp client | the connection (`whatsapp-rust`) on its thread, the governor, the store of chats and messages; the window | `crates/wa/`, `crates/apps/src/wa/` |
| UI scenes | `Scene` (rectangles and text), the `Painter` that paints it with the GPU in the compositor's frame and the CPU rasteriser that tests compare it with | `crates/ui/` |
| Wayland server | clients and object maps, globals, protocol handlers (core, seat/output/focus, xdg-shell), surface tree, rendering of the scene | `crates/davide-wm/src/server/` |
| Window manager | dwindle tree, directional neighbours, `Rect`; later workspaces, rules, fullscreen/maximize, urgency | `crates/wm/` |
| Outputs | monitor policy and EDID, several CRTCs with mirroring, DPMS, blanking, idle screensaver, lid; headless outputs *(planned)* | `crates/davide-wm/src/backend/{kms,outputs}.rs`, `display.rs` |
| Bar | topbar's widgets, layout and drawing on a dedicated thread with its own epoll loop (`event_loop.rs`, `zones.rs`); talks to the compositor only through `ToBar`/`FromBar` messages and an eventfd | `crates/bar/` |
| Launcher | desktop-entry and bookmark scan, filtering, calculator, drawing of the box (`apps.rs`, `calc.rs`, `draw.rs`); the compositor owns the overlay (`LauncherView` in `crates/davide-wm/src/server/mod.rs`) and the keyboard grab | `crates/launcher/` |
| Clipboard | selections, persisted history, picker, data-control *(planned)* | `crates/clipboard/` |
| Notifications | D-Bus notification server, popups, panel | `crates/notifications/` |
| XWM | Xwayland process; X11 window manager and selection bridge; X11 protocol client | `crates/davide-wm/src/xwayland.rs`, `crates/davide-wm/src/server/xwm/`, `crates/x11/` |
| Screen cast / screenshots | portal backend, PipeWire video sources, screenshot selector and PNG encoder | `crates/davide-wm/src/{portal,cast,png}.rs`, `crates/pipewire/` |
| D-Bus | own minimal client: SASL EXTERNAL, little-endian marshalling of every type, calls with timeouts, signals, fd passing; server side: name requests, method returns, errors, signals | `crates/dbus/` |
| IPC | Unix socket commands, `davide-wm msg` CLI | `crates/davide-wm/src/ipc.rs` |
| Apps: client | the apps' Wayland client, generic over the app (`Program`): connection, seat, clipboard, drag and drop, shm buffers, event loop with the worker, timer and bus (`Service`); CPU drawing, glyphs (`ab_glyph`), keyboard, the text field | `crates/apps/src/{client,bus,canvas,glyphs,keyboard,textedit,theme,worker}.rs` |
| Apps: file manager and chooser | windows on folders, file operations, drag and drop, thumbnails, volumes; serves FileManager1 and the portal's FileChooser from inside the compositor; the back end (listing, operations, MIME and applications, thumbnails, udisks) in its own crate | `crates/apps/src/files/`, `crates/files/`, `crates/davide-wm/src/apps.rs` |
| Apps: tg | the Telegram client: login, folders, chats, messages, pictures, notifications; the connection (`grammers` on a tokio thread) in its own crate | `crates/apps/src/tg/`, `crates/tg/`, `crates/apps/src/bin/davide-tg.rs` |
| CLI tools | standalone commands moved from the dawn repo (ADR-057), one binary crate each, installed to `~/7Scripts` by `dist/install-tools.sh`; `md-core` is the only library | `cli/` |
| Process exec | detached spawn (`setsid`, close fds), helpers with timeouts *(planned)* | `crates/exec/` |

### 5.2 Directory structure
```
davide-wm/
├── Cargo.toml              # workspace; release profile
├── README.md               # this file
├── protocols/              # vendored protocol XML (wayland, xdg-shell, xdg-decoration, linux-dmabuf)
├── cli/                  # command-line tools moved from dawn, one crate per command (5.3, ADR-057)
├── tools/                # measure.py; display-watch.sh, dockwatch.sh, toneprobe.sh (hardware diagnostics, from dawn)
└── crates/
    ├── davide-wm/          # binary
    │   └── src/
    │       ├── main.rs         # startup, socket, epoll loop, keybinds, spawn
    │       ├── event_loop.rs   # epoll + signalfd
    │       ├── keyboard.rs     # xkb keymap/state, keymap memfd
    │       ├── backend/        # mod.rs (events, Drm), nested.rs, logind.rs, kms.rs, input.rs
    │       ├── ipc.rs          # command socket and `davide-wm msg`
    │       ├── worker.rs       # background jobs (thread + eventfd)
    │       ├── xwayland.rs     # Xwayland process, X display sockets
    │       ├── png.rs          # PNG encoder (LZ77 + fixed Huffman) for screenshots
    │       ├── cast.rs         # screen casts: PipeWire streams fed after each frame
    │       ├── portal.rs       # xdg-desktop-portal backend (ScreenCast, Screenshot)
    │       └── server/         # mod.rs (state, clients, render), compositor.rs (core, shm, SIGBUS guard), seat.rs,
    │                           # xdg.rs, workspaces.rs, selection.rs, dmabuf.rs, misc.rs (activation, bell, idle-inhibit),
    │                           # xwm/ (X11 window manager, selection bridge)
    ├── wire/               # build.rs generates interface tables from protocols/
    ├── sys/                # egl.rs, gl.rs, gbm.rs, xkb.rs
    ├── render/
    ├── bar/                # ported topbar: modules/, draw.rs, pulse.rs, dbus.rs (own D-Bus client, to merge with crates/dbus), assets/ font
    ├── dbus/
    ├── jpeg/
    ├── launcher/           # ported super: apps.rs, calc.rs, draw.rs, assets/ font
    ├── wm/
    ├── x11/                # minimal X11 client: setup, requests, replies, events
    ├── pipewire/           # libpipewire FFI: loop in our epoll, video source stream, SPA pods by hand
    ├── apps/               # the desktop apps: lib (client, files/, tg/) and src/bin/davide-{files,chooser,tg}.rs
    ├── files/              # file manager back end: dir, ops, mime, thumb, png, udisks, places, uri
    ├── tg/                 # Telegram back end: lib (thread, commands, events), chat, session
    └── config/
```
`run.sh` builds the release binary (`-p davide-wm` only) and live-upgrades every running instance; `dist/install-apps.sh` builds the apps (`-p apps`), copies `davide-files`, `davide-chooser` and `davide-tg` to `~/7Scripts`, installs their D-Bus activation files and desktop entries from `dist/apps/` and cleans only their build. `.cargo/config.toml` builds for this machine's CPU (`target-cpu=native`). `tools/measure.py [hyprland|davide-wm] [seconds]` measures memory (PSS/RSS) and CPU of either desktop stack. `dist/install-tools.sh [tool…]` builds the `cli/` crates one at a time (`nice cargo build --release -p <tool>`), copies them to `~/7Scripts` and cleans their build. `dist/davide-wm-session.target` binds the session to `graphical-session.target` (install it in `~/.config/systemd/user/`). Planned additions: `assets/`, `tools/` and the crates marked *(planned)* in sec. 5.1.

### 5.3 Level 2 — detail of the relevant building blocks
*Expand only the blocks that are not obvious. (Repeat for each one.)*

**Bar (`crates/bar/`)** — Ported from `~/0Projects/topbar` with its compositor-independent code almost unchanged (`draw.rs`, `icons.rs`, the font asset, `pulse.rs`, `dbus.rs`, `notify.rs`, `json.rs`, every sysfs/procfs widget). Removed: the layer-shell client, Hyprland IPC, single-instance and signal handling, urgency tracking. The compositor sends `ToBar::Width`/`Workspaces`/`Clients`/`Click`; the bar answers with `FromBar::Frame` (ARGB pixels, uploaded as a texture), `Workspace` (switch), `FocusApp` (Spotify) and `Notified` (a desktop notification came from an app on that workspace, which turns urgent until visited). Blocking work (helpers with timeouts, MEGA, Spotify HTTP) stays on the bar thread; a panic restarts its loop after 1 s.

**Launcher (`crates/launcher/`)** — `apps.rs`, `calc.rs` and `draw.rs` come from `~/0Projects/super` almost unchanged; the layer-shell client, singleton and idle watchdog are gone (the compositor always keeps Esc, the tap and a click outside as ways out). It runs on the main thread: scanning entries on open takes a few milliseconds. Spawned programs get every fd above stderr closed (`close_range`, super's ADR-8).

**CLI tools (`cli/`)** — The commands that lived in `~/0Projects/dawn` (a Rust rewrite of the old `~/7Scripts` shell and Python scripts), moved here on 2026-12-12 with their history summarised in ADR-057. Each crate builds one binary named like the crate; they share nothing with the compositor and run as plain processes.
- `tts` — text to speech with Piper (CPU-only, ~100 MB engine in `~/7Scripts/tts-engine/`, looked up next to the binary). Saves to the current directory and plays (default), saves only (`-n`), or plays and deletes (`-d`, the default for `--clipboard`). Play-and-delete streams sentence by sentence from one Piper process (first audio after ~2 s on a 206-word text, no gaps); a render over 30 s stops with the "Messaggio troppo lungo." clip embedded from `assets/`; sentences are capped at 50 words because Piper dies of `std::bad_alloc` on very long ones. A second `tts` while one speaks stops it (pid file in `$XDG_RUNTIME_DIR`).
- `cast` — Miracast/WFD source: Wi-Fi Direct group, RTSP handshake, RTP/MPEG-TS pump of a `wf-recorder` VAAPI encode, letterboxed to the sink's 16:9. Pure protocol logic in `src/wfd.rs` (tested). Its virtual-output mode creates a headless monitor through `hyprctl` and works only under Hyprland; mirroring under davide-wm needs a capture path of its own (sec. 11).
- `csv` — CSV as an aligned table with `|` and a `-` header rule: delimiter guessed, RFC 4180 quoting, Latin-1 fallback, numeric columns right-aligned, `-c 1-4,6,9` picks columns, paged through `less -S` on a terminal.
- `tod` — colours a markdown TODO by status prefix; `-n` pending only, `-s` counts per status.
- `md2docx`, `md2pdf`, `md2pdf-beta` on `md-core` (comrak + docx-rs): `md2pdf` converts the generated `.docx` with LibreOffice, `md2pdf-beta` writes the PDF in pure Rust with `genpdf` and the DejaVu fonts embedded (`md-core/fonts/`).
- `transcribe` (Whisper on Replicate; token from `REPLICATE_API_TOKEN`, `--token` or `~/.config/replicate/token`, never in the repo) and `plaud-get` (downloads a shared Plaud.ai recording): the only tools using `ureq`/`serde_json`.
- `stt` — records the microphone until Enter, transcribes with Whisper, copies the text.
- `tcla` — Claude Code inside a tmux session per directory, reused, with history resumed. `claude-statusline` — Claude Code's status line (`statusLine.command` in `~/.claude/settings.json`, by its extensionless path).
- `webcam` — pins the external C920's image parameters; run by the udev rule `cli/webcam/udev/99-webcam-c920.rules` (installed in `/etc/udev/rules.d/`) on `add` of `046d:08e5`. `fan-speed` — average fan RPM from huawei-wmi debugfs.
- `legacy/` directories keep the original script each Rust port replaced, as the parity reference.

**Outputs (`backend/outputs.rs`, `backend/kms.rs`, `display.rs`)** — Absorbs, from the former dawn repository (ADR-057), `monitor-manager` (hotplug rules, workspace placement, eDP-1 watchdog, idle blanking from input activity), `blk`/`blackout-core` (black screen per output; the MSI loses signal on DPMS, so it gets a black plane instead of DPMS off), `lid-action`, and `cast` (headless outputs). Idle blanking honours `idle-inhibit`.

**XWM (`server/xwm/`, `crates/x11/`, `xwayland.rs`)** — `crates/x11` speaks the X11 wire protocol on the WM socket: requests are queued and flushed at the end of each loop iteration, replies are waited for synchronously (2 s timeout, as wlroots does), events read meanwhile are queued. An X window becomes a window once it is mapped and its serial matches the one Xwayland set on a wl_surface; from then on it is keyed by that surface like an xdg toplevel, so tiling, focus, workspaces, rules and the bar need no X-specific code beyond `xwm::configure`, `focus`, `close` and the title/app id lookups. Selection transfers from X run one at a time; requests from X clients are read on the worker.

**Screen cast (`portal.rs`, `cast.rs`, `crates/pipewire/`)** — The portal backend owns `org.freedesktop.impl.portal.desktop.davidewm` on its own session bus connection and answers ScreenCast and Screenshot; a Start stays unanswered until the user picks a source and the stream has a node. `crates/pipewire` runs PipeWire's loop inside the compositor's epoll (its fd, `pw_loop_iterate`), so stream callbacks need no locks; the stream is a driver that offers one RGBx format at a fixed size with a variable frame rate and asks PipeWire for memfd buffers, and the SPA pods for that are written by hand because libspa's builder is header-only. The screenshot selector (`ShotView` in `server/mod.rs`) replaces `grim`/`slurp`/`swappy`, without annotations.

**Apps (`crates/apps`, `crates/files`, `crates/tg`)** — Inside the compositor since ADR-059 (it left the process of its own of ADR-049 and ADR-054). `client.rs` is the Wayland client: `Client<A: Program>` owns the connection and what every app needs (seat, keymap, key repeat, clipboard, drag and drop) and calls the app's handlers for its windows; `Host<A>` adds the worker (blocking jobs on threads, a byte on a pipe to wake the loop), the timer, the app's own descriptors (inotify, tg's wake-up pipe) and its bus `Service`s, and is what `apps.rs` of the compositor drives from the main epoll loop (`fds`, `ready`, `pump`). The app draws with a `Canvas` (`canvas.rs`): into a `ui::Brush` on the compositor's GL context for its windows, or into pixels for tests. A bus connection that fails ends the apps (they start again), so a restarted dbus-broker never leaves two owners of a name. Names: `org.freedesktop.FileManager1` and `org.freedesktop.impl.portal.desktop.davideapps` (the portal's FileChooser backend, the compositor's portal forwards to it over the bus, as it did when it was another process), `net.lancini.DavideTg`. The file manager and chooser stay for the session (idle they hold the bus names and little else: `fm_close` lets go of the database and the application list with the last window); tg, once logged in, keeps its connection while a window is open and 30 s after, notifying the messages that arrive (`Notify` with the `desktop-entry` hint `davide-tg`, so a click focuses its window). tg: `grammers` on a current-thread tokio runtime in its own thread, commands in and events out over channels with a wake-up pipe; its api_id/api_hash and session (the account's keys) stay in `~/.local/share/davide-apps/tg` (0600), downloads in `~/.cache/davide-apps/tg`; folders from `messages.getDialogFilters` applied to the loaded chats; pictures decoded with `crates/jpeg` (baseline only).

---

## 6. Runtime view
*Important dynamic scenarios: how the components work together at runtime. Only the key flows.*

### Scenario: "Startup from a TTY"
1. User runs `davide-wm` on a TTY; it opens a logind session (`TakeControl`), takes the DRM device and input devices with `TakeDevice`.
2. Enumerates connectors, applies monitor rules from `crates/config/`, sets modes with an atomic commit, initialises GBM/EGL per GPU.
3. Creates the Wayland socket, exports `WAYLAND_DISPLAY`/`DISPLAY` to the systemd user manager and D-Bus activation environment, starts `graphical-session.target`.
4. Registers D-Bus names (notifications, portal backend), opens the IPC socket, loads the persisted clipboard history, spawns autostart programs (none at the moment).

### Scenario: "Live upgrade"
1. `run.sh` installs the new binary and sends `davide-wm msg upgrade` (or a keybind triggers it).
2. The running process finishes the current frame, stops reading client sockets, serialises its whole state (protocol objects of every client, windows, workspaces, outputs, seat, selections, bar/notification/clipboard state) into a versioned blob in a `memfd`, and clears `O_CLOEXEC` on the fds to keep: Wayland listening socket and client connections, shm/dmabuf buffers, DRM, input devices, logind D-Bus connection, Xwayland WM socket, PipeWire, IPC socket.
3. It `execve`s the new binary with `--resume <memfd>`: same PID, so Xwayland and spawned children stay its children and the logind session stays valid.
4. The new process rebuilds state from the blob, re-creates the GL context and re-imports textures from the kept buffers, and resumes reading clients. Clients see at most one delayed frame.
5. If the blob version is unknown or restoring fails, it `execve`s the previous binary (kept as `$XDG_RUNTIME_DIR/davide-wm-prev-<pid>`) with the same blob; it falls back once at most.

### Scenario: "Key press to frame"
1. libinput fd readable → event processed by xkbcommon.
2. Keybind table checked first; if matched, the WM action runs (e.g. switch workspace); otherwise the key goes to the focused client.
3. Damaged outputs are scheduled; on the next vblank the renderer composites only damage (or scans out a fullscreen client buffer directly) and sends frame callbacks.

### Scenario: "Browser starts a screen cast"
1. Browser calls the xdg-desktop-portal frontend, which forwards `CreateSession`/`SelectSources`/`Start` to davide-wm's portal backend.
2. davide-wm shows its source picker, creates a PipeWire stream for the chosen output or window and returns its node id.
3. After every frame the compositor draws (at most `CAST_FPS` a second) the source is read back and copied into the stream, until the session is closed.

### Scenario: "Blocking work"
1. A bar widget needs a slow result (Spotify HTTP, helper process, MEGA).
2. The request goes to a worker thread with a timeout; the main loop keeps running and the widget keeps its old value.
3. The result comes back through a channel watched by the event loop and triggers a redraw only if the text or colour changed.

---

## 7. Deployment view
*Where the software runs: infrastructure, environments, building block → node mapping.*

| Environment | Infrastructure | Notes |
|-------------|----------------|-------|
| dev | nested backend inside the running Hyprland session (`cargo run -p davide-wm`, then `WAYLAND_DISPLAY=<socket printed at startup> foot`); headless backend for automated tests later | Main modifier is Alt when nested (Super belongs to Hyprland): Alt+T terminal, Alt+Q close, Alt+arrows focus, Alt+Shift+E exit. No risk to the working session; DRM tests on a second TTY. |
| prod | the laptop, started from a TTY login (`davide-wm` to try it, `davide-wm --session` as the real session: exports the environment to systemd/D-Bus and starts `davide-wm-session.target`; Super is the main modifier) | The only session since 2026-11-05 (Hyprland uninstalled). Ctrl+Alt+F1…F12 switch VT, Ctrl+Alt+Backspace exits. `davide-wm outputs` lists connectors and the one that would be driven. |

- **Build/CI-CD:** `cargo build --release` (opt-level, LTO, strip, panic handling decided in ADR-006); `run.sh` installs the binary to `~/7Scripts/davide-wm` and the unit file from `dist/`; `dist/install-apps.sh` installs the apps. No CI.
- **Configuration & secrets:** configuration compiled in (`crates/config/`). Spotify client credentials are currently compiled into topbar (known debt, sec. 11); the refresh token stays in `~/.local/state/topbar/spotify-token` until moved to `~/.local/state/davide-wm/`.

---

## 8. Crosscutting concepts
*Themes that run through the whole system. High value: it explains the project's implicit rules.*

- **Domain model / main entities:** `Output` (connector, mode, position, DPMS state, workspaces), `Workspace` (id 1–41, `chat`, special `resize`; dwindle tree; urgent flag), `Window` (Wayland toplevel or X11 window; surface tree; rules applied), `Seat` (keyboard focus, pointer, selections), `Notification`, `ClipboardEntry`, `CastSession`.
- **Persistence:** none for compositor state across reboots (live upgrade passes it in memory). Clipboard history persisted to `~/.local/state/davide-wm/clipboard.d/` (index plus a file per image) with a size cap; entries offered with a sensitive hint (`x-kde-passwordManagerHint: secret`) are never stored. Bar caches as in topbar.
- **Handover-ready state (live upgrade):** all long-lived state lives in plain owned structs (ids/indices, no raw pointers, no closures) that can be serialised; every kept fd is registered in one fd table; anything not serialisable (GL objects, caches) must be rebuildable from the serialised state. Serialisation format is versioned; a new field needs a default for old blobs.
- **Security & auth:** clients are trusted (single user). data-control and screen capture are privileged: data-control open to any client (needed by `wl-copy`/`wl-paste`), screen capture only through the portal (user picks the source). IPC socket is `0600` in `$XDG_RUNTIME_DIR`. Spawned processes never inherit compositor fds (close everything above stderr, `O_CLOEXEC` everywhere — super ADR-8).
- **Error handling & logging:** the main loop never blocks: every wait has a timeout (topbar ADR-052 rule: 2× worst measured case, with per-category minimums) and anything longer than a few milliseconds runs on a worker thread. Non-core features run behind `catch_unwind` and are disabled on panic instead of killing the session. On fatal errors the DRM master and VT are released before exit. Logs go to stderr → journald, no log files.
- **Internationalisation / configuration / feature flags:** English UI strings; all configuration as `const`s in `crates/config/`; features enabled at compile time only if needed (no runtime flags).
- **Testing:** unit tests for pure logic (dwindle tree, rules, calc, `.desktop` parsing, D-Bus marshalling); integration tests on the headless backend with real Wayland clients; manual testing nested, then on a TTY. Resource usage measured against a Hyprland baseline (sec. 10).
- **Input focus safety:** an overlay that grabs the keyboard (launcher, picker) must always have a way out (ESC, timeout, focus loss) — super ADR-7 locked the whole session once.

---

## 9. Architectural decisions (ADR)
*The important choices with their reasons. One register line, plus full ADRs below where needed.*

| # | Decision | Status | Date | Rationale (brief) |
|---|----------|--------|------|-------------------|
| 1 | Write the compositor from scratch (no smithay, no wlroots) | accepted | 2026-11-04 | Full control and understanding, same raw-bindings approach as topbar/super; accepted cost: much larger effort. |
| 2 | GLES2 renderer with direct scanout | proposed | 2026-11-04 | GPU clients send dmabufs; software compositing of 2160x1440 + 2560x1440@120 would cost too much CPU. |
| 3 | logind over own D-Bus instead of libseat | accepted | 2026-11-04 | One dependency less; D-Bus code is needed anyway. Calls are synchronous with a 500 ms timeout because libinput asks for device fds from inside its own calls. |
| 4 | Compile-time configuration in `crates/config/` | proposed | 2026-11-04 | Same as topbar ADR-001 and super; zero parsing, zero runtime errors from config. |
| 5 | Absorb topbar, super and dawn helpers as in-process modules | accepted | 2026-11-04 | Removes IPC, polling, forks and version breakage. |
| 6 | Single-threaded main loop + worker threads for blocking work | proposed | 2026-11-04 | Simple ownership of state; a blocked main loop freezes the screen. |
| 7 | Dwindle tiling as the only tiling layout | accepted | 2026-11-04 | Same behaviour as today's Hyprland setup. |
| 8 | Own X11 window manager for Xwayland (no xwayland-satellite) | accepted | 2026-11-04 | Minimal external requirements; only the Xwayland binary stays. |
| 9 | Own xdg-desktop-portal backend + libpipewire stream for screen sharing | accepted | 2026-11-04 | Replaces xdg-desktop-portal-hyprland/-wlr; frontend and PipeWire stay because browsers talk to them. |
| 10 | Own clipboard history and notification server | accepted | 2026-11-04 | Replaces cliphist, wl-paste, wofi and nwg-notifications. |
| 11 | No lock screen | accepted | 2026-11-04 | Blanking with blk is enough. |
| 12 | Development with a nested backend inside Hyprland | proposed | 2026-11-04 | Develop without losing the working session. |
| 13 | IPC socket with text commands for remaining scripts | proposed | 2026-11-04 | Keeps scripts like `empty` working without `hyprctl`. |
| 14 | Live upgrade by re-exec with state + fd handover | accepted | 2026-11-04 | Deploy new builds without losing open windows; possible only because all state is ours. |
| 15 | Single repo, Cargo workspace with one crate per building block, one binary | proposed | 2026-11-04 | Everything built together, but parallel and incremental compilation stays fast as the project grows. |
| 16 | Own screenshot taker without annotations | accepted | 2026-11-04 | Much simpler than an editor; replaces grim, slurp and swappy. |
| 17 | No system tray (StatusNotifier host) | accepted | 2026-11-04 | nm-applet's icon is dropped; network status is already in the bar. |
| 18 | Clipboard history persisted across reboots | accepted | 2026-11-04 | Same behaviour as cliphist today. |
| 19 | Own Wayland wire protocol implementation instead of libwayland/wayland-rs | accepted | 2026-11-04 | Live upgrade needs full ownership of client object maps and ids; libraries hide them. Tables are generated from the XML. |
| 20 | Hand-written FFI to C libraries, `libc` as the only crate | accepted | 2026-11-04 | Few functions are needed; no binding crates to track; fits the from-scratch rule. Supersedes the crate list in sec. 4. |
| 21 | Nested backend renders through GBM and hands dmabufs to the host | accepted | 2026-11-04 | Same render path as the future DRM backend; no libwayland-client or wl_egl_window needed. |
| 22 | Client buffers are uploaded at render time, then released | accepted | 2026-11-04 | Protocol handling never touches GL; only the render step needs the renderer. |
| 23 | One wallpaper, compiled into the binary, decoded at startup on a worker thread | accepted | 2026-11-04 | The owner only ever uses `/wallpapers/1.jpg`. `build.rs` embeds the file named in `config::WALLPAPER` (not committed to the repo); own baseline JPEG decoder, halved while it still covers 2560x1600, drawn with mipmaps and cropped to cover each output. Slideshow dropped. |
| 24 | Activation requests mark windows urgent instead of focusing them | accepted | 2026-11-04 | Same as Hyprland's default; urgency feeds the bar's red workspaces (M2). |
| 25 | KMS through raw kernel ioctls, no libdrm | accepted | 2026-11-04 | A dozen ioctls with stable uapi structs; same reasoning as ADR-020. |
| 26 | One output at a time until M4 | superseded by 33 | 2026-11-04 | All workspaces live on eDP-1 today; real multi-monitor rules need the `dawn`/monitor-manager inventory planned for M4. Order: `config::OUTPUT_PRIORITY`, then any connected output. |
| 27 | GPU memory on the render node, KMS on the card node | accepted | 2026-11-04 | The card fd survives a live upgrade, so everything allocated through it would leak; render-node allocations die with the process. Scanout buffers are imported into KMS via PRIME and freed by the next process after its first flip. |
| 28 | Upgrade blob with a format number and a copy of the previous binary | accepted | 2026-11-04 | `BLOB_FORMAT` changes on incompatible layout changes; a binary that cannot read the blob execs `$XDG_RUNTIME_DIR/davide-wm-prev-<pid>` (copied at start and after each successful upgrade, one per instance so nested tests cannot replace it, removed on exit) with it, so the session survives. The fallback happens once at most: a previous binary that cannot read the blob either exits instead of looping. Textures travel as pixels, dmabufs are imported again, shm pools mapped again; keys held during the upgrade are forgotten. |
| 29 | The bar runs on its own thread, not in the main loop | accepted | 2026-11-04 | topbar's sources block (helpers up to 1 s, HTTP up to 3 s) and may panic; a thread keeps the compositor responsive and alive, and the port stays close to topbar. Its state is not part of the live upgrade: the new process starts a fresh bar. |
| 30 | `fontdue` and `ureq` (rustls) allowed in `crates/bar` | accepted | 2026-11-04 | Inherited from topbar: font rasterising and the Spotify Web API. Pure Rust; to be revisited (own TLS is out of scope). |
| 31 | Focus follows the mouse | accepted | 2026-11-04 | Like Hyprland's default (`follow_mouse = 1`): the toplevel under the pointer gets the keyboard focus, and a new window splits the window under the pointer. Workspace switches restore the last focused window until the pointer moves. |
| 32 | Launcher on the main thread, opened by tapping the main modifier | accepted | 2026-11-04 | Unlike the bar it has no blocking sources; keys go straight to it with no thread hop. The tap is detected in the key handler: the modifier pressed and released with no other key in between. |
| 33 | One primary output plus mirrors | accepted | 2026-11-04 | The owner works on one screen at a time (the MSI, or the laptop). Workspaces live on the primary output; any other lit output gets a scaled, letterboxed copy (`glBlitFramebuffer`). An unknown external monitor therefore mirrors the panel instead of extending it above (monitor-manager's "dual" layout), which also suits projectors; real extended layouts can come later. Policy in `backend/outputs.rs`, pure and tested; matching on the EDID model, never on the connector, which changes with the cabling. |
| 34 | Blanking inside the compositor | accepted | 2026-11-04 | No overlay window or `hyprctl`: blanking powers down every output except the `OUTPUT_BLANK_BLACK` ones (the OLED MSI, which would drop the signal and re-handshake), which get one black frame and are powered down later (`config::BLANK_POWER_OFF`: 10 minutes idle with the 1-minute screensaver, 30 with 5, 45 with 30, else 15 minutes after blanking, never with the screensaver off; added 2026-11-07, slow to come back but not left on for hours). Input during the 700 ms grace is ignored; then the first press, motion or scroll wakes and is swallowed, releases always pass so no key stays down in a client. Idle blanking skips while a client with a window on screen holds an idle inhibitor (monitor-manager ignored them). Screensaver settings persist in `$XDG_STATE_HOME/davide-wm/screensaver`. |
| 35 | Lid inhibitor as a logind fd held by the compositor | accepted | 2026-11-04 | Replaces the `systemd-inhibit sleep infinity` process and its pidfile; the fd survives a live upgrade in the blob. While held, closing the lid leaves the session running and only darkens the panel. |
| 36 | DP link check through `journalctl -k` | accepted | 2026-11-04 | After lighting an exclusive monitor, a worker job waits `LINK_CHECK_DELAY_MS` and greps the kernel log for amdgpu's `enabling link N failed`: when training fails, KMS still reports the output lit while it shows nothing. `/dev/kmsg` is not readable (`dmesg_restrict`). On failure the connector is skipped until unplugged and the panel comes back. A modeset error on an external monitor is handled the same way. |
| 37 | Clipboard history captured by the compositor itself | accepted | 2026-11-04 | No `wl-paste --watch`: on each new clipboard selection the compositor asks the owner for one type through a pipe and reads it on the worker (3 s deadline). Primary selection is not recorded, like cliphist. When the owner exits, the compositor keeps serving the captured clip. Picker and history share the launcher box (`Launcher::picker`). The history lives in the live-upgrade blob and in its own file, written on the worker. |
| 38 | Notification server on the main thread | accepted | 2026-11-04 | Uses `crates/dbus` (server side added) with the bus fd in the main epoll: calls are short and need compositor state. The name is requested with replace-existing and do-not-queue: when another server holds it (nested inside Hyprland) notifications stay off. Popups are cards drawn by `launcher::card` and composited like the launcher; the list reuses the picker. NotificationClosed is sent when a popup expires, while the entry stays in the list. Before switch-over, remove `~/.local/share/dbus-1/services/org.freedesktop.Notifications.service` and the `nwg-notifications` user service. |
| 39 | Own X11 client instead of x11rb | accepted | 2026-11-05 | About 600 lines cover setup, the requests a WM needs and event parsing; no new crate dependency (constraint 4), and the connection state (fd, sequence number, buffered input) is plain data that goes into the live-upgrade blob. Only synchronous round trips, so no reply can be pending across an upgrade. |
| 40 | Xwayland started with the compositor, not on demand | accepted | 2026-11-05 | Simpler than lazy start (no socket watching, no clients waiting for a server that is starting) at the cost of one idle process. Xwayland gets its own socketpair as Wayland connection, which identifies it for `xwayland-shell-v1`. Restarted once it has run 10 s, so a crash loop stops. |
| 41 | libpipewire on the compositor's loop, CPU copies | accepted | 2026-11-05 | PipeWire's loop fd sits in the main epoll instead of a `pw_thread_loop`: no locking, callbacks see compositor state. Frames are read back with `glReadPixels` into memfd buffers in RGBx (the byte order GL gives): no modifier negotiation, works with every consumer; dmabuf export can come later if the copies show up in profiles. |
| 42 | Portal source picker in the launcher box | accepted | 2026-11-05 | No separate dialog program (xdg-desktop-portal-hyprland ships one in Qt): the picker reuses `Launcher::picker`, so typing filters windows. Only one source per session; `multiple` is ignored. |
| 43 | Screenshots inside the compositor | accepted | 2026-11-05 | Replaces grim, slurp and swappy: the frozen frame is the selector's background, so what is saved is what was on screen when Print was pressed. Saved to `~/Screenshots/` and copied to the clipboard; swappy's annotations are dropped. PNG encoding (own deflate, about 0.25 s for a full 2160x1440 frame in release) runs on the worker. |
| 44 | Floating dialogs | accepted | 2026-11-05 | Hyprland floated dialogs on its own; tiling them made file pickers and confirmations take half the screen. A workspace keeps its floating windows apart from the dwindle tree, with a position chosen once (centred in the work area) and the size the client picks. Neighbour navigation and swapping stay tile-only. |
| 45 | Lock screen inside the compositor | accepted | 2026-11-05 | No ext-session-lock client: the compositor already owns the input and the frame, so locking is a flag that stops both. PAM through FFI on the worker (a wrong password costs pam_unix's delay). A crash of the compositor ends the session rather than leaving it unlocked behind a dead locker. |
| 46 | Password agents in the compositor | accepted | 2026-11-05 | polkit and NetworkManager agents share one system bus connection and one password box; the polkit check goes through polkit's own helper socket, so no PAM code runs for it here. Only Wi-Fi PSK secrets are answered; other secrets get NoSecrets. |
| 47 | Built-in terminal drawn from its cells | accepted | 2026-11-06 | 10–20 terminals open (many of them Claude Code) cost foot ~10–20 MiB each in window pixels, shared with the compositor that reads them. Drawing glyphs from one atlas straight into the frame leaves a terminal with its text only. The terminal is a real Wayland client of our own server over a socket pair, so tiling, focus, workspaces and the clipboard need no special cases; only its content (`Content::Term`) and its keys (taken from the compositor's own keymap state, with repeat) bypass the wire. A compositor crash takes the shells with it, which is why foot stays the default until this is proven. |
| 48 | File manager built in, drawn like the terminal | superseded by 49 | 2026-11-09 | Thunar took ~60–100 MiB with its GTK stack and tumbler for what is mostly a list of names. A file manager window is one more window of the terminals' client (same glyph atlas, no pixel buffers; thumbnails only for the tiles on screen), and its back end is a crate of plain functions that run on the worker, so a slow disk or a network mount never stalls the compositor. Being the portal's file chooser too means Chromium and other portal users get the same windows instead of GTK's dialog. A chooser request does not survive a live upgrade (the portal answers it as failed); its window stays as a plain file manager window. |
| 49 | Desktop apps in their own process (davide-apps) | superseded by 59 (amended by 54 before) | 2026-11-10 | A bug in an app inside the compositor ends the session; apps that parse untrusted input (mail, the network) must not see every key and the screen, nor keep passwords in the compositor. The file manager and the file chooser moved to `davide-apps`, one process for all such apps (one font cache, one connection), drawn on the CPU into shared-memory buffers. The compositor keeps what has to be in it: the terminal, the bar, the launcher, the screen-cast and screenshot portal. |
| 50 | Settings, Inhibit and Notification portals in davide-wm; no a11y bus, no gvfs | accepted | 2026-11-16 | xdg-desktop-portal-gtk (~10 MiB with GTK) only served fixed settings, inhibitors and notifications here; the at-spi bus and gvfs (~10 MiB) served no one after Thunar. Answering the three interfaces is a few dozen lines on the portal connection davide-wm already has. Lost: the GTK print, app chooser and access dialogs (no app here asks for them). |
| 51 | GSettings keyfile backend; no dconf daemon | accepted | 2026-11-28 | dconf-service only stored a handful of GTK app preferences here; the keyfile backend is built into GIO and keeps them in a text file with no process running. Apps that call the dconf client directly lose their writes. |
| 52 | Own Secret Service instead of gnome-keyring | accepted | 2026-11-29 | gnome-keyring ran two daemons (~5 MiB) and crashed on a property read of a locked item; the session already has a password prompt and PAM. The disk is not encrypted, so the store is, under the login password; `ring` was already built for ureq's rustls. |
| 53 | davide-wm is the portal frontend; no xdg-desktop-portal | accepted | 2026-11-29 | The frontend, document portal and permission store (~18 MiB) only relayed calls to our own backend and served sandboxes, and the last flatpak (LocalSend) has a native package. Sandboxed apps would need document ids and permissions again. |
| 54 | Apps in this repository, one binary and process each | superseded by 59 | 2026-12-12 | One repository instead of two (no path dependencies across repos, one README); a process per app isolates them (a crash or a hang in tg, which stays connected and reads the network, no longer takes the file chooser along) for about 3–5 MiB more per app running. The client is generic over the app, so a binary links only its own app (tg's grammers and tokio stay out of the file manager). Bus names kept: the portal's FileChooser target and FileManager1. |
| 55 | Telegram client "tg" on `grammers` (Rust MTProto) | accepted | 2026-11-19 | From davide-apps (its ADR-004): a light client instead of Telegram Desktop or its forks; `grammers` over TDLib to stay in Rust and avoid a large C++ library with its own database; its tokio runtime on a thread of its own, talking to the event loop over a channel and a wake-up pipe. |
| 56 | tg media decoders as system libraries loaded with `dlopen` on first use | accepted for sound (2026-12-13); stickers and video proposed | 2026-11-18 | From davide-apps (its ADR-005): voice (libopus), WebP stickers (libwebp), animated stickers (rlottie), video (ffmpeg) without writing decoders. Sound is done: `crates/apps/src/audio.rs` loads libpulse-simple, libopusfile, libmpg123 and libopus when a sound first plays or records; nothing is linked, so tg costs nothing until then. The Ogg Opus muxer for recordings is our own (200 lines, CRC checked by libopusfile in its test). |
| 57 | dawn's command-line tools in `cli/`, one binary crate each | accepted | 2026-12-12 | One repository for everything on this desktop; the tools stay separate processes because they are run by hand, by udev and by Claude Code, not by the compositor. |
| 58 | Interfaces as scenes painted by the GPU, step by step | accepted (the bar, the launcher's box and the cards; the apps are ADR-059) | 2026-12-16 | The bar, the launcher box and the cards were drawn by the CPU into pixel buffers and uploaded as textures. `crates/ui` makes them scenes (rectangles and text) painted in the compositor's frame. Order: the bar (done, behind `msg gpu-ui`), the launcher box and the cards, then the apps that can live in the compositor (the file manager and chooser) on a thread of their own with their panics caught, as the bar's already is; tg last, because it carries the network and the decoders, whose faults must not reach the compositor. Out of process stays the rule for anything that loads code from outside (ADR-049's reason). Consequence: no per-window shm buffers for what moves in (a maximised app window held two of about 15 MB), one Mesa for all of it; the apps' separate-process design (ADR-054) is revisited app by app, not at once. |
| 59 | The apps run inside the compositor and draw with its GPU | accepted | 2026-12-16 | Asked for: one executable, everything on the GPU, to cut the processes and the pixel buffers (a maximised app window held two of about 15 MB, copied to the GPU again). The way is the terminal's (ADR-047, and ADR-048 for the file manager before ADR-049 took it out): an in-process client of our own server on a socket pair, windows without buffers, drawn by the compositor, so tiling, focus, the seat and the clipboard are untouched; the app's `Canvas` has a GPU target and the apps' code did not change beyond it. What it costs, said in ADR-058's discussion: the apps were already gone from memory when idle (they quit after 30 s), so the saving is the buffers and the processes while open, not the idle; a fault is no longer contained by a process (panics are caught and the apps restart; aborts, stack overflows and memory corruption in the code that maps files or decodes media now take the session along), and a call that blocks stalls the frame: the apps keep blocking work on their worker threads, the compositor's loop only draws. tg is in as well, with the network on its own thread. Kept out of process: anything that loads code from outside. |
| 60 | wa: WhatsApp as a linked device, by `whatsapp-rust`, behind a rate governor | accepted | 2026-12-17 | Asked for, on the user's own number. Official ways do not exist for personal accounts (the Cloud API is for businesses), a bridge (mautrix + Matrix) costs a server and a second client, the web page is what there was. `whatsapp-rust` is the maintained Rust port of the protocol (MIT, 0.8, activity this month), modular (storage, transport, HTTP, runtime are traits), with its own presence policy and admission hooks, and improvements can go back to it. The risk is Meta's: an unofficial client may get the number suspended, so the account is touched as little and as humanly as possible (see the wa bullet): passive by default, the governor between the person and the servers, nothing automatic. It cannot be tested without the phone: pairing and first messages are the person's to do. Calls and video stay out until the rest has run for a while. |

<details>
<summary>ADR-001: Write the compositor from scratch</summary>

- **Context:** the goal is one optimised process that the owner fully understands; topbar and super already use raw protocol bindings instead of toolkits.
- **Decision:** no compositor framework. Allowed: thin bindings and protocol code (`wayland-server`, `drm`, `gbm`, `input`, `xkbcommon`, EGL/GL loaders, `x11rb`, `pipewire`).
- **Alternatives considered:** smithay (recommended by the assistant: ready DRM/libinput/renderers/protocols, used by niri and COSMIC); wlroots via FFI (mature C, unsafe-heavy bindings).
- **Consequences:** many months of work before parity; every protocol, the DRM atomic path, dmabuf handling and the XWM are ours to write and debug. smithay and niri remain the reference for how things are done.
</details>

<details>
<summary>ADR-057: dawn's command-line tools in cli/</summary>

- **Context:** `~/0Projects/dawn` rewrote the `~/7Scripts` scripts in Rust, one crate per command. davide-wm absorbed its desktop glue (monitor-manager, blk, brightness, the lid tools, the Hyprland calls); what was left were standalone commands, kept in a second repository with its own README and build profile.
- **Decision:** move them into this workspace under `cli/<command>/` (not `crates/`, whose `*` glob would take a `tools/` folder without a manifest as a member), with their shared dependencies in `[workspace.dependencies]`. They keep their names, behaviour and separate binaries; `dist/install-tools.sh` builds them one crate at a time and installs them to `~/7Scripts`. Not moved: `empty` (it placed windows through `hyprctl`) and dawn's `archive/` (the tools davide-wm absorbed). The dawn repository was deleted afterwards.
- **Carried-over decisions from dawn:** command names never change (udev, Claude Code and muscle memory call them by path); no extension on installed commands; external crates only where foreign formats or HTTPS need them (`serde_json`, `ureq` with rustls, `comrak`/`docx-rs`/`genpdf`), everything else on `std` and `extern "C"`; binaries are replaced through a `.new` copy and `mv`, since a running binary cannot be overwritten ("Text file busy").
- **Consequences:** the tools now build with this workspace's release profile (unwinding panics instead of dawn's `panic = "abort"`). `cast`'s virtual-output path still depends on Hyprland.
</details>

<details>
<summary>ADR-014: Live upgrade by re-exec</summary>

- **Context:** once davide-wm is the daily session, every new build would otherwise mean logging out and losing every open window.
- **Decision:** the running process serialises its state into a versioned `memfd` blob, keeps the needed fds open across `execve`, and execs the new binary in the same PID, which restores the state and continues (sec. 6, "Live upgrade").
- **Alternatives considered:** client reconnection protocols (only some Qt/KDE clients support them; Chromium and foot do not); a tiny stable proxy process holding client connections (doubles every message, the proxy itself can never be upgraded).
- **Consequences:** every module must keep its state serialisable from M0 on (sec. 8); the blob format needs versioning and migrations; a failed restore falls back to the previous binary. Upgrade paths must be tested on the headless backend with real clients.
</details>

<details>
<summary>ADR-009: Own portal backend for screen sharing</summary>

- **Context:** browsers only screen-share through the xdg-desktop-portal ScreenCast API, which delivers video through PipeWire.
- **Decision:** davide-wm implements `org.freedesktop.impl.portal.ScreenCast` (and `Screenshot`) itself and produces the PipeWire stream with libpipewire.
- **Alternatives considered:** `wlr-screencopy` + xdg-desktop-portal-wlr (one more daemon, no window sharing); writing the PipeWire native protocol in-house (complex POD/negotiation, deferred).
- **Consequences:** xdg-desktop-portal and PipeWire stay as external requirements; davide-wm must install a `.portal` file and a `portals.conf` that routes ScreenCast/Screenshot to it. *Since 2026-11-29 (ADR-053) davide-wm is the portal frontend itself and xdg-desktop-portal is gone.*
</details>

---

## 10. Quality requirements
*Detail/expansion of sec. 1.2 with measurable quality scenarios.*

| Quality | Scenario | Metric / threshold |
|---------|----------|--------------------|
| Performance | Idle desktop, bar ticking every second | CPU and RSS below the measured baseline of Hyprland + topbar + super + helpers (baseline to be measured before M1) |
| Performance | Typing in foot on the MSI at 120 Hz | No missed vblank; key-to-frame ≤ 1 refresh |
| Reliability | A bar widget, the launcher or the notification server panics | Feature disabled and logged; compositor and clients keep running |
| Reliability | Any external call hangs (D-Bus peer, helper, HTTP) | Main loop iteration never exceeds its budget; timeout rule applied |
| Reliability | Compositor exits or crashes | VT and DRM master released; the TTY is usable again |
| Compatibility | Daily apps: foot, Chromium, VS Code, Thunar, Spotify, Audacity (X11), LibreOffice | Open, tile, fullscreen, clipboard and screen sharing in Chromium work |

---

## 11. Risks and technical debt
*Be honest: what is fragile, what was deferred, what needs watching.*

| Risk / debt | Impact | Mitigation / plan |
|-------------|--------|-------------------|
| From-scratch scope (DRM, dmabuf, XWM, portal, PipeWire) is very large | Years-long project; long time before switch-over | Strict milestones, each usable; Hyprland stays as fallback; read smithay/niri/wlroots as references. |
| Compositor crash = whole session lost | Lost work in every open app | Non-blocking rule, panic isolation, headless integration tests, nested development. |
| GPU/driver edge cases (dmabuf modifiers, atomic commit failures, hotplug) | Black screen, frozen outputs | Test hotplug with MSI and TV early (M1); keep a fallback modeset path. |
| libpipewire FFI | Unsafe code, one more C dependency; struct layouts and SPA ids copied from the 1.6 headers | Isolated in `crates/pipewire` (about 300 lines); checked with a test source read by GStreamer; reconsider a native implementation later. |
| Ported code inherits topbar debt: hand-written JSON/text parsers, compiled-in Spotify credentials, hard-coded machine paths (`BAT0`, `amdgpu_bl1`, `~/7Scripts`), a second D-Bus client in `crates/bar/src/dbus.rs` | Fragility, secrets in the binary, duplicated code | The bar's D-Bus client lost its monitor and notification code in M5 but still serves UPower, BlueZ and MPRIS; port those widgets to `crates/dbus`; move secrets out of the binary. |
| Some current behaviour depends on Hyprland specifics (socket2 consumers, `hyprctl` calls in helper scripts) | Regressions after switch-over | `dawn` inventoried in M4 (monitor-manager, blk, lid tools ported) and the bar helpers absorbed; `cast` still records with `wf-recorder` and makes its virtual output with `hyprctl`. |
| `cast` (in `cli/`) captures with `wf-recorder` and makes its virtual output through `hyprctl` | Miracast to the TV works only from a Hyprland session | Feed the WFD pump from davide-wm's own capture (the PipeWire stream behind the ScreenCast portal) and create the headless output through the IPC socket; until then cast from Hyprland. |
| Live upgrade restores a wrong or partial state | Clients misbehave or disconnect after an upgrade | Versioned blob, `persist_struct!` forces every field to be handled, automatic fallback to `davide-wm-prev-<pid>`. The DRM path worked on its first real use (2026-11-05). Still missing: round-trip tests on a headless backend. |
| One huge project, always built together | Long builds, harder refactors | Cargo workspace (ADR-015), clear crate boundaries, live upgrade makes deploying cheap. |
| Remaining simplifications | Visual glitches with some clients | X windows on hidden workspaces keep their X position (harmless: input follows wl_pointer), no INCR towards X clients. Subsurfaces are always desynchronised, popups have no grabs and resize only by shrinking, full redraw every frame (no damage tracking, cursor drawn by the GPU with the scene), buffer scale 1 only, drag and drop between Wayland clients only (not with X clients), floating windows cannot be moved or resized with the mouse, fullscreen requests before the first commit are ignored. |
| Apps: no cursor shapes; thumbnails scaled with nearest neighbour | the default arrow everywhere; jagged small photo icons | cursor-shape-v1 in the compositor; box filter when shrinking |
| tg: `grammers` keeps no local state | each start lists the chats and loads histories again; what happened while the process was gone shows only through the list | a cache in `~/.cache/davide-apps/tg` (list, last pages, peers, update state) |
| tg: session and api_hash in plain files (0600), not the keyring | anyone reading `~/.local/share/davide-apps/tg/session` has the Telegram account | move them to our Secret Service (ADR-052); Telegram's "active sessions" can end it |
| tg: Telegram's API terms require third-party clients to show sponsored messages in channels | the account's API access | `channels.getSponsoredMessages` when a channel opens, drawn plainly as such |
| tg: nothing starts it at login | notifications only after tg was opened once in the session | start `davide-tg` hidden with the session if wanted |
| Open questions | Plan may change | Whether to keep layer-shell for any external client. |

---

### 11.1 Test log on the TTY (daily use since 2026-11-05)

| # | What | Result |
|---|------|--------|
| – | Lock screen with the right password, `pkexec` through the polkit agent, notification popups (several at once), volume/brightness keys with the indicator, Main+Shift+arrow moves, clipboard history with the imported entries, live upgrade | works |
| 1–3 | Print: region, window, whole output; the image pastes | works |
| 4 | X11 app (`GDK_BACKEND=x11 zenity`) | works |
| 5 | Floating dialog (Thunar's "Create New Folder") | works |
| 6 | Drag and drop between two Thunar windows | works |
| 7 | Screen sharing from Chromium / Meet through the portal | to test |
| 8 | CPU widget: next level and notification | works |
| 9 | Timer widget: countdown and notification at the end (a critical one, it stays) | works |
| 10 | Network widget and Main+W: Wi-Fi list | works |
| 11 | Backlight widget | works |
| 12 | Screensaver widget: the cycle works; the screen actually blanking (laptop and external monitors) | works (MSI blanked after a minute, 2026-11-07) |
| 13 | blk widget | works |
| 14 | Lid widget | works |
| 15 | Closing the lid without the inhibitor: suspend, locked on resume | to test |
| 16 | MSI monitor alone, panel back when unplugged | to test |
| 17 | Other external monitor mirroring the panel | to test |
| 18 | New Wi-Fi network: password asked by the secret agent | to test |
| 19 | Bluetooth headphone battery in the bar | to test |
| 21 | Power menu (Main+Shift+P): every entry | to test |
| 22 | Media keys with Spotify or a browser | to test |
| 23 | Audio outputs (Main+A): switching between speakers and headphones | to test |
| 24 | Bluetooth widget: list, connect/disconnect, adapter on/off | to test |
| 25 | Calendar under the clock | to test |
| 26 | Battery warnings at 15 % and 5 % | to test when it happens |
| 27 | Night light: `davide-wm msg night on`, then `off`; automatic at 20:00 | to test |
| 28 | Hardware cursor and partial redraws: no trails, no stale areas, cursor on top of everything; CPU at idle and while moving the pointer | to test |
| 29 | Do not disturb from the bell | to test |
| 30 | Launcher: `=10 km in mi`, `>cmd` (built-in terminal, a shell after it), an app with `Terminal=true` (htop), `:pizza`, `/name` | to test |
| 31 | Battery menu: numbers, charge limit on/off, CPU automatic and by hand | to test |
| 32 | Three-finger swipe | to test |
| 33 | Mixer: every control, with an app playing and a headset | to test |
| 34 | Caps Lock toggles the bar; Caps Lock no longer locks capitals | to test |
| 35 | Samsung keyboard: the keys left of 1 and left of Z swapped as with keyd | to test |
| 36 | Fintie keyboard: switching it off while a key is held leaves no stuck repeat | to test |
| 38 | Terminals, Thunar, Telegram: no stale or half-updated areas after typing, scrolling and resizing (partial uploads) | to test |
| 39 | Clipboard picker: an old image pasted from the history | to test |
| 40 | Back to a workspace left with an animating window (Claude spinner, video): it resumes at once | to test |
| 41 | Terminal: Main+T opens it with the shell; typing, Enter, Ctrl+C, arrows, Tab completion | to test |
| 42 | Terminal: Claude Code runs and redraws cleanly (spinner, input box, colours, resize) | to test |
| 43 | Terminal: nvim, htop, less (alternate screen, mouse in nvim, wheel in less) | to test |
| 44 | Terminal: scrollback with the wheel and Shift+PageUp/PageDown; selection by drag, double and triple click; Ctrl+Shift+C/V, middle click | to test |
| 45 | Terminal: Ctrl+Shift+N opens another in the same directory; closing with Main+Q and with `exit` | to test |
| 46 | Terminal: a live upgrade (Super+Shift+C) with terminals open keeps them, their screens and their shells | to test |
| 47 | Terminal: memory with 10 windows open against foot's (`tools/measure.py`, `davide-wm msg debug`) | to test |
| 48 | MSI: black after 1 minute idle, powered down at 10 minutes; any key brings it back (also with 5m → 30 min, 30m → 45 min) | to test |
| 49 | Main+F opens a davide-apps file manager window on the focused terminal's folder (home elsewhere); a second Main+F opens another window in the same process | to test |
| 50 | Files dragged onto a terminal (from davide-apps or Chromium's downloads) type their quoted paths | to test |
| 51 | Live upgrade from the build with the built-in file manager: its windows close, the rest stays | to test |
| 52 | No `xdg-desktop-portal-gtk`, `at-spi*` or `gvfsd*` processes after a day of use; Chromium still dark; a video in Chromium keeps the screen on; Chromium file upload still opens davide-apps | to test |
| 53 | No `dconf-service` after a day of use; GTK apps (Foliate, Evince) still dark and remember their window state | to test |
| 54 | After a reboot the keyring prompt appears at start; Chromium keeps its logins and cookies, `gh auth status` works; no `gnome-keyring-daemon` process; a live upgrade does not ask again | to test |
| 55 | No `xdg-desktop-portal*`/`xdg-document-portal`/`xdg-permission-store` processes; Chromium: screen sharing (screen and window, "remember"), file upload (davide-apps chooser), dark theme; Telegram file picker; LocalSend native sends and receives | to test |
| 56 | Apps as separate processes: Main+F opens `davide-files` (a second Main+F opens a window in the same process, `pgrep -c davide-files` stays 1, gone 30 s after the last window); Chromium upload and "save as" start `davide-chooser`; "show in folder" opens `davide-files` with the file selected; "Telegram Beta" starts `davide-tg`, a second start opens no other | to test |
| 57 | File manager (from davide-apps, its tests 1–10): navigation and filter, opening and "Apri con…", copy/cut/paste also with other programs, rename/new folder/trash/restore, icon zoom, drag and drop (Chromium, folders, terminal), USB mount and eject, key repeat, "Terminale qui" | to test |
| 58 | tg (from davide-apps, its tests 11–15; audio and files added 2026-12-13): the paperclip opens the session's file chooser (several files, each one message, the composer's text the first one's caption, the reply pending too; pictures up to 10 MB as photos), dropping files on the window or pasting files copied in `davide-files` or an image does the same; voice messages play and pause with the button or Space, the waveform seeks, the next voice message follows, an MP3 plays and a FLAC opens its application; the round button beside the composer is a microphone when it is empty (Ctrl+R too) and a plane with text; recording shows the time and level, Enter or the plane sends, Esc or the cross drops it, the message arrives as a voice message in the other clients; profile pictures in the list, the header and a group's messages; login steps; folders tabs and archive; no chat open at start, Esc closes the chat then the folder; sending, reply/edit/forward/delete/copy; search; pictures and links; the right button's menu; Ctrl+W keeps the connection and notifies, the click opens the chat; Ctrl+Q ends it | to test |
| 37 | X11 app after a while without X apps: starts within a second; Xwayland gone a couple of minutes after closing it | to test |
| 20 | `tools/measure.py davide-wm 60` against Hyprland's ~352 MiB PSS and ~5 % CPU (13 processes, measured 2026-11-05 while in use) | 2 processes, ~235 MiB PSS, ~5.6 % CPU while in use; to repeat at idle |

### 11.2 Backlog

| Item | Kind | Notes |
|------|------|-------|
| tg phases | feature | From davide-apps: 3. cache, sponsored messages, chats beyond 200; 4. save received files through the chooser (sending is done, 2026-12-13); 5. forum topics, reactions, pinned messages, members; 6. sending stickers and GIFs, playing video inline, animated stickers (ADR-056; voice done 2026-12-13, static stickers, previews and the emoji panel 2026-12-14). Not done, and why: calls, video calls and screen sharing in calls (Telegram's call protocol is `tgcalls`, a large C++ library on top of WebRTC, which this machine does not have and which does not fit a 5 MB app; they would be a library loaded with `dlopen` only during a call, ADR-056, and PipeWire for the screen). |
| Mail client | feature, on hold | Its own app in `crates/apps` (plan kept from davide-apps). |
| Screenshot folder | decision | `config::SCREENSHOT_DIR` is `~/Screenshots`; to be moved, folder not chosen yet. |
| Smaller screenshots | improvement | Fixed-Huffman deflate makes a photo-heavy full screen about 10 MB (a good encoder: about 3 MB): add dynamic Huffman blocks and a PNG row filter. |
| Move and resize floating windows with Main+drag | feature, deferred | |
| `cast` (Miracast) | migration | Take frames from `davide-wm msg cast` instead of `wf-recorder`; its virtual output needs a headless output with its own workspaces. |
| Spotify credentials in the binary | debt | Move them out (file under `$XDG_CONFIG_HOME`). |
| Second D-Bus client in the bar | debt | UPower, BlueZ and MPRIS widgets to port to `crates/dbus`. |
| X11 gaps | debt | Drag and drop with X clients; Wayland selections over 256 KiB towards X clients (INCR). |
| Archive the absorbed tools | switch-over | Uninstalled 2026-11-05: Hyprland, xdg-desktop-portal-hyprland/-wlr, awww, cliphist, wofi, grim, slurp, swappy, nm-applet, nmgui, pavucontrol, blueman, keyd, ydotool, with their user services and configs. Left on disk, unused: `topbar`, `super`, `monitor-manager`, `blk`, `brightness`, `light`, `lid-*`, `bt-headphones-battery`, `cpu-*` in `~/7Scripts`, `nwg-notifications`, `fintie-unstick.sh`; to archive in their repositories. wf-recorder stays for `cast`. |

## 12. Glossary
*Domain and technical terms specific to the project. Removes ambiguity for everyone (the AI included).*

| Term | Definition |
|------|------------|
| Compositor | The Wayland display server: owns outputs and input, composites client buffers, implements protocols. davide-wm is compositor and window manager in one. |
| DRM/KMS | Linux kernel display API: modesetting (KMS) and buffer scanout; atomic commits change a whole output state at once. |
| GBM | Mesa's buffer allocator for scanout-capable buffers. |
| dmabuf | Kernel handle to a GPU buffer, shared between clients and the compositor without copies. |
| Direct scanout | Showing a client buffer on a display plane without compositing it. |
| Dwindle | Binary-split tiling: each new window splits the focused area in two, alternating direction. |
| XWM | X11 window manager run by the compositor to manage windows created through Xwayland. |
| Portal backend | Implementation of `org.freedesktop.impl.portal.*` that the xdg-desktop-portal frontend forwards requests to. |
| blk | Black-screen feature from `dawn`: blanks outputs instead of locking. |
| dawn | The owner's former repository of desktop helper crates (monitor-manager, blk, lid-action, cast, ...); its standalone commands moved to `cli/` on 2026-12-12 (ADR-057). |
| Tap-Super | Pressing and releasing Super with no other key in between; opens the launcher. |
| Nested backend | Running davide-wm as a window inside another Wayland compositor for development. |

---

*Template based on [arc42](https://arc42.org) — adapted to Markdown. Original: `lancini.net/README`.*
