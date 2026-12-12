//! davide-tg: tg, the Telegram client. A second start asks the running one
//! for its window.

use apps::client::{run, Client, Service};
use apps::log;
use apps::tg::service::TgBus;
use apps::tg::{Open, Tg};

fn main() {
    if std::env::args().skip(1).any(|a| a == "-h" || a == "--help") {
        println!("usage: davide-tg   open tg, the Telegram client");
        return;
    }
    let mut bus = match TgBus::start() {
        Ok(Some(b)) => Some(b),
        Ok(None) => return,
        Err(e) => {
            log!("no session bus ({e}); running on its own");
            None
        }
    };
    let r = Client::connect(Tg::default()).and_then(|mut c| {
        c.request(Open);
        run(c, bus.as_mut().map(|b| b as &mut dyn Service<Tg>))
    });
    if let Err(e) = r {
        log!("{e}");
        std::process::exit(1);
    }
}
