//! Looks for the accounts of the other mail clients on this machine and,
//! with `--write`, adds the new ones to `~/.config/davide-apps/mail` and
//! recovers passwords for password-type accounts from Betterbird's own
//! files, straight into the compositor's Secret Service. Without
//! `--write` nothing is touched (not even the Secret Service): passwords
//! are tried against an in-memory, thrown-away vault, just to preview the
//! count. Prints providers and counts only, never a secret.

fn main() {
    let write = std::env::args().any(|a| a == "--write");
    let r = if write {
        let mut vault = mail::secret::SecretService;
        mail::import::run_here(true, &mut vault)
    } else {
        let mut vault = mail::secret::Memory::default();
        mail::import::run_with(&mail::import::home_dir(), &mail::config::path(), false, Some(&mut vault))
    };
    for l in mail::import::describe(&r) {
        println!("{l}");
    }
    println!("{}", if r.written { "file aggiornato" } else if write { "file invariato" } else { "(prova: niente scritto; --write per scrivere)" });
}
