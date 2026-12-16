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
    let bus = match TgBus::start() {
        Ok(Some(b)) => Some(b),
        Ok(None) => return,
        Err(e) => {
            log!("no session bus ({e}); running on its own");
            None
        }
    };
    let r = Client::connect(Tg::default()).and_then(|mut c| {
        c.request(Open);
        run(c, bus.into_iter().map(|b| Box::new(b) as Box<dyn Service<Tg>>).collect())
    });
    if let Err(e) = r {
        log!("{e}");
        std::process::exit(1);
    }
}
