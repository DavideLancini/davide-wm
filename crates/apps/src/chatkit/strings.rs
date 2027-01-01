//! Words of the window that name something of a service. (The rest of the
//! Italian text is where it is used for now; this is the start of the one place.)

/// The label of an action an engine adds to a menu, by its id.
pub fn extra_label(id: &str) -> &'static str {
    match id {
        "secret-start" => "Avvia una chat segreta",
        "secret-close" => "Chiudi la chat segreta",
        "ask-phone" => "Chiedi altri messaggi al telefono",
        _ => "…",
    }
}
