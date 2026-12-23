//! mail's view, laid out as tg's and wa's (`chatui` holds the metrics they
//! share, so windows one under the other line up): the folders' rail, the
//! message list with its search, and the chosen message, or the editor to
//! write one.

use ::mail::Need;

use super::{Compose, Entry, Mail, Mode, Show};
use crate::canvas::{corner, Canvas, Color};
use crate::chatui::*;
use crate::glyphs::Glyphs;
use crate::textedit::{cells, wrap};
use crate::theme;

pub const SKIN: Skin = MAIL;

pub const REPLY: char = '\u{f112}';
pub const REPLY_ALL: char = '\u{f122}';
pub const FORWARD: char = '\u{f064}';
pub const STAR: char = '\u{f005}';
pub const STAR_O: char = '\u{f006}';
pub const ARCHIVE: char = '\u{f187}';
pub const TRASH: char = '\u{f1f8}';
pub const WARN: char = '\u{f071}';

/// The list's filters.
pub const CHIPS: [&str; 3] = ["Tutte", "Non lette", "Stella"];

/// Rows of attachments listed above the text, at most.
const ATTACH_ROWS: usize = 4;

pub struct Layout {
    pub rail: Rect,
    /// Every rail entry: its index in `Mail::rail()` and where (the scroll
    /// offset applied; those outside `rail_clip` are not drawn).
    pub rail_items: Vec<(usize, Rect)>,
    /// Where the rail's entries show, and the height of all of them.
    pub rail_clip: Rect,
    pub rail_total: i32,
    /// The account heading held at the top while its folders pass under it.
    pub rail_pin: Option<(usize, Rect)>,
    /// The rail's scrollbar thumb, if it scrolls, and the list's.
    pub rail_bar: Option<Rect>,
    pub list_bar: Option<Rect>,
    /// The height of all the list's rows.
    pub list_total: i32,
    pub compose: Rect,
    pub filter: Rect,
    pub chips: [Rect; 3],
    pub list: Rect,
    pub entry_h: i32,
    pub header: Rect,
    /// Reply, reply all, forward, star, archive, trash.
    pub buttons: [Rect; 6],
    /// The pane is too narrow for the buttons beside the subject: they have a row of their own.
    pub narrow: bool,
    pub attach: Vec<Rect>,
    pub body: Rect,
    /// The editor's fields: To, Cc, Subject, body (the first one also holds a password).
    pub fields: [Rect; 4],
    pub suggest: Vec<Rect>,
    pub send: Rect,
    pub draft: Rect,
    pub cancel: Rect,
    /// The sign-in's "button".
    pub link: Rect,
}

pub fn rail_height(e: &Entry, ch: i32) -> i32 {
    match e {
        Entry::Account(_) => ch + 10,
        Entry::Folder(..) => ch + 12,
    }
}

fn rail_width(app: &Mail, cw: i32) -> i32 {
    let mut longest = 8;
    for (a, acc) in app.accounts.iter().enumerate() {
        longest = longest.max(cells(&acc.address) as i32 + 2);
        for f in app.folders.get(a).into_iter().flatten() {
            longest = longest.max(cells(&f.title()) as i32 + 4);
        }
    }
    (longest + 5).clamp(RAIL_COLS * K, 24 * K) * cw
}

pub fn layout(app: &Mail, (w, h): (i32, i32), (cw, ch): (i32, i32)) -> Layout {
    let rw = rail_width(app, cw);
    let lw = (40 * K * cw).min((w - rw) * 2 / 5).max(14 * K * cw);
    let list_x = rw;
    let icon = ch + 14;
    let compose = (PAD, h - PAD - (ch + 14), rw - 2 * PAD, ch + 14);
    let rail = app.rail();
    let rail_clip = (0, 0, rw - 1, compose.1 - PAD);
    let off = app.rail_scroll.pos().round() as i32;
    let mut rail_items = Vec::new();
    let (mut y, mut rail_total) = (PAD - off, PAD);
    for (k, e) in rail.iter().enumerate() {
        let hgt = rail_height(e, ch);
        rail_items.push((k, (4, y, rw - 8, hgt)));
        y += hgt + 4;
        rail_total += hgt + 4;
    }
    let rail_pin = rail_items.iter().find(|(_, r)| r.1 + r.3 > 0).and_then(|(k, _)| match rail[*k] {
        Entry::Folder(a, _) => rail_items.iter().find(|(j, r)| matches!(rail[*j], Entry::Account(x) if x == a) && r.1 < PAD).map(|(j, r)| (*j, (4, PAD, r.2, r.3))),
        _ => None,
    });
    let view = rail_clip.3;
    let rail_bar = (rail_total > view).then(|| {
        let th = (view * view / rail_total).max(12);
        (rw - 5, (view - th) * off.max(0) / (rail_total - view).max(1), 3, th)
    });
    let filter = search_rect(list_x, lw, ch);
    let cy = filter.1 + filter.3 + 6;
    let mut cx = list_x + PAD;
    let fits = |pad: i32| CHIPS.iter().map(|l| (cells(l) as i32 + pad) * cw + 4).sum::<i32>() <= lw - 2 * PAD;
    let pad = [2, 1, 0].into_iter().find(|p| fits(*p));
    let chips = CHIPS.map(|label| {
        let Some(pad) = pad else { return (0, 0, 0, 0) };
        let r = (cx, cy, (cells(label) as i32 + pad) * cw, ch + 6);
        cx += r.2 + 4;
        r
    });
    let list_y = cy + ch + 6 + PAD;
    // Under the list the status line has its row.
    let list_h = (h - list_y - (ch + 2 * PAD)).max(0);
    let (rx, rwid) = (list_x + lw + 1, w - list_x - lw - 1);
    let composing = matches!(app.mode, Mode::Compose(_));
    let room_rows = ((h - 6 * ch - 2 * PAD) / (ch + 8)).max(0) as usize;
    let attachments = app.shown.as_ref().map_or(0, |(_, s)| s.attachments.len()).min(ATTACH_ROWS).min(room_rows);
    let header_h = if composing { 2 * ch + 2 * PAD } else { 4 * ch + 2 * PAD + 12 };
    let header = (rx, 0, rwid, header_h);
    let mut buttons = [(0, 0, 0, 0); 6];
    let narrow = rwid - 2 * PAD - 6 * (icon + 6) < 14 * K * cw;
    for (k, b) in buttons.iter_mut().enumerate() {
        *b = if narrow { (rx + PAD + k as i32 * (ch + 4), PAD + 3 * ch + 8, ch + 8, ch + 8) } else { (rx + rwid - PAD - (6 - k as i32) * (icon + 6) + 6, PAD - 4, icon, icon) };
    }
    let attach: Vec<Rect> = (0..attachments as i32).map(|k| (rx + PAD, header_h + PAD + k * (ch + 8), rwid - 2 * PAD, ch + 6)).collect();
    let body_y = header_h + PAD + if attachments > 0 { attachments as i32 * (ch + 8) + PAD } else { 0 };
    let body = (rx + PAD, body_y, rwid - 2 * PAD, (h - body_y - PAD).max(0));
    // The editor.
    let label = 9 * K * cw;
    let mut fields = [(0, 0, 0, 0); 4];
    let mut fy = header_h + PAD + ch + 8;
    let fw = rwid - 2 * PAD - label;
    for f in fields.iter_mut().take(3) {
        *f = (rx + PAD + label, fy, fw, ch + 4);
        fy += ch + 4 + PAD;
    }
    let buttons_y = h - PAD - (ch + 12);
    let bw = 12 * K * cw;
    let body_h = (buttons_y - PAD - fy).max(ch + 4);
    fields[3] = (rx + PAD, fy, rwid - 2 * PAD, body_h);
    let send = (rx + PAD, buttons_y, bw, ch + 12);
    let draft = (send.0 + bw + PAD, buttons_y, bw + 2 * cw, ch + 12);
    let cancel = (draft.0 + draft.2 + PAD, buttons_y, bw, ch + 12);
    if matches!(app.mode, Mode::Password { .. }) {
        fields[0] = (rx + PAD, header_h + PAD, (rwid - 2 * PAD).min(50 * K * cw), ch + 4);
    }
    let suggest = match &app.mode {
        Mode::Compose(c) => (0..c.suggest.len() as i32).map(|k| (fields[c.field.min(2)].0, fields[c.field.min(2)].1 + ch + 6 + k * (ch + 6), fw.min(60 * cw), ch + 6)).collect(),
        _ => Vec::new(),
    };
    let link = (rx + PAD, header_h + PAD + 2 * ch, 30 * K * cw, ch + 12);
    let list_total = app.rows.len() as i32 * (2 * ch + 14);
    let list_bar = (list_total > list_h).then(|| {
        let th = (list_h * list_h / list_total).max(12);
        let off = app.list_scroll.pos().round() as i32;
        (list_x + lw - 4, list_y + (list_h - th) * off / (list_total - list_h).max(1), 3, th)
    });
    Layout { rail: (0, 0, rw, h), rail_items, rail_clip, rail_total, rail_pin, rail_bar, list_bar, list_total, compose, filter, chips, list: (list_x, list_y, lw, list_h), entry_h: 2 * ch + 14, header, buttons, narrow, attach, body, fields, suggest, send, draft, cancel, link }
}

fn person(key: &str) -> Color {
    let n = key.bytes().fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64));
    theme::PEOPLE[(n % theme::PEOPLE.len() as u64) as usize]
}

fn avatar(c: &mut Canvas, g: &mut Glyphs, name: &str, key: &str, (x, y, d): (i32, i32, i32)) {
    c.disc(x, y, d, None, person(key));
    let initial = name.chars().find(|ch| ch.is_alphanumeric()).map_or('#', |ch| ch.to_uppercase().next().unwrap_or(ch));
    let size = d * 11 / 20;
    if let Some(m) = g.icon(initial, size) {
        c.mask(x + (d - size) / 2, y + (d - size) / 2, &m, theme::BG);
    }
}

fn button(c: &mut Canvas, g: &mut Glyphs, (x, y, w, h): Rect, label: &str, filled: bool) {
    let (cw, ch) = g.cell;
    c.fill_round(x, y, w, h, RADIUS, corner::ALL, if filled { SKIN.accent } else { theme::FIELD });
    let tw = cells(label) as i32 * cw;
    g.draw_text(c, (x + (w - tw) / 2, y + (h - ch) / 2), label, cells(label), if filled { theme::BG } else { theme::FG }, filled);
}

fn round_button(c: &mut Canvas, g: &mut Glyphs, (x, y, d, _): Rect, icon: char, color: Color) {
    c.disc(x, y, d, None, theme::FIELD);
    glyph(c, g, icon, (x, y, d), d / 2, color);
}

/// What an account lacks, as the pane says it, and the symbol's colour
/// (orange: needs a login or password; red: needs the OAuth client).
fn need_text(n: Need) -> (&'static str, Option<Color>) {
    match n {
        Need::Ready => ("", None),
        Need::Password => ("serve la password", Some(theme::rgb(0xff9f43))),
        Need::SignIn => ("serve l'accesso", Some(theme::rgb(0xff9f43))),
        Need::Client => ("serve il client OAuth", Some(theme::ERROR)),
    }
}

fn long_date(t: i64) -> String {
    let (y, mo, d, h, mi) = local(t);
    format!("{d} {} {y}, {h:02}:{mi:02}", MONTHS[(mo as usize).clamp(1, 12) - 1])
}

fn size_of(n: usize) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1048575 => format!("{} KB", n / 1024),
        _ => format!("{:.1} MB", n as f64 / 1048576.0),
    }
}

fn rail_entry(c: &mut Canvas, g: &mut Glyphs, app: &Mail, e: Entry, r: Rect) {
    let (cw, ch) = g.cell;
    match e {
        Entry::Account(a) => {
            let acc = &app.accounts[a];
            let (_, warn) = need_text(app.need(a));
            let room = ((r.2 - if warn.is_some() { ch } else { 0 }) / cw).max(1) as usize;
            g.draw_text(c, (r.0 + cw / 2 + 2, r.1 + 5), &acc.address, room, SKIN.accent, true);
            if let Some(color) = warn {
                glyph(c, g, WARN, (r.0 + r.2 - ch - 2, r.1 + 4, ch), ch * 3 / 4, color);
            }
        }
        Entry::Folder(a, f) => {
            let folder = &app.folders[a][f];
            let here = a == app.account && folder.name == app.folder;
            if here {
                c.fill_round(r.0, r.1, r.2, r.3, RADIUS, corner::ALL, SKIN.selected);
            }
            let badge = if folder.unread > 0 { folder.unread.to_string() } else { String::new() };
            let bw = if badge.is_empty() { 0 } else { (cells(&badge) as i32 + 1) * cw };
            let room = ((r.2 - bw) / cw - 1).max(1) as usize;
            let ty = r.1 + (r.3 - ch) / 2;
            g.draw_text(c, (r.0 + cw / 2 + 2 + cw, ty), &folder.title(), room.saturating_sub(1), if here { theme::FG } else { theme::DIM }, here || folder.unread > 0);
            if bw > 0 {
                let bx = r.0 + r.2 - bw - 4;
                let (fill, ink) = if here { (theme::FG, theme::BG) } else { (theme::LINE, theme::FG) };
                c.fill_round(bx, ty + 2, bw, ch - 4, (ch - 4) / 2, corner::ALL, fill);
                g.draw_text(c, (bx + cw / 2, ty + 1), &badge, usize::MAX, ink, true);
            }
        }
    }
}

fn entry(c: &mut Canvas, g: &mut Glyphs, app: &Mail, row: &::mail::model::Row, (x, y, w, h): Rect, now: i64) {
    let (cw, ch) = g.cell;
    let m = &app.headers[row.at];
    let outgoing = matches!(app.current_folder().map(|f| f.role), Some(::mail::Role::Sent | ::mail::Role::Drafts));
    let who = if outgoing { m.recipient() } else { m.sender() };
    let indent = if row.depth > 0 { 2 * cw } else { 0 };
    let av = h - 14;
    let ax = x + PAD + indent;
    avatar(c, g, &who, &m.from, (ax, y + 7, av));
    let tx = ax + av + PAD;
    let date = short_date(m.date, now);
    let dw = cells(&date) as i32 * cw;
    let cols = ((x + w - PAD - tx) / cw).max(1) as usize;
    let ink = if m.unread() { theme::FG } else { theme::DIM };
    g.draw_text(c, (tx, y + 7), &who, cols.saturating_sub(cells(&date) + 1), ink, m.unread());
    g.draw_text(c, (x + w - PAD - dw, y + 7), &date, cells(&date), if m.unread() { SKIN.accent } else { theme::DIM }, false);
    let mut marks = 0usize;
    if m.flags.has(::mail::Flags::FLAGGED) {
        marks += 2;
        glyph(c, g, STAR, (x + w - PAD - 2 * cw + cw / 2 - ch / 2 + 2, y + ch + 7, ch), ch * 3 / 4, SKIN.accent);
    }
    if m.attach {
        glyph(c, g, CLIP, (x + w - PAD - (marks as i32 + 2) * cw + cw / 2 - ch / 2 + 2, y + ch + 7, ch), ch * 3 / 4, theme::DIM);
        marks += 2;
    }
    let subject = if row.count > 1 { format!("{}  ({})", m.subject, row.count) } else { m.subject.clone() };
    let subject = if subject.trim().is_empty() { "(senza oggetto)".to_string() } else { subject };
    g.draw_text(c, (tx, y + ch + 7), &subject, cols.saturating_sub(marks).max(1), if m.unread() { theme::FG } else { theme::DIM }, false);
}

pub fn draw(c: &mut Canvas, g: &mut Glyphs, app: &Mail, size: (i32, i32), focused: bool, now: i64) {
    let (w, h) = size;
    let (cw, ch) = g.cell;
    c.fill(0, 0, w, h, theme::BG);
    let l = layout(app, size, g.cell);
    c.fill(0, 0, l.rail.2, h, theme::RAIL);
    c.fill(l.list.0, 0, l.list.2, h, theme::PANEL);
    c.fill(l.rail.2 - 1, 0, 1, h, theme::LINE);
    c.fill(l.list.0 + l.list.2, 0, 1, h, theme::LINE);

    // The rail, clipped to its column; the heading of the account whose
    // folders are passing stays on top of them.
    let rail = app.rail();
    c.with_clip(l.rail_clip, |c| {
        for (k, r) in &l.rail_items {
            if r.1 + r.3 > 0 && r.1 < l.rail_clip.3 {
                rail_entry(c, g, app, rail[*k], *r);
            }
        }
        if let Some((k, r)) = l.rail_pin {
            c.fill(0, 0, l.rail_clip.2, r.1 + r.3 + 4, theme::RAIL);
            rail_entry(c, g, app, rail[k], r);
        }
    });
    if let Some((x, y, w, hh)) = l.rail_bar {
        c.fill_round(x, y, w, hh, 1, corner::ALL, theme::LINE);
    }
    if app.accounts.is_empty() {
        g.draw_text(c, (PAD, PAD), "nessun account", usize::MAX, theme::DIM, false);
    }
    button(c, g, l.compose, "Nuovo  Ctrl+N", true);

    // The list: search, chips, rows.
    let (state, scolor) = match &app.notice {
        Some((n, _)) => (n.clone(), if n.starts_with("Non ") || n.contains("non ") || n.contains("manca") || n.contains("rifiut") || n.contains("scadut") { theme::ERROR } else { SKIN.accent }),
        None if app.busy => ("sincronizzo…".to_string(), theme::DIM),
        None => (String::new(), theme::DIM),
    };
    let searching = matches!(app.mode, Mode::Browse);
    app.filter.draw_round_in(c, g, l.filter, focused && searching, "cerca", SKIN.accent);
    for (k, (label, which)) in CHIPS.iter().zip([Show::All, Show::Unread, Show::Starred]).enumerate() {
        let r = l.chips[k];
        if r.2 == 0 {
            continue;
        }
        let on = app.show == which;
        c.fill_round(r.0, r.1, r.2, r.3, r.3 / 2, corner::ALL, if on { SKIN.selected } else { theme::FIELD });
        let tw = cells(label) as i32 * cw;
        g.draw_text(c, (r.0 + (r.2 - tw) / 2, r.1 + 3), label, cells(label), if on { theme::FG } else { theme::DIM }, on);
    }
    if let Some((x, y, w, hh)) = l.list_bar {
        c.fill_round(x, y, w, hh, 1, corner::ALL, theme::LINE);
    }
    let off = app.list_scroll.pos().round() as i32;
    c.with_clip(l.list, |c| {
        let first = (off / l.entry_h) as usize;
        let last = ((off + l.list.3) / l.entry_h + 1) as usize;
        for (k, row) in app.rows.iter().enumerate().skip(first).take(last - first + 1) {
            let y = l.list.1 + k as i32 * l.entry_h - off;
            if app.sel == Some(app.headers[row.at].uid) {
                c.fill_round(l.list.0 + 4, y + 2, l.list.2 - 8, l.entry_h - 4, RADIUS, corner::ALL, SKIN.selected);
            }
            entry(c, g, app, row, (l.list.0, y, l.list.2, l.entry_h), now);
        }
    });
    if app.rows.is_empty() {
        let t = if app.accounts.is_empty() { "" } else if app.headers.is_empty() { if app.busy { "" } else { "nessun messaggio" } } else { "nessun risultato" };
        g.draw_text(c, (l.list.0 + PAD, l.list.1 + 4), t, usize::MAX, theme::DIM, false);
    }
    if !state.is_empty() {
        let room = ((l.list.2 - 2 * PAD) / cw).max(1) as usize;
        g.draw_text(c, (l.list.0 + PAD, h - ch - PAD), &state, room, scolor, false);
    }

    // The right side.
    let (hx, _, hw, hh) = l.header;
    c.fill(hx, hh - 1, hw, 1, theme::LINE);
    let hroom = ((hw - 2 * PAD) / cw).max(1) as usize;
    if let (Mode::Browse, (text, Some(color))) = (&app.mode, need_text(app.need(app.account))) {
        glyph(c, g, WARN, (hx + PAD, PAD - 2, ch + 4), ch * 3 / 4, color);
        g.draw_text(c, (hx + PAD + ch + 8, PAD), &format!("{}: {text}", app.accounts.get(app.account).map_or("", |a| a.address.as_str())), hroom.saturating_sub(4), theme::FG, true);
    }
    match &app.mode {
        Mode::Compose(comp) => return draw_compose(c, g, app, comp, &l, focused),
        Mode::Password { account, editor, wrong } => {
            let label = &app.accounts[*account].label;
            g.draw_text(c, (hx + PAD, PAD), &format!("Password di {label}"), hroom, theme::FG, true);
            g.draw_text(c, (hx + PAD, PAD + ch + 4), "Invio: accedi · Esc: annulla", hroom, theme::DIM, false);
            let (bx, _, _, _) = l.body;
            let by = l.fields[0].1 + l.fields[0].3 + 2 * PAD;
            let say = if *wrong { "Il server ha rifiutato la password. Scrivila di nuovo." } else { "Scrivi la password dell'account (per iCloud: una password specifica per le app). Resta nel portachiavi della sessione, mai in un file." };
            let mut y = by;
            for line in wrap(say, ((l.body.2 / cw) as usize).max(1)) {
                g.draw_text(c, (bx, y), &say[line.start..line.end], usize::MAX, if *wrong { theme::ERROR } else { theme::FG }, false);
                y += ch;
            }
            editor.draw_round_in(c, g, l.fields[0], focused, "password", SKIN.accent);
            return;
        }
        Mode::SignIn { account } => {
            let label = &app.accounts[*account].label;
            g.draw_text(c, (hx + PAD, PAD), &format!("Accedi a {label}"), hroom, theme::FG, true);
            g.draw_text(c, (hx + PAD, PAD + ch + 4), "Invio: apri l'accesso · Esc: chiudi", hroom, theme::DIM, false);
            let (bx, by, bw, _) = l.body;
            let say = "Serve l'accesso con il browser: premi Invio, l'indirizzo va negli appunti; incollalo in un browser, accedi e concedi l'accesso alla posta.";
            let mut y = by;
            for line in wrap(say, ((bw / cw) as usize).max(1)) {
                g.draw_text(c, (bx, y), &say[line.start..line.end], usize::MAX, theme::FG, false);
                y += ch;
            }
            button(c, g, l.link, "Accedi", true);
            return;
        }
        Mode::NoClient { account } => {
            let acc = &app.accounts[*account];
            g.draw_text(c, (hx + PAD, PAD), &format!("{}: serve il client OAuth{}", acc.label, if acc.gmail { ", oppure una password per app" } else { "" }), hroom, theme::FG, true);
            g.draw_text(c, (hx + PAD, PAD + ch + 4), "Esc: chiudi · Ctrl+Tab: un altro account", hroom, theme::DIM, false);
            let (bx, by, bw, _) = l.body;
            let cols = ((bw / cw) as usize).max(1);
            let mut texts = vec!["Per Gmail e Outlook l'accesso passa da un client OAuth che crei tu (Google Cloud, o Entra per Microsoft): non si può riusare quello di un altro programma. Scritto `client-id` (e per Google `client-secret`) nel blocco di questo account in ~/.config/davide-apps/mail, riapri la posta e premi Invio per accedere. I passi sono in docs/mail-to-test.md. Gli altri account non ne hanno bisogno: iCloud e i server normali chiedono solo la password."];
            if acc.gmail {
                texts.push("Per Gmail c'è una scorciatoia, senza creare nulla su Google Cloud: attiva la verifica in due passaggi sull'account Google, poi genera una password per app su myaccount.google.com/apppasswords. Aggiungi `auth: password` al blocco di questo account in ~/.config/davide-apps/mail, riapri la posta: ti chiederà quella password al posto dell'accesso col browser.");
            }
            let mut y = by;
            for say in texts {
                for line in wrap(say, cols) {
                    g.draw_text(c, (bx, y), &say[line.start..line.end], cols, theme::FG, false);
                    y += ch;
                }
                y += ch / 2;
            }
            return;
        }
        Mode::Auth(url) => {
            g.draw_text(c, (hx + PAD, PAD), "Accesso nel browser", hroom, theme::FG, true);
            g.draw_text(c, (hx + PAD, PAD + ch + 4), "Esc: chiudi", hroom, theme::DIM, false);
            let (bx, by, bw, _) = l.body;
            let cols = ((bw / cw) as usize).max(1);
            let mut y = by;
            for (text, color) in [("L'indirizzo è negli appunti: incollalo in un browser, accedi e concedi l'accesso. Poi torna qui: la posta si apre da sola.", theme::FG), (url.as_str(), theme::DIM)] {
                for line in wrap(text, cols) {
                    g.draw_text(c, (bx, y), &text[line.start..line.end], cols, color, false);
                    y += ch;
                }
                y += ch / 2;
            }
            return;
        }
        _ => {}
    }
    if app.accounts.is_empty() {
        let (bx, by, bw, _) = l.body;
        let cols = ((bw / cw) as usize).max(1);
        let text = "Nessun account. Scrivi ~/.config/davide-apps/mail, un blocco per account:\n\naccount: Personale\naddress: me@gmail.com\nname: Il Mio Nome\nprovider: gmail\nclient-id: ...\n\n(provider: gmail, outlook o icloud; vedi docs/mail-to-test.md)";
        let mut y = by;
        for line in wrap(text, cols) {
            g.draw_text(c, (bx, y), &text[line.start..line.end], cols, theme::DIM, false);
            y += ch;
        }
        return;
    }
    let Some(m) = app.current() else {
        let t = "Scegli un messaggio";
        let (rx, rw) = (l.body.0, l.body.2);
        g.draw_text(c, (rx + (rw - cells(t) as i32 * cw) / 2, l.body.1 + l.body.3 / 2), t, cells(t), theme::DIM, false);
        return;
    };
    let shown = app.shown.as_ref().filter(|(u, _)| *u == m.uid).map(|(_, s)| s);
    let subject = shown.map_or(&m.subject, |s| &s.subject);
    let subject = if subject.trim().is_empty() { "(senza oggetto)" } else { subject.as_str() };
    let troom = if l.narrow { hroom } else { ((l.buttons[0].0 - hx - 2 * PAD) / cw).max(1) as usize };
    g.draw_text(c, (hx + PAD, PAD), subject, troom, theme::FG, true);
    let from = shown.map_or(&m.from, |s| &s.from);
    let to = shown.map_or(&m.to, |s| &s.to);
    let cc = shown.map_or(&m.cc, |s| &s.cc);
    g.draw_text(c, (hx + PAD, PAD + ch + 4), &format!("Da: {from}"), troom, theme::DIM, false);
    let dest = if cc.is_empty() { format!("A: {to}") } else { format!("A: {to}  Cc: {cc}") };
    g.draw_text(c, (hx + PAD, PAD + 2 * ch + 8), &dest, hroom, theme::DIM, false);
    if !l.narrow {
        g.draw_text(c, (hx + PAD, PAD + 3 * ch + 12), &long_date(m.date), hroom, theme::DIM, false);
    }
    let starred = m.flags.has(::mail::Flags::FLAGGED);
    for (k, (icon, color)) in [(REPLY, theme::FG), (REPLY_ALL, theme::FG), (FORWARD, theme::FG), (if starred { STAR } else { STAR_O }, if starred { SKIN.accent } else { theme::FG }), (ARCHIVE, theme::FG), (TRASH, theme::ERROR)].into_iter().enumerate() {
        round_button(c, g, l.buttons[k], icon, color);
    }
    let Some(s) = shown else {
        let t = if app.busy { "scarico il messaggio…" } else { "…" };
        g.draw_text(c, (l.body.0, l.body.1), t, usize::MAX, theme::DIM, false);
        return;
    };
    for (k, r) in l.attach.iter().enumerate() {
        let (name, kind, n) = &s.attachments[k];
        c.fill_round(r.0, r.1, r.2, r.3, 8, corner::ALL, theme::FIELD);
        glyph(c, g, CLIP, (r.0 + 4, r.1, r.3), ch * 3 / 4, SKIN.accent);
        let _ = kind;
        let label = format!("{name}  ·  {}  ·  Alt+{}", size_of(*n), k + 1);
        g.draw_text(c, (r.0 + r.3 + 4, r.1 + 3), &label, ((r.2 - r.3 - 8) / cw).max(1) as usize, theme::FG, false);
    }
    if s.attachments.len() > l.attach.len() {
        let t = format!("… e altri {} allegati", s.attachments.len() - l.attach.len());
        g.draw_text(c, (l.body.0, l.body.1 - ch - 2), &t, usize::MAX, theme::DIM, false);
    }
    let (bx, by, bw, bh) = l.body;
    if bh < ch {
        return;
    }
    let cols = ((bw / cw) as usize).max(1);
    let text = if s.text.trim().is_empty() { "(nessun testo)" } else { s.text.as_str() };
    let lines = wrap(text, cols);
    let total = lines.len() as i32 * ch;
    let off = app.body_scroll.pos().round() as i32;
    c.with_clip((bx, by, bw, bh), |c| {
        let first = (off / ch) as usize;
        for (k, line) in lines.iter().enumerate().skip(first).take((bh / ch + 2) as usize) {
            let t = &text[line.start..line.end];
            let color = if t.starts_with('>') { theme::DIM } else { theme::FG };
            g.draw_text(c, (bx, by + k as i32 * ch - off), t, usize::MAX, color, false);
        }
    });
    if total > bh {
        let (tx, tw) = (bx + bw + PAD / 2, 3);
        let th = (bh * bh / total).max(16);
        let ty = by + (bh - th) * off / (total - bh).max(1);
        c.fill_round(tx, ty, tw, th, 1, corner::ALL, theme::LINE);
    }
    if s.from_html {
        g.draw_text(c, (l.header.0 + l.header.2 - PAD - 14 * cw, h - ch - PAD), "da HTML, come testo", 18, theme::DIM, false);
    }
    if let Mode::Confirm = app.mode {
        let r = (bx, by + bh / 3, bw.min(60 * K * cw), 3 * ch + 24 + ch + 12);
        c.fill_round(r.0 - 8, r.1 - 8, r.2 + 16, r.3 + 16, RADIUS, corner::ALL, theme::PILL);
        g.draw_text(c, (r.0, r.1), "Eliminare il messaggio per sempre?", usize::MAX, theme::FG, true);
        g.draw_text(c, (r.0, r.1 + ch + 4), "Sta nel cestino: non si può recuperare.", usize::MAX, theme::DIM, false);
        button(c, g, (l.send.0, r.1 + 2 * ch + 20, l.send.2, l.send.3), "Elimina", true);
        button(c, g, (l.cancel.0 - l.draft.2 - PAD, r.1 + 2 * ch + 20, l.cancel.2, l.cancel.3), "Annulla", false);
    }
}

fn draw_compose(c: &mut Canvas, g: &mut Glyphs, app: &Mail, comp: &Compose, l: &Layout, focused: bool) {
    let (cw, ch) = g.cell;
    let (hx, _, hw, _) = l.header;
    let hroom = ((hw - 2 * PAD) / cw).max(1) as usize;
    let title = if comp.resume.is_some() { "Bozza" } else if comp.in_reply_to.is_empty() { "Nuovo messaggio" } else { "Risposta" };
    g.draw_text(c, (hx + PAD, PAD), title, hroom, theme::FG, true);
    let hint = if comp.sending { "invio in corso…".to_string() } else { "Ctrl+Invio: invia · Ctrl+S: bozza".to_string() };
    g.draw_text(c, (hx + PAD, PAD + ch + 4), &hint, hroom, theme::DIM, false);
    let from = app.accounts.get(comp.account).map_or(String::new(), |a| format!("{} <{}>", a.label, a.address));
    g.draw_text(c, (hx + PAD, l.fields[0].1 - ch - 6), &format!("Da        {from}"), hroom, theme::DIM, false);
    for (k, label) in ["A", "Cc", "Oggetto"].iter().enumerate() {
        let r = l.fields[k];
        g.draw_text(c, (hx + PAD, r.1 + 2), label, 8, theme::DIM, false);
        comp.editors[k].draw_round_in(c, g, r, focused && comp.field == k && !comp.discard, "", SKIN.accent);
    }
    comp.editors[3].draw_round_in(c, g, l.fields[3], focused && comp.field == 3 && !comp.discard, "", SKIN.accent);
    button(c, g, l.send, if comp.sending { "Invio…" } else { "Invia" }, true);
    button(c, g, l.draft, "Salva bozza", false);
    button(c, g, l.cancel, "Chiudi", false);
    for (k, a) in comp.suggest.iter().enumerate() {
        let r = l.suggest[k];
        c.fill_round(r.0, r.1, r.2, r.3, 8, corner::ALL, if k == comp.suggest_at { SKIN.selected } else { theme::PILL });
        let t = if a.name.is_empty() { a.email.clone() } else { format!("{}  <{}>", a.name, a.email) };
        g.draw_text(c, (r.0 + 6, r.1 + 3), &t, ((r.2 - 12) / cw).max(1) as usize, theme::FG, false);
    }
    if comp.discard {
        let (bx, by, bw, bh) = l.body;
        let r = (bx + 2 * cw, by + bh / 4, bw.min(60 * K * cw) - 4 * cw, 3 * ch + 24);
        c.fill_round(r.0 - 12, r.1 - 12, r.2 + 24, r.3 + 24 + ch, RADIUS, corner::ALL, theme::PILL);
        g.draw_text(c, (r.0, r.1), "Scartare il messaggio?", usize::MAX, theme::FG, true);
        g.draw_text(c, (r.0, r.1 + ch + 4), "Invio: scarta · Esc: continua a scrivere", usize::MAX, theme::DIM, false);
    }
}

/// The height of the message text, wrapped for this window.
pub fn body_total(app: &Mail, l: &Layout, cell: (i32, i32)) -> i32 {
    let Some((_, s)) = &app.shown else { return 0 };
    let cols = ((l.body.2 / cell.0) as usize).max(1);
    let text = if s.text.trim().is_empty() { "(nessun testo)" } else { s.text.as_str() };
    wrap(text, cols).len() as i32 * cell.1
}
