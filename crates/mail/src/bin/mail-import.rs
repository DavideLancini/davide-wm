//! Looks for the accounts of the other mail clients on this machine and, with
//! `--write`, adds the new ones to `~/.config/davide-apps/mail`. Prints
//! providers and counts only.

fn main() {
    let write = std::env::args().any(|a| a == "--write");
    let r = mail::import::run_here(write);
    for l in mail::import::describe(&r) {
        println!("{l}");
    }
    println!("{}", if r.written { "file aggiornato" } else if write { "file invariato" } else { "(prova: niente scritto; --write per scrivere)" });
}
