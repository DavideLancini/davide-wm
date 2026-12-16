//! davide-files: the file manager, and org.freedesktop.FileManager1.

use std::path::PathBuf;

use apps::client::{run, Client, Service};
use apps::files::service::{show, Manager};
use apps::files::Files;
use apps::log;

const USAGE: &str = "usage: davide-files [PATH|URI]...   windows on these folders (home without paths)
       davide-files --service         wait for FileManager1 calls";

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return;
    }
    let service = args.first().is_some_and(|a| a == "--service");
    if service {
        args.remove(0);
    }
    // Paths as absolute URIs, so another instance can resolve them.
    let cwd = std::env::current_dir().unwrap_or_else(|_| home());
    let mut uris: Vec<String> = args.iter().map(|a| if a.contains("://") { a.clone() } else { files::uri::to_uri(&cwd.join(a)) }).collect();
    if uris.is_empty() && !service {
        uris.push(files::uri::to_uri(&home()));
    }
    let manager = match Manager::start(&uris) {
        Ok(Some(m)) => Some(m),
        Ok(None) => return,
        Err(e) => {
            log!("no session bus ({e}); running on its own");
            None
        }
    };
    let r = Client::connect(Files::default()).and_then(|mut c| {
        let paths: Vec<PathBuf> = uris.iter().filter_map(|u| files::uri::from_uri(u)).collect();
        for r in show(paths, false) {
            c.request(r);
        }
        run(c, manager.into_iter().map(|m| Box::new(m) as Box<dyn Service<Files>>).collect())
    });
    if let Err(e) = r {
        log!("{e}");
        std::process::exit(1);
    }
}
