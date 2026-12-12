//! davide-chooser: the file chooser davide-wm's portal forwards
//! FileChooser calls to. Started by the session bus when one comes.

use apps::client::{run, Client, Service};
use apps::files::service::Chooser;
use apps::files::Files;
use apps::log;

fn main() {
    let mut chooser = match Chooser::start() {
        Ok(Some(c)) => c,
        Ok(None) => return,
        Err(e) => {
            log!("no session bus: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = Client::connect(Files::default()).and_then(|c| run(c, Some(&mut chooser as &mut dyn Service<Files>))) {
        log!("{e}");
        std::process::exit(1);
    }
}
