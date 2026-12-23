//! The session on disk: the home datacenter and the datacenters' addresses
//! and authorization keys, which are what keeps the account logged in.
//! Peers and the update state stay in memory for now (README, 11.2 phase 3).
//!
//! One line per item, the file readable by its owner only:
//! `home 2`, `dc <id> <ipv4:port> <[ipv6]:port> <key as hex, or ->`.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use grammers_client::session::types::{ChannelState, DcOption, PeerId, PeerInfo, UpdateState, UpdatesState};
use grammers_client::session::{BoxFuture, Session, SessionData};

pub struct FileSession {
    path: PathBuf,
    data: Mutex<SessionData>,
}

#[derive(Debug)]
pub struct Error(String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn hex(key: &[u8; 256]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<[u8; 256]> {
    if s.len() != 512 || !s.is_ascii() {
        return None;
    }
    let mut key = [0; 256];
    for (i, b) in key.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(key)
}

fn parse(text: &str, data: &mut SessionData) {
    for line in text.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        match f[..] {
            ["home", id] => {
                if let Ok(id) = id.parse() {
                    data.home_dc = id;
                }
            }
            ["dc", id, v4, v6, key] => {
                let (Ok(id), Ok(ipv4), Ok(ipv6)) = (id.parse(), v4.parse(), v6.parse()) else { continue };
                data.dc_options.insert(id, DcOption { id, ipv4, ipv6, auth_key: unhex(key) });
            }
            _ => {}
        }
    }
}

fn format(home: i32, dcs: &HashMap<i32, DcOption>) -> String {
    let mut ids: Vec<&i32> = dcs.keys().collect();
    ids.sort();
    let mut out = format!("home {home}\n");
    for id in ids {
        let d = &dcs[id];
        let key = d.auth_key.as_ref().map_or_else(|| "-".to_string(), hex);
        out += &format!("dc {} {} {} {key}\n", d.id, d.ipv4, d.ipv6);
    }
    out
}

impl FileSession {
    /// The session saved at `path`, or a new one (logged out).
    pub fn open(path: PathBuf) -> FileSession {
        let mut data = SessionData::default();
        if let Ok(text) = std::fs::read_to_string(&path) {
            parse(&text, &mut data);
        }
        FileSession { path, data: Mutex::new(data) }
    }

    fn data(&self) -> Result<MutexGuard<'_, SessionData>, Error> {
        self.data.lock().map_err(|_| {
            log::error!(target: "tg", "session lock poisoned");
            Error("session lock poisoned".into())
        })
    }

    /// Writes the file anew, through a temporary file renamed over it.
    fn save(&self, data: &SessionData) -> Result<(), Error> {
        let text = format(data.home_dc, &data.dc_options);
        let tmp = self.path.with_extension("new");
        let write = || -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, &self.path)
        };
        write().map_err(|e| Error(format!("{}: {e}", self.path.display())))
    }
}

impl Session for FileSession {
    type Error = Error;

    fn home_dc_id(&self) -> Result<i32, Error> {
        Ok(self.data()?.home_dc)
    }

    fn set_home_dc_id(&self, dc_id: i32) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move {
            let mut data = self.data()?;
            data.home_dc = dc_id;
            self.save(&data)
        })
    }

    fn dc_option(&self, dc_id: i32) -> Result<Option<DcOption>, Error> {
        Ok(self.data()?.dc_options.get(&dc_id).cloned())
    }

    fn set_dc_option(&self, dc_option: &DcOption) -> BoxFuture<'_, Result<(), Error>> {
        let dc_option = dc_option.clone();
        Box::pin(async move {
            let mut data = self.data()?;
            data.dc_options.insert(dc_option.id, dc_option);
            self.save(&data)
        })
    }

    fn peer(&self, peer: PeerId) -> BoxFuture<'_, Result<Option<PeerInfo>, Error>> {
        Box::pin(async move { Ok(self.data()?.peer_infos.get(&peer).cloned()) })
    }

    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move {
            self.data()?.peer_infos.entry(peer.id()).or_insert_with(|| peer.clone()).extend_info(&peer);
            Ok(())
        })
    }

    fn updates_state(&self) -> BoxFuture<'_, Result<UpdatesState, Error>> {
        Box::pin(async move { Ok(self.data()?.updates_state.clone()) })
    }

    fn set_update_state(&self, update: UpdateState) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move {
            let state = &mut self.data()?.updates_state;
            match update {
                UpdateState::All(all) => *state = all,
                UpdateState::Primary { pts, date, seq } => (state.pts, state.date, state.seq) = (pts, date, seq),
                UpdateState::Secondary { qts } => state.qts = qts,
                UpdateState::Channel { id, pts } => {
                    state.channels.retain(|c| c.id != id);
                    state.channels.push(ChannelState { id, pts });
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut data = SessionData { home_dc: 4, ..Default::default() };
        data.dc_options.get_mut(&4).unwrap().auth_key = Some([7; 256]);
        let text = format(data.home_dc, &data.dc_options);
        let mut back = SessionData::default();
        parse(&text, &mut back);
        assert_eq!(back.home_dc, 4);
        assert_eq!(back.dc_options, data.dc_options);
    }
}
