//! The address book: what each source says about a person (`Record`), what
//! the user changed by hand (`Local`), and the merged `Contact` the window
//! shows. Two records are the same person when they share a phone number
//! (E.164) or an email address, or when a local entry was made on both; the
//! sources' records are kept as they are, the merged contact is computed.
//! The user's own edits win, field by field.

use std::collections::{BTreeMap, HashMap};

use crate::phone;

/// Sources by how much their names are trusted, first first. `local` is the
/// user's own entries.
pub const SOURCES: [&str; 5] = ["local", "google", "tg", "wa", "mail"];

fn rank(source: &str) -> usize {
    SOURCES.iter().position(|s| *s == source).unwrap_or(SOURCES.len())
}

/// What one source says about one person.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    /// `<source>:<id>`: `google:people/c123`, `wa:<jid>`, `tg:<user id>`,
    /// `mail:<address>`.
    pub key: String,
    pub name: String,
    pub phones: Vec<String>,
    pub emails: Vec<String>,
    pub notes: String,
    /// When the source last said this, in Unix seconds.
    pub seen: i64,
    /// What the source needs back to update the record (Google's etag).
    pub meta: String,
}

impl Record {
    pub fn new(key: &str) -> Record {
        Record { key: key.into(), ..Default::default() }
    }

    pub fn source(&self) -> &str {
        self.key.split(':').next().unwrap_or("")
    }

    /// Numbers and addresses in their one form, no empty ones or repeats.
    pub fn clean(&mut self, country: &str) {
        self.name = self.name.trim().to_string();
        self.notes = self.notes.trim().to_string();
        self.phones = unique(self.phones.iter().map(|p| phone::normalise(p, country)));
        self.emails = unique(self.emails.iter().map(|e| phone::email(e)));
    }
}

fn unique(items: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for i in items.filter(|i| !i.is_empty()) {
        if !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

/// What the user set by hand: only the fields they changed are `Some`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Local {
    pub id: String,
    pub name: Option<String>,
    pub phones: Option<Vec<String>>,
    pub emails: Option<Vec<String>>,
    pub notes: Option<String>,
    /// The records this entry was made over: the merge keeps them together
    /// even when a number leaves them.
    pub links: Vec<String>,
    pub deleted: bool,
    pub edited: i64,
}

/// The fields of a form.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fields {
    pub name: String,
    pub phones: Vec<String>,
    pub emails: Vec<String>,
    pub notes: String,
}

impl Fields {
    fn clean(mut self, country: &str) -> Fields {
        let mut r = Record { name: self.name, phones: self.phones, emails: self.emails, notes: self.notes, ..Default::default() };
        r.clean(country);
        self = Fields { name: r.name, phones: r.phones, emails: r.emails, notes: r.notes };
        self
    }

    pub fn is_empty(&self) -> bool {
        self.name.is_empty() && self.phones.is_empty() && self.emails.is_empty()
    }
}

/// The merged person.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contact {
    pub id: String,
    pub name: String,
    pub phones: Vec<String>,
    pub emails: Vec<String>,
    pub notes: String,
    /// Each source record behind it, with when the source said it.
    pub links: Vec<(String, i64)>,
    /// The user changed something by hand.
    pub edited: bool,
}

impl Contact {
    /// What the list shows: the name, else the first number or address.
    pub fn title(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        self.phones.first().map(|p| phone::pretty(p)).or_else(|| self.emails.first().cloned()).unwrap_or_else(|| "(senza nome)".into())
    }

    pub fn has(&self, source: &str) -> bool {
        self.links.iter().any(|(k, _)| k.split(':').next() == Some(source))
    }

    pub fn matches(&self, needle: &str) -> bool {
        let n = needle.trim().to_lowercase();
        if n.is_empty() {
            return true;
        }
        let digits: String = n.chars().filter(char::is_ascii_digit).collect();
        self.name.to_lowercase().contains(&n)
            || self.emails.iter().any(|e| e.contains(&n))
            || (digits.len() >= 3 && self.phones.iter().any(|p| p.contains(&digits)))
    }

    pub fn fields(&self) -> Fields {
        Fields { name: self.name.clone(), phones: self.phones.clone(), emails: self.emails.clone(), notes: self.notes.clone() }
    }
}

#[derive(Default)]
struct Group {
    records: Vec<usize>,
    locals: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Book {
    pub records: Vec<Record>,
    pub local: Vec<Local>,
    /// When each source last gave its whole list.
    pub synced: BTreeMap<String, i64>,
    /// The country code of numbers written without one.
    pub country: String,
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn fnv(s: &str) -> u32 {
    s.bytes().fold(0x811c9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x01000193))
}

impl Book {
    pub fn new() -> Book {
        Book { country: phone::DEFAULT_COUNTRY.into(), ..Default::default() }
    }

    fn groups(&self) -> Vec<Group> {
        let (r, n) = (self.records.len(), self.records.len() + self.local.len());
        let mut parent: Vec<usize> = (0..n).collect();
        let mut seen: HashMap<&str, usize> = HashMap::new();
        let mut by_value: HashMap<String, usize> = HashMap::new();
        let union = |parent: &mut Vec<usize>, a: usize, b: usize| {
            let (a, b) = (find(parent, a), find(parent, b));
            if a != b {
                parent[a.max(b)] = a.min(b);
            }
        };
        let mut touch = |parent: &mut Vec<usize>, value: &str, node: usize| match by_value.get(value) {
            Some(&first) => union(parent, first, node),
            None => {
                by_value.insert(value.to_string(), node);
            }
        };
        for (i, rec) in self.records.iter().enumerate() {
            seen.insert(&rec.key, i);
            for p in rec.phones.iter().filter(|p| phone::is_e164(p)) {
                touch(&mut parent, p, i);
            }
            for e in &rec.emails {
                touch(&mut parent, e, i);
            }
        }
        for (j, l) in self.local.iter().enumerate() {
            let node = r + j;
            for p in l.phones.iter().flatten().filter(|p| phone::is_e164(p)) {
                touch(&mut parent, p, node);
            }
            for e in l.emails.iter().flatten() {
                touch(&mut parent, e, node);
            }
            for k in &l.links {
                if let Some(&i) = seen.get(k.as_str()) {
                    union(&mut parent, i, node);
                }
            }
        }
        let mut order: Vec<usize> = Vec::new();
        let mut groups: HashMap<usize, Group> = HashMap::new();
        for node in 0..n {
            let root = find(&mut parent, node);
            let g = groups.entry(root).or_insert_with(|| {
                order.push(root);
                Group::default()
            });
            if node < r {
                g.records.push(node);
            } else {
                g.locals.push(node - r);
            }
        }
        order.into_iter().filter_map(|k| groups.remove(&k)).collect()
    }

    /// The group's records, the most trusted source first, then the latest.
    fn ranked(&self, g: &Group) -> Vec<&Record> {
        let mut recs: Vec<&Record> = g.records.iter().map(|&i| &self.records[i]).collect();
        recs.sort_by(|a, b| rank(a.source()).cmp(&rank(b.source())).then(b.seen.cmp(&a.seen)).then(a.key.cmp(&b.key)));
        recs
    }

    fn id_of(&self, g: &Group) -> String {
        match g.locals.iter().map(|&j| &self.local[j].id).min() {
            Some(id) => id.clone(),
            None => format!("a{:08x}", fnv(g.records.iter().map(|&i| self.records[i].key.as_str()).min().unwrap_or(""))),
        }
    }

    /// What the sources alone say of the group.
    fn base(&self, g: &Group) -> Fields {
        let recs = self.ranked(g);
        let first = |f: fn(&Record) -> &str| recs.iter().map(|r| f(r)).find(|s| !s.is_empty()).unwrap_or("").to_string();
        let all = |f: fn(&Record) -> &Vec<String>| unique(recs.iter().flat_map(|r| f(r).iter().cloned()));
        Fields { name: first(|r| &r.name), phones: all(|r| &r.phones), emails: all(|r| &r.emails), notes: first(|r| &r.notes) }
    }

    fn contact(&self, g: &Group) -> Option<Contact> {
        let mut locals: Vec<&Local> = g.locals.iter().map(|&j| &self.local[j]).collect();
        locals.sort_by(|a, b| a.id.cmp(&b.id));
        if locals.iter().any(|l| l.deleted) {
            return None;
        }
        let b = self.base(g);
        let pick = |f: fn(&Local) -> Option<&String>| locals.iter().find_map(|l| f(l));
        let pick_all = |f: fn(&Local) -> Option<&Vec<String>>| locals.iter().find_map(|l| f(l));
        let mut links: Vec<(String, i64)> = self.ranked(g).iter().map(|r| (r.key.clone(), r.seen)).collect();
        links.dedup();
        Some(Contact {
            id: self.id_of(g),
            name: pick(|l| l.name.as_ref()).cloned().unwrap_or(b.name),
            phones: pick_all(|l| l.phones.as_ref()).cloned().unwrap_or(b.phones),
            emails: pick_all(|l| l.emails.as_ref()).cloned().unwrap_or(b.emails),
            notes: pick(|l| l.notes.as_ref()).cloned().unwrap_or(b.notes),
            links,
            edited: !locals.is_empty() && locals.iter().any(|l| l.name.is_some() || l.phones.is_some() || l.emails.is_some() || l.notes.is_some()),
        })
    }

    /// The people, by name.
    pub fn merged(&self) -> Vec<Contact> {
        let mut v: Vec<Contact> = self.groups().iter().filter_map(|g| self.contact(g)).collect();
        v.sort_by_cached_key(|c| (c.title().to_lowercase(), c.id.clone()));
        v
    }

    fn group_of(&self, id: &str) -> Option<Group> {
        self.groups().into_iter().find(|g| self.id_of(g) == id)
    }

    /// Which of name, phones, emails, notes the user set by hand.
    pub fn overrides(&self, id: &str) -> [bool; 4] {
        let Some(g) = self.group_of(id) else { return [false; 4] };
        let ls: Vec<&Local> = g.locals.iter().map(|&j| &self.local[j]).collect();
        [ls.iter().any(|l| l.name.is_some()), ls.iter().any(|l| l.phones.is_some()), ls.iter().any(|l| l.emails.is_some()), ls.iter().any(|l| l.notes.is_some())]
    }

    /// What the sources alone say of the contact, as the form compares it.
    pub fn base_of(&self, id: &str) -> Option<Fields> {
        self.group_of(id).map(|g| self.base(&g))
    }

    /// Saves a form: for a new contact (`id` is `None`) an entry of its own,
    /// else the fields that differ from what the sources say become the
    /// user's own. Gives the contact's id.
    pub fn edit(&mut self, id: Option<&str>, form: Fields, now: i64) -> Option<String> {
        let form = form.clean(&self.country);
        let Some(id) = id else {
            if form.is_empty() {
                return None;
            }
            let id = format!("l{now:x}{:04x}", fnv(&form.name) & 0xffff);
            let id = if self.local.iter().any(|l| l.id == id) { format!("{id}x") } else { id };
            self.local.push(Local { id: id.clone(), name: Some(form.name), phones: Some(form.phones), emails: Some(form.emails), notes: Some(form.notes), edited: now, ..Default::default() });
            return Some(id);
        };
        let g = self.group_of(id)?;
        let base = self.base(&g);
        let mut links: Vec<String> = g.records.iter().map(|&i| self.records[i].key.clone()).collect();
        for &j in &g.locals {
            links.extend(self.local[j].links.iter().cloned());
        }
        links.sort();
        links.dedup();
        let alone = g.records.is_empty();
        let l = Local {
            id: id.to_string(),
            name: (alone || form.name != base.name).then_some(form.name),
            phones: (alone || form.phones != base.phones).then_some(form.phones),
            emails: (alone || form.emails != base.emails).then_some(form.emails),
            notes: (alone || form.notes != base.notes).then_some(form.notes),
            links,
            deleted: false,
            edited: now,
        };
        let mut gone: Vec<usize> = g.locals.clone();
        gone.sort_unstable_by(|a, b| b.cmp(a));
        for j in gone {
            self.local.remove(j);
        }
        if alone || l.name.is_some() || l.phones.is_some() || l.emails.is_some() || l.notes.is_some() {
            self.local.push(l);
        }
        Some(id.to_string())
    }

    /// Removes the contact from the book: a local one is dropped, one with
    /// records is hidden (the sources would bring it back otherwise).
    pub fn delete(&mut self, id: &str, now: i64) {
        let Some(g) = self.group_of(id) else { return };
        let mut gone = g.locals.clone();
        gone.sort_unstable_by(|a, b| b.cmp(a));
        let mut links: Vec<String> = g.records.iter().map(|&i| self.records[i].key.clone()).collect();
        for &j in &gone {
            links.extend(self.local.remove(j).links);
        }
        if !links.is_empty() {
            links.sort();
            links.dedup();
            self.local.push(Local { id: id.to_string(), links, deleted: true, edited: now, ..Default::default() });
        }
    }

    /// A source gave its whole list: it replaces what it gave before.
    pub fn replace_source(&mut self, source: &str, mut records: Vec<Record>, now: i64) {
        self.records.retain(|r| r.source() != source);
        for r in &mut records {
            r.clean(&self.country);
            r.seen = now;
        }
        self.records.extend(records);
        self.synced.insert(source.to_string(), now);
    }

    pub fn source(&self, source: &str) -> Vec<&Record> {
        self.records.iter().filter(|r| r.source() == source).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(key: &str, name: &str, phones: &[&str], emails: &[&str]) -> Record {
        Record { key: key.into(), name: name.into(), phones: phones.iter().map(|s| s.to_string()).collect(), emails: emails.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }

    fn book() -> Book {
        let mut b = Book::new();
        b.replace_source("google", vec![rec("google:people/c1", "Anna Rossi", &["333 111 2222"], &["Anna@Example.com"]), rec("google:people/c2", "Bruno", &["+39 06 1234 5678"], &[])], 100);
        b.replace_source("wa", vec![rec("wa:393331112222@s.whatsapp.net", "Anna", &["+393331112222"], &[]), rec("wa:393339998888@s.whatsapp.net", "Carla WA", &["+393339998888"], &[])], 200);
        b.replace_source("mail", vec![rec("mail:anna@example.com", "A. Rossi", &[], &["anna@example.com"])], 300);
        b
    }

    #[test]
    fn records_sharing_a_number_or_an_address_are_one_person() {
        let b = book();
        let all = b.merged();
        assert_eq!(all.len(), 3);
        let anna = all.iter().find(|c| c.name == "Anna Rossi").unwrap();
        assert_eq!(anna.links.len(), 3, "google, wa and mail, joined by the number and by the address");
        assert_eq!(anna.phones, vec!["+393331112222"]);
        assert_eq!(anna.emails, vec!["anna@example.com"]);
        assert!(anna.has("wa") && anna.has("mail") && !anna.has("tg"));
    }

    #[test]
    fn the_most_trusted_source_names_the_person() {
        let b = book();
        assert_eq!(b.merged().iter().find(|c| c.has("mail")).unwrap().name, "Anna Rossi");
        let carla = b.merged().into_iter().find(|c| c.name == "Carla WA").unwrap();
        assert_eq!(carla.title(), "Carla WA");
    }

    #[test]
    fn the_users_edit_wins_field_by_field() {
        let mut b = book();
        let anna = b.merged().into_iter().find(|c| c.name == "Anna Rossi").unwrap();
        let mut form = anna.fields();
        form.name = "Anna R.".into();
        let id = b.edit(Some(&anna.id), form, 400).unwrap();
        let after = b.merged().into_iter().find(|c| c.id == id).unwrap();
        assert_eq!(after.name, "Anna R.");
        assert!(after.edited);
        assert_eq!(b.local[0].phones, None, "the numbers were not touched: they stay the sources'");
        // A source changes the name and adds a number: the name stays ours, the number comes.
        b.replace_source("google", vec![rec("google:people/c1", "Anna Bianchi", &["333 111 2222", "347 000 0001"], &["anna@example.com"])], 500);
        let after = b.merged().into_iter().find(|c| c.id == id).unwrap();
        assert_eq!(after.name, "Anna R.");
        assert_eq!(after.phones, vec!["+393331112222", "+393470000001"]);
    }

    #[test]
    fn an_edit_that_changes_nothing_leaves_no_entry() {
        let mut b = book();
        let c = b.merged().remove(0);
        b.edit(Some(&c.id), c.fields(), 400);
        assert!(b.local.is_empty());
    }

    #[test]
    fn an_edited_contact_keeps_its_id_and_its_records_when_a_number_leaves() {
        let mut b = book();
        let anna = b.merged().into_iter().find(|c| c.name == "Anna Rossi").unwrap();
        let mut form = anna.fields();
        form.phones.clear();
        form.emails.clear();
        let id = b.edit(Some(&anna.id), form, 400).unwrap();
        let after = b.merged().into_iter().find(|c| c.id == id).unwrap();
        assert!(after.phones.is_empty());
        assert_eq!(after.links.len(), 3);
        assert_eq!(b.merged().len(), 3);
    }

    #[test]
    fn a_contact_made_by_hand_is_local() {
        let mut b = Book::new();
        assert_eq!(b.edit(None, Fields::default(), 1), None);
        let id = b.edit(None, Fields { name: "Dino".into(), phones: vec!["340 555 6666".into()], ..Default::default() }, 10).unwrap();
        let all = b.merged();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].phones, vec!["+393405556666"]);
        // Google later knows the same number: one person, the hand-written name wins.
        b.replace_source("google", vec![rec("google:people/c9", "Dino Zoff", &["+393405556666"], &[])], 20);
        let all = b.merged();
        assert_eq!((all.len(), all[0].name.as_str(), all[0].id.as_str()), (1, "Dino", id.as_str()));
    }

    #[test]
    fn a_deleted_contact_stays_hidden_when_the_sources_say_it_again() {
        let mut b = book();
        let bruno = b.merged().into_iter().find(|c| c.name == "Bruno").unwrap();
        b.delete(&bruno.id, 400);
        assert!(b.merged().iter().all(|c| c.name != "Bruno"));
        b.replace_source("google", vec![rec("google:people/c2", "Bruno", &["+39 06 1234 5678"], &[])], 500);
        assert!(b.merged().iter().all(|c| c.name != "Bruno"));
        let dino = b.edit(None, Fields { name: "Dino".into(), ..Default::default() }, 600).unwrap();
        b.delete(&dino, 700);
        assert!(b.local.iter().all(|l| l.id != dino));
    }

    #[test]
    fn a_source_replaces_what_it_said_before() {
        let mut b = book();
        b.replace_source("wa", Vec::new(), 600);
        assert!(b.source("wa").is_empty());
        assert_eq!(b.synced["wa"], 600);
        assert_eq!(b.merged().len(), 2);
    }

    #[test]
    fn ids_do_not_depend_on_the_order() {
        let a = book();
        let mut b = book();
        b.records.reverse();
        let ids = |b: &Book| {
            let mut v: Vec<String> = b.merged().into_iter().map(|c| c.id).collect();
            v.sort();
            v
        };
        assert_eq!(ids(&a), ids(&b));
    }

    #[test]
    fn search_takes_names_numbers_and_addresses() {
        let b = book();
        let all = b.merged();
        let found = |n: &str| all.iter().filter(|c| c.matches(n)).count();
        assert_eq!((found("anna"), found("333 111"), found("EXAMPLE"), found("zzz"), found("")), (1, 1, 1, 0, 3));
    }
}
