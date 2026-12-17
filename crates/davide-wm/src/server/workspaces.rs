//! Workspaces, window placement and the window-management actions.

use std::time::Duration;

use wm::{Direction, FsMode, WsId};

use super::*;

/// The client of the keys that hold the places of windows still to come back.
pub const SLOT_CLIENT: ClientId = ClientId::MAX;

/// How long a place waits for its app.
const SLOT_WAIT: Duration = Duration::from_secs(20);

/// A window an app had before a live upgrade. Its place in the layout stays
/// under the key `slot` (no surface) until the app opens a window for it.
pub struct Reopen {
    pub slot: SKey,
    pub kind: crate::apps::Kind,
    pub state: String,
    pub focus: bool,
    /// The app asked to open it.
    pub client: Option<ClientId>,
    /// The toplevel that took the place, until it maps.
    pub new: Option<SKey>,
    pub since: Instant,
}

/// An app window to keep the place of: its key, app, state, whether it had the focus.
pub type AppWindow = (SKey, crate::apps::Kind, String, bool);

impl State {
    /// Keeps the places of the app windows listed, whose clients are about to go.
    pub fn keep_places(&mut self, wins: Vec<AppWindow>) {
        let mut next = wins.iter().filter(|w| w.0.client == SLOT_CLIENT).map(|w| w.0.id + 1).max().unwrap_or(0);
        for (key, kind, state, focus) in wins {
            let slot = if key.client == SLOT_CLIENT {
                key
            } else {
                let Some(ws_id) = self.window_ws.remove(&key) else { continue };
                let slot = SKey { client: SLOT_CLIENT, id: next };
                next += 1;
                if let Some(ws) = self.workspaces.get_mut(&ws_id) {
                    ws.rename(key, slot);
                }
                self.window_ws.insert(slot, ws_id);
                self.urgent.remove(&key);
                if self.focus == Some(key) {
                    self.focus = None;
                }
                slot
            };
            self.restoring.push(Reopen { slot, kind, state, focus, client: None, new: None, since: Instant::now() });
        }
    }

    /// Gives up the places no app came for.
    pub fn expire_places(&mut self) {
        let stale: Vec<SKey> = self.restoring.iter().filter(|r| r.new.is_none() && r.since.elapsed() > SLOT_WAIT).map(|r| r.slot).collect();
        for slot in stale {
            self.drop_place(slot);
        }
    }

    pub fn drop_place(&mut self, slot: SKey) {
        self.restoring.retain(|r| r.slot != slot);
        let ws_id = self.window_ws.get(&slot).copied();
        remove_window(self, slot);
        if self.focus.is_none() && ws_id == Some(focused_ws(self)) {
            refocus(self);
        }
    }
}

/// The toplevel of an app brought back takes the place its window had.
fn claim_place(s: &mut State, key: SKey) -> bool {
    let Some(i) = s.restoring.iter().position(|r| r.client == Some(key.client) && r.new.is_none()) else { return false };
    let slot = s.restoring[i].slot;
    let Some(ws_id) = s.window_ws.remove(&slot) else {
        s.restoring.remove(i);
        return false;
    };
    if let Some(ws) = s.workspaces.get_mut(&ws_id) {
        ws.rename(slot, key);
    }
    s.window_ws.insert(key, ws_id);
    s.restoring[i].new = Some(key);
    s.relayout();
    true
}

/// A window that took a place maps: whether it had the focus before.
pub fn place_mapped(s: &mut State, key: SKey) -> Option<bool> {
    let i = s.restoring.iter().position(|r| r.new == Some(key))?;
    let r = s.restoring.remove(i);
    Some(r.focus && s.focus.is_none() && s.window_ws.get(&key) == Some(&focused_ws(s)))
}

/// The workspace that receives new windows and keyboard actions.
pub fn focused_ws(s: &State) -> WsId {
    if s.special_shown {
        WsId::Special
    } else {
        s.active
    }
}

/// Tiles a new toplevel on the focused workspace (at its first commit).
pub fn add_window(s: &mut State, key: SKey) {
    if claim_place(s, key) {
        return;
    }
    let ws_id = focused_ws(s);
    // Split the window under the pointer, else the focused one.
    let hovered = s.pointer.focus.and_then(|k| seat::toplevel_of(s, k));
    let target = hovered.or(s.focus).filter(|f| s.window_ws.get(f) == Some(&ws_id));
    let fullscreen = s.rule(key).is_some_and(|r| r.fullscreen);
    let float = s.wants_float(key);
    let ws = s.workspaces.entry(ws_id).or_default();
    if float {
        ws.floating.push((key, Rect::default()));
    } else {
        ws.tiling.insert(key, target);
    }
    if fullscreen {
        ws.fullscreen = Some((key, FsMode::Fullscreen));
    }
    s.window_ws.insert(key, ws_id);
    s.relayout();
}

pub fn remove_window(s: &mut State, key: SKey) {
    let Some(ws_id) = s.window_ws.remove(&key) else { return };
    if let Some(ws) = s.workspaces.get_mut(&ws_id) {
        ws.remove(key);
    }
    s.urgent.remove(&key);
    if s.focus == Some(key) {
        // The client must see the leave: foot keeps repeating a held key
        // for a window that no longer exists otherwise, and crashes.
        seat::set_focus(s, None);
        refocus(s);
    }
    s.relayout();
}

/// Gives the focus to the best window of the focused workspace.
pub fn refocus(s: &mut State) {
    let ws_id = focused_ws(s);
    let next = s.workspaces.get(&ws_id).and_then(|ws| {
        let real = |k: &SKey| k.client != SLOT_CLIENT;
        ws.fullscreen.map(|(k, _)| k).filter(real).or(ws.focus.filter(|f| ws.contains(*f)).filter(real)).or(ws.floating.last().map(|(k, _)| *k).filter(real)).or(ws.tiling.windows().into_iter().rev().find(real))
    });
    seat::set_focus(s, next);
}

pub fn switch(s: &mut State, target: WsId) {
    if target == WsId::Special {
        toggle_special(s);
        return;
    }
    s.special_shown = false;
    if s.active != target {
        s.active = target;
        s.workspaces.entry(target).or_default();
    }
    s.urgent_ws.remove(&target);
    s.relayout();
    refocus(s);
}

pub fn toggle_special(s: &mut State) {
    s.special_shown = !s.special_shown;
    s.relayout();
    refocus(s);
}

/// Moves the focused window to another workspace and follows it.
pub fn move_to(s: &mut State, target: WsId) {
    let Some(key) = s.focus else { return };
    let Some(&from) = s.window_ws.get(&key) else { return };
    if from == target {
        return;
    }
    let float = s.workspaces.get(&from).and_then(|ws| ws.floating.iter().find(|(k, _)| *k == key)).map(|(_, r)| *r);
    if let Some(ws) = s.workspaces.get_mut(&from) {
        ws.remove(key);
    }
    let ws = s.workspaces.entry(target).or_default();
    let split = ws.focus;
    match float {
        Some(r) => ws.floating.push((key, r)),
        None => ws.tiling.insert(key, split),
    }
    ws.focus = Some(key);
    s.window_ws.insert(key, target);
    if target == WsId::Special {
        s.special_shown = true;
    } else {
        s.special_shown = false;
        s.active = target;
    }
    s.relayout();
    seat::set_focus(s, Some(key));
}

pub fn focus_dir(s: &mut State, dir: Direction) {
    if let Some(next) = s.focus.and_then(|f| wm::neighbor(&visible_tiles(s), f, dir)) {
        seat::set_focus(s, Some(next));
        seat::warp_to(s, next);
    }
}

/// Moves the focused window next to its neighbour in `dir` (it splits that
/// neighbour's place, like Hyprland's dwindle), and the pointer with it.
pub fn move_dir(s: &mut State, dir: Direction) {
    let Some(key) = s.focus else { return };
    let Some(other) = wm::neighbor(&visible_tiles(s), key, dir) else { return };
    let Some(ws_id) = s.window_ws.get(&key).copied() else { return };
    if let Some(ws) = s.workspaces.get_mut(&ws_id) {
        if ws.tiling.contains(key) && ws.tiling.contains(other) {
            ws.tiling.move_next_to(key, other, dir);
        }
    }
    s.relayout();
    seat::warp_to(s, key);
}

/// Tiles of the focused workspace only (the special one hides the rest).
fn visible_tiles(s: &State) -> Vec<(SKey, Rect)> {
    let tiles = if s.special_shown { &s.layout[s.special_start..] } else { &s.layout[..] };
    tiles.iter().filter(|(k, _)| k.client != SLOT_CLIENT).copied().collect()
}

pub fn toggle_maximize(s: &mut State) {
    let Some(key) = s.focus else { return };
    let mode = if s.fs_mode(key).is_some() { None } else { Some(FsMode::Maximized) };
    set_fullscreen(s, key, mode);
}

pub fn set_fullscreen(s: &mut State, key: SKey, mode: Option<FsMode>) {
    let Some(ws_id) = s.window_ws.get(&key).copied() else { return };
    let Some(ws) = s.workspaces.get_mut(&ws_id) else { return };
    match mode {
        Some(m) => ws.fullscreen = Some((key, m)),
        None if ws.fullscreen.is_some_and(|(k, _)| k == key) => ws.fullscreen = None,
        None => {}
    }
    s.relayout();
}

pub fn mark_urgent(s: &mut State, key: SKey) {
    if s.focus != Some(key) && s.window_ws.contains_key(&key) {
        s.urgent.insert(key);
        s.needs_redraw = true;
    }
}
