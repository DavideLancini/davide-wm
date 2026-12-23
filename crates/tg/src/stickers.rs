//! Stickers: the sets the account has installed, what a set (or the recent
//! and favourite ones) holds, a sticker's picture, and sending one. Nothing
//! is asked before the window wants it: the list of sets once per session
//! (and only a hash when it is cached), a set when the panel shows it, a
//! picture when it scrolls into view, kept in `~/.cache/davide-apps/tg/stickers`.

use std::path::{Path, PathBuf};

use grammers_client::media::Document;
use grammers_client::message::InputMessage;

use super::*;

/// Where a panel's stickers come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pack {
    Recent,
    Faved,
    Set { id: i64, access_hash: i64 },
}

/// One sticker of a pack: its document's id and the emoji it stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct Sticker {
    pub id: i64,
    pub emoji: String,
}

fn dir() -> PathBuf {
    cache().join("stickers")
}

/// The installed sets as the last answer left them: the list's hash, and
/// for each set its id, access hash and title.
fn read_sets(path: &Path) -> Option<(i64, Vec<(Pack, String)>)> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    let hash = lines.next()?.parse().ok()?;
    let sets = lines
        .filter_map(|l| {
            let mut f = l.splitn(3, '\t');
            let (id, access_hash) = (f.next()?.parse().ok()?, f.next()?.parse().ok()?);
            Some((Pack::Set { id, access_hash }, f.next()?.to_string()))
        })
        .collect();
    Some((hash, sets))
}

fn write_sets(path: &Path, hash: i64, sets: &[(Pack, String)]) {
    let mut text = format!("{hash}\n");
    for (pack, title) in sets {
        if let Pack::Set { id, access_hash } = pack {
            text.push_str(&format!("{id}\t{access_hash}\t{}\n", title.replace(['\t', '\n'], " ")));
        }
    }
    if let Err(e) = save(path, text.as_bytes()) {
        log::warn!(target: "tg", "sticker sets cache write failed: {e} ({e:?})");
    }
}

fn emoji_of(d: &tl::types::Document) -> String {
    d.attributes
        .iter()
        .find_map(|a| match a {
            tl::enums::DocumentAttribute::Sticker(s) => Some(s.alt.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn document(d: tl::types::Document) -> Document {
    Document::from_raw_media(tl::types::MessageMediaDocument {
        nopremium: false,
        spoiler: false,
        video: false,
        round: false,
        voice: false,
        document: Some(tl::enums::Document::Document(d)),
        alt_documents: None,
        video_cover: None,
        video_timestamp: None,
        ttl_seconds: None,
    })
}

impl Link {
    /// The installed sticker sets, in the user's order.
    pub(super) async fn sticker_sets(&self) -> Result<(), String> {
        let list = dir().join("sets");
        let cached = read_sets(&list);
        let asked = tl::functions::messages::GetAllStickers { hash: cached.as_ref().map_or(0, |c| c.0) };
        let sets = match self.client.invoke(&asked).await {
            Ok(tl::enums::messages::AllStickers::Stickers(s)) => {
                let sets: Vec<(Pack, String)> = s
                    .sets
                    .into_iter()
                    .map(|tl::enums::StickerSet::Set(x)| x)
                    .filter(|x| !x.archived && !x.masks && !x.emojis)
                    .map(|x| (Pack::Set { id: x.id, access_hash: x.access_hash }, x.title))
                    .collect();
                write_sets(&list, s.hash, &sets);
                sets
            }
            Ok(tl::enums::messages::AllStickers::NotModified) => cached.map(|c| c.1).unwrap_or_default(),
            Err(e) => return Err(describe(&e)),
        };
        self.out.send(Event::StickerSets(sets));
        Ok(())
    }

    /// What `pack` holds.
    pub(super) async fn stickers(&self, pack: Pack) -> Result<(), String> {
        let e = |e: InvocationError| describe(&e);
        let docs = match pack {
            Pack::Recent => match self.client.invoke(&tl::functions::messages::GetRecentStickers { attached: false, hash: 0 }).await.map_err(e)? {
                tl::enums::messages::RecentStickers::Stickers(r) => r.stickers,
                _ => Vec::new(),
            },
            Pack::Faved => match self.client.invoke(&tl::functions::messages::GetFavedStickers { hash: 0 }).await.map_err(e)? {
                tl::enums::messages::FavedStickers::Stickers(r) => r.stickers,
                _ => Vec::new(),
            },
            Pack::Set { id, access_hash } => {
                let stickerset = tl::enums::InputStickerSet::Id(tl::types::InputStickerSetId { id, access_hash });
                match self.client.invoke(&tl::functions::messages::GetStickerSet { stickerset, hash: 0 }).await.map_err(e)? {
                    tl::enums::messages::StickerSet::Set(s) => s.documents,
                    _ => Vec::new(),
                }
            }
        };
        let mut stickers = Vec::new();
        let mut known = self.stickers.lock().unwrap();
        for d in docs {
            if let tl::enums::Document::Document(d) = d {
                stickers.push(Sticker { id: d.id, emoji: emoji_of(&d) });
                known.insert(d.id, d);
            }
        }
        drop(known);
        self.out.send(Event::Stickers { pack, stickers });
        Ok(())
    }

    /// The picture of sticker `id` for the panel: its thumbnail, else the
    /// whole file when that is a WebP. Failures stay quiet.
    pub(super) async fn sticker_picture(&self, id: i64) {
        let (thumb, full) = (dir().join(format!("{id}.thumb.webp")), dir().join(format!("{id}.webp")));
        for path in [&thumb, &full] {
            if let Ok(data) = std::fs::read(path) {
                return self.out.send(Event::StickerWebp { id, data });
            }
        }
        let Some(doc) = self.stickers.lock().unwrap().get(&id).cloned() else { return };
        let Ok(_slot) = self.fetching.acquire().await else { return };
        let webp = doc.mime_type == "image/webp";
        let doc = document(doc);
        let (path, data) = match chat::thumb_of(doc.thumbs(), 128) {
            Some(size) => (thumb, self.fetch(&size).await),
            None if webp => (full, self.fetch(&doc).await),
            None => return,
        };
        let data = match data {
            Ok(d) => d,
            Err(e) => return log::warn!(target: "tg", "sticker {id}: fetch failed: {e}"),
        };
        if let Err(e) = save(&path, &data) {
            log::warn!(target: "tg", "sticker cache write failed: {e} ({e:?})");
        }
        self.out.send(Event::StickerWebp { id, data });
    }

    /// Sends sticker `id`, as fetched this session (its file reference is fresh).
    pub(super) async fn send_sticker(&self, chat: ChatId, id: i64, reply_to: Option<i32>) -> Result<(), String> {
        let doc = self.stickers.lock().unwrap().get(&id).cloned().ok_or("sticker non più disponibile: riapri il pannello")?;
        let msg = InputMessage::new().reply_to(reply_to).media(document(doc).to_raw_input_media());
        let m = self.client.send_message(self.peer(chat).await?, msg).await.map_err(|e| describe(&e))?;
        self.out.send(Event::Message(chat::msg(&m)));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_sets_survives_a_restart() {
        let path = std::env::temp_dir().join(format!("tg-sets-{}", std::process::id())).join("sets");
        let sets = vec![(Pack::Set { id: -5, access_hash: 77 }, "Gatti\tbuffi".to_string()), (Pack::Set { id: 9, access_hash: -1 }, "Cani".to_string())];
        write_sets(&path, -123, &sets);
        let (hash, back) = read_sets(&path).unwrap();
        assert_eq!(hash, -123);
        assert_eq!(back[0], (sets[0].0, "Gatti buffi".to_string()));
        assert_eq!(back[1], sets[1]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
