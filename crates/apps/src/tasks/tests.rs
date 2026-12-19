use super::*;
use ::tasks::{Freq, Priority, Repeat};

/// Saturday 19 December 2026, 10:30.
fn today() -> Date {
    Date::ymd(2026, 12, 19).unwrap()
}

fn due(days: i32, time: Option<u16>) -> Option<Due> {
    Some(Due { date: today().add_days(days), time })
}

fn task(uid: &str, list: &str, title: &str, order: i64) -> Task {
    Task { uid: uid.into(), list: list.into(), title: title.into(), order, created: 1_797_000_000, modified: 1_797_000_000, ..Default::default() }
}

fn sample() -> Snapshot {
    let mut pane = task("a", "casa", "Comprare il pane", 1000);
    pane.due = due(0, Some(18 * 60));
    pane.priority = Priority::High;
    pane.tags = vec!["spesa".into()];
    pane.remind = Some(30);
    let mut late = task("b", "casa", "Pagare la bolletta", 2000);
    late.due = due(-3, None);
    late.repeat = Some(Repeat::every(Freq::Month, 1));
    late.priority = Priority::Medium;
    let mut sub = task("c", "casa", "Prendere il resto", 3000);
    sub.parent = Some("a".into());
    sub.due = due(0, None);
    let mut soon = task("d", "lavoro", "Preparare la riunione con il team e scrivere i verbali", 4000);
    soon.due = due(2, Some(9 * 60));
    soon.priority = Priority::Low;
    let mut free = task("e", "lavoro", "Leggere il manuale", 5000);
    free.notes = "capitoli 3 e 4".into();
    let mut done = task("f", "casa", "Chiamare Anna", 6000);
    done.done = Some(1_797_000_500);
    let mut trashed = task("g", "casa", "Vecchia idea", 7000);
    trashed.deleted = Some(1_797_000_900);
    Snapshot {
        lists: vec![List { id: "casa".into(), name: "Casa".into() }, List { id: "lavoro".into(), name: "Lavoro".into() }],
        tasks: vec![pane, late, sub, soon, free, done],
        trash: vec![trashed],
    }
}

fn app() -> Tasks {
    Tasks { snap: sample(), clock: Some((today(), 10 * 60 + 30)), ..Default::default() }
}

fn titles(a: &Tasks) -> Vec<(String, u8)> {
    a.rows().iter().map(|r| (r.task.title.clone(), r.depth)).collect()
}

fn client() -> (Client<Tasks>, State) {
    let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut a = Client::with_stream(ours, Tasks::default()).unwrap();
    (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
    a.app = app();
    (a, State::default())
}

#[test]
fn the_rail_counts_what_each_view_holds() {
    let a = app();
    let counts: Vec<(String, u32)> = a.rail().into_iter().map(|e| (e.1, e.2)).collect();
    assert_eq!(counts, vec![("Oggi".into(), 3), ("Prossimi".into(), 1), ("Tutte".into(), 5), ("Completate".into(), 1), ("Cestino".into(), 1), ("Casa".into(), 3), ("Lavoro".into(), 2)]);
}

#[test]
fn the_views_show_what_they_say_with_subtasks_under_their_parent() {
    let mut a = app();
    assert_eq!(titles(&a), vec![("Pagare la bolletta".into(), 0), ("Comprare il pane".into(), 0), ("Prendere il resto".into(), 1)], "today: overdue first, then by time; the subtask follows its parent");
    a.set_view(View::Upcoming);
    assert_eq!(titles(&a).len(), 1);
    a.set_view(View::All);
    assert_eq!(titles(&a).len(), 5);
    assert_eq!(titles(&a)[0], ("Comprare il pane".into(), 0), "the manual order");
    a.set_view(View::List("lavoro".into()));
    assert_eq!(titles(&a).len(), 2);
    a.set_view(View::Done);
    assert_eq!(titles(&a), vec![("Chiamare Anna".into(), 0)]);
    a.set_view(View::Trash);
    assert_eq!(titles(&a), vec![("Vecchia idea".into(), 0)]);
}

#[test]
fn a_subtask_alone_in_a_view_stands_by_itself() {
    let mut a = app();
    a.snap.tasks.iter_mut().find(|t| t.uid == "a").unwrap().due = due(5, None);
    assert_eq!(titles(&a), vec![("Pagare la bolletta".into(), 0), ("Prendere il resto".into(), 0)]);
}

#[test]
fn the_search_looks_everywhere_in_title_notes_and_tags() {
    let mut a = app();
    a.search.insert_text("manuale");
    assert_eq!(titles(&a), vec![("Leggere il manuale".into(), 0)]);
    a.search = Editor::new();
    a.search.insert_text("capitoli");
    assert_eq!(a.rows().len(), 1);
    a.search = Editor::new();
    a.search.insert_text("#spesa");
    assert_eq!(a.rows()[0].task.uid, "a");
    assert_eq!(a.view_name(), "Ricerca");
}

#[test]
fn the_arrows_move_the_choice_and_leaving_the_list_moves_it_on() {
    let mut a = app();
    assert_eq!(a.current_uid().as_deref(), Some("b"));
    a.pick(1);
    assert_eq!(a.current_uid().as_deref(), Some("a"));
    a.pick(10);
    assert_eq!(a.current_uid().as_deref(), Some("c"));
    assert_eq!(a.neighbor("c").as_deref(), Some("a"), "the last one gives the one before");
    assert_eq!(a.neighbor("b").as_deref(), Some("a"));
}

#[test]
fn a_form_gives_the_task_back_and_changes_only_what_was_touched() {
    let a = app();
    let t = a.snap.tasks[0].clone();
    let f = Form::new(Some(&t), &a.snap.lists, &t.list, None);
    assert_eq!(f.loaded, ["Comprare il pane", "", "19 dic 2026 18:00", "", "alta", "30 min prima", "spesa", "Casa"].map(String::from));
    assert!(!f.dirty());
    assert_eq!(build(&f, Some(&t), &a.snap.lists, a.clock()), Ok(t.clone()));

    let mut f = Form::new(Some(&t), &a.snap.lists, &t.list, None);
    f.editors[2] = Editor::new();
    f.editors[2].insert_text("domani 9:30");
    f.editors[3].insert_text("ogni settimana");
    f.editors[6].insert_text(", #casa, spesa");
    f.editors[7] = Editor::new();
    f.editors[7].insert_text("lavoro");
    let n = build(&f, Some(&t), &a.snap.lists, a.clock()).unwrap();
    assert_eq!(n.due, due(1, Some(9 * 60 + 30)));
    assert_eq!(n.repeat, Some(Repeat::every(Freq::Week, 1)));
    assert_eq!((n.tags.clone(), n.list.as_str(), n.title.as_str(), n.priority), (vec!["spesa".to_string(), "casa".to_string()], "lavoro", "Comprare il pane", Priority::High));

    f.editors[2] = Editor::new();
    f.editors[2].insert_text("boh");
    assert!(build(&f, Some(&t), &a.snap.lists, a.clock()).unwrap_err().contains("scadenza"));
    f.editors[2] = Editor::new();
    f.editors[7] = Editor::new();
    f.editors[7].insert_text("Nessuna");
    assert!(build(&f, Some(&t), &a.snap.lists, a.clock()).unwrap_err().contains("Ctrl+L"));
    f.editors[0] = Editor::new();
    assert!(build(&f, Some(&t), &a.snap.lists, a.clock()).unwrap_err().contains("titolo"));
}

#[test]
fn a_new_task_form_needs_a_title_and_names_its_list() {
    let a = app();
    let mut f = Form::new(None, &a.snap.lists, "lavoro", Some("e".into()));
    assert_eq!(f.loaded[7], "Lavoro");
    f.editors[0].insert_text("Sottotitolo");
    let t = build(&f, None, &a.snap.lists, a.clock()).unwrap();
    assert_eq!((t.title.as_str(), t.list.as_str(), t.parent.as_deref(), t.priority), ("Sottotitolo", "lavoro", Some("e"), Priority::None));
}

#[test]
fn the_quick_line_adds_a_task_with_what_it_says() {
    let (mut a, _) = client();
    a.app.set_view(View::List("lavoro".into()));
    a.app.quick.insert_text("chiama Anna domani alle 18 #casa !!! ogni settimana");
    a.tasks_add_quick();
    let Some(Cmd::Add(t)) = a.app.sent.pop() else { panic!("no add") };
    assert_eq!((t.title.as_str(), t.list.as_str(), t.priority, t.tags.clone()), ("chiama Anna", "lavoro", Priority::High, vec!["casa".to_string()]));
    assert_eq!(t.due, due(1, Some(18 * 60)));
    assert_eq!(t.repeat, Some(Repeat::every(Freq::Week, 1)));
    assert_eq!(a.app.quick.text(), "", "the line is emptied");
    a.app.quick.insert_text("pane @cas");
    a.tasks_add_quick();
    let Some(Cmd::Add(t)) = a.app.sent.pop() else { panic!() };
    assert_eq!(t.list, "casa", "a list by its first letters");
    a.app.quick.insert_text("x @nonesiste");
    a.tasks_add_quick();
    assert!(a.app.notice.as_ref().unwrap().1);
}

#[test]
fn a_task_added_in_today_is_due_today() {
    let (mut a, _) = client();
    a.app.quick.insert_text("telefonata");
    a.tasks_add_quick();
    let Some(Cmd::Add(t)) = a.app.sent.pop() else { panic!() };
    assert_eq!(t.due, due(0, None));
    assert_eq!(t.list, "casa", "the first list when none is open");
}

#[test]
fn done_and_delete_pass_the_choice_to_the_next_row() {
    let (mut a, _) = client();
    a.tasks_toggle("b".into());
    assert!(matches!(a.app.sent.last(), Some(Cmd::Toggle(u)) if u == "b"));
    assert_eq!(a.app.sel.as_deref(), Some("a"));
    a.tasks_delete("a".into(), false);
    assert!(matches!(a.app.sent.last(), Some(Cmd::Delete(u)) if u == "a"));
    assert_eq!(a.app.sel.as_deref(), Some("c"));
}

#[test]
fn reordering_swaps_with_the_sibling_and_only_where_the_order_is_manual() {
    let (mut a, _) = client();
    a.tasks_reorder(1);
    assert!(a.app.notice.as_ref().unwrap().1, "not in Oggi");
    a.app.notice = None;
    a.app.set_view(View::All);
    a.app.sel = Some("a".into());
    a.tasks_reorder(1);
    assert!(matches!(a.app.sent.last(), Some(Cmd::Swap(x, y)) if x == "a" && y == "b"), "the subtask is not a sibling");
    a.app.sel = Some("a".into());
    a.tasks_reorder(-1);
    assert_eq!(a.app.sent.len(), 1, "nothing above the first");
}

#[test]
fn the_form_is_saved_when_the_person_leaves_it_and_not_when_it_is_wrong() {
    let (mut a, _) = client();
    a.app.refresh_form();
    a.app.focus = Focus::Form(0);
    a.app.form.as_mut().unwrap().editors[0].insert_text(" (urgente)");
    a.tasks_leave_form();
    let Some(Cmd::Update(t)) = a.app.sent.pop() else { panic!("no update") };
    assert_eq!(t.title, "Pagare la bolletta (urgente)");
    assert_eq!(a.app.focus, Focus::Quick);
    a.app.focus = Focus::Form(2);
    a.app.form.as_mut().unwrap().editors[2].insert_text(" boh");
    a.tasks_leave_form();
    assert_eq!(a.app.focus, Focus::Form(2), "it stays to be mended");
    assert!(a.app.notice.as_ref().unwrap().0.contains("scadenza"));
    assert!(a.app.sent.is_empty());
}

#[test]
fn a_draft_is_dropped_when_empty_and_added_when_it_has_a_title() {
    let (mut a, _) = client();
    a.tasks_new(false);
    assert_eq!(a.app.focus, Focus::Form(0));
    a.tasks_leave_form();
    assert!(a.app.sent.is_empty() && a.app.form.as_ref().is_some_and(|f| f.uid.is_some()), "nothing typed: nothing made");
    a.tasks_new(true);
    assert_eq!(a.app.form.as_ref().unwrap().parent.as_deref(), Some("b"));
    a.app.form.as_mut().unwrap().editors[0].insert_text("Passo uno");
    a.tasks_leave_form();
    let Some(Cmd::Add(t)) = a.app.sent.pop() else { panic!() };
    assert_eq!((t.title.as_str(), t.parent.as_deref(), t.list.as_str()), ("Passo uno", Some("b"), "casa"));
}

#[test]
fn the_back_end_news_refresh_the_form_unless_it_is_being_edited() {
    let (mut a, _) = client();
    a.app.refresh_form();
    let mut snap = sample();
    snap.tasks[1].title = "Pagare la bolletta della luce".into();
    a.app.apply(Event::State(snap.clone()));
    assert_eq!(a.app.form.as_ref().unwrap().editors[0].text(), "Pagare la bolletta della luce");
    a.app.focus = Focus::Form(0);
    a.app.form.as_mut().unwrap().editors[0].insert_text("!");
    snap.tasks[1].title = "Altro".into();
    a.app.apply(Event::State(snap));
    assert!(a.app.form.as_ref().unwrap().editors[0].text().ends_with('!'), "what is being typed stays");
    a.app.apply(Event::Saved("e".into()));
    assert_eq!(a.app.sel.as_deref(), Some("e"));
}

#[test]
fn the_window_comes_back_to_its_view_and_task() {
    let mut a = app();
    a.view = View::List("lavoro".into());
    a.sel = Some("e".into());
    a.windows.push(Window { surface: 1, xdg: 2, toplevel: 3, size: (0, 0), pending: (0, 0) });
    let s = a.snapshot(0).unwrap();
    assert_eq!(s, "list:lavoro\ne");
    assert_eq!(View::from_code("all"), View::All);
    assert_eq!(View::from_code("trash"), View::Trash);
    assert_eq!(View::from_code("nonsense"), View::All);
    assert!(a.snapshot(1).is_none());
}

/// Draws the window offscreen, as PNGs under `DAVIDE_APPS_SNAPSHOTS`
/// (skipped when it is not set): the lists, the details, a new list, the trash.
#[test]
fn snapshots() {
    let Some(out) = std::env::var_os("DAVIDE_APPS_SNAPSHOTS").map(std::path::PathBuf::from) else { return };
    let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut a = Client::with_stream(ours, Tasks::default()).unwrap();
    (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
    let mut s = State::default();
    a.request(Open);
    let surface = a.app.windows[0].surface;
    a.app.set_pending(a.app.windows[0].toplevel, (1100, 760));
    a.app.snap = sample();
    a.app.clock = Some((today(), 10 * 60 + 30));
    a.tasks_configure(&mut s, 0, 1);
    let mut gpu = render::Renderer::new("/dev/dri/renderD128").ok();
    let mut shapes = ui::Shapes::new();
    for name in ["tasks-today", "tasks-all", "tasks-list", "tasks-newlist", "tasks-trash", "tasks-search", "tasks-draft"] {
        a.app = Tasks { snap: sample(), clock: Some((today(), 10 * 60 + 30)), windows: std::mem::take(&mut a.app.windows), ..Default::default() };
        match name {
            "tasks-all" => a.app.view = View::All,
            "tasks-list" => {
                a.app.view = View::List("lavoro".into());
                a.app.quick.insert_text("scrivere la relazione venerdì #lavoro");
                a.app.focus = Focus::Quick;
                a.app.refresh_form();
                a.app.focus = Focus::Form(1);
            }
            "tasks-newlist" => {
                let mut editor = Editor::new();
                editor.insert_text("Viaggi");
                a.app.input = Some(Input { editor, rename: None });
            }
            "tasks-trash" => a.app.view = View::Trash,
            "tasks-search" => a.app.search.insert_text("il"),
            "tasks-draft" => {
                a.app.view = View::All;
                a.tasks_new(true);
                a.app.form.as_mut().unwrap().editors[0].insert_text("Un passo");
            }
            _ => {}
        }
        a.app.notice = (name == "tasks-search").then(|| ("aggiunta in «Casa»".to_string(), false));
        if name != "tasks-draft" {
            a.app.refresh_form();
        }
        a.tasks_configure(&mut s, 0, 1);
        let mut px = vec![0u32; 1100 * 760];
        a.draw_tasks(&mut Canvas::new(&mut px, 1100, 760), surface, true);
        let rgba: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
        std::fs::write(out.join(format!("{name}.png")), files::png::encode(1100, 760, &rgba, &[])).unwrap();
        if let Some(r) = gpu.as_mut() {
            let target = r.create_target(1100, 760, 0).expect("target");
            r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
            a.draw_tasks(&mut Canvas::gpu(ui::Brush::new(r, &mut shapes, 0, 0, 1100, 760), 1100, 760), surface, true);
            r.finish();
            let on_gpu = r.read_target(&target);
            r.destroy_target(target);
            let far = px.iter().zip(on_gpu.chunks(4)).filter(|(c, g)| (0..3).any(|k| (((**c >> (16 - 8 * k)) & 0xff) as i32 - g[k] as i32).abs() > 48)).count();
            assert!(far * 50 < px.len(), "{name}: {far} pixels differ a lot on the GPU");
        }
    }
}
