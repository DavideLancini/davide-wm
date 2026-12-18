//! Reads the passwords Betterbird/Thunderbird keeps for IMAP and SMTP
//! accounts, from its own files (`key4.db`, an NSS "softoken" key database,
//! and `logins.json`), so the person does not have to retype them. Nothing
//! is copied from anywhere else: no OAuth token (those are issued to
//! Mozilla's own client id and are not ours to use), and only entries this
//! reads itself with the account's own empty-password-derived key — a
//! primary (master) password set in Betterbird is not guessed at or
//! bypassed; it simply makes every check below fail, and the caller is
//! told to stop and ask the person.
//!
//! `key4.db` is a plain SQLite file; rather than add a database crate, this
//! reads its B-tree pages itself (the file format is a short, stable, public
//! spec) because only two small tables are ever needed. A minimal DER reader
//! handles the ASN.1 the NSS and PKCS structures are built from. The crypto
//! (PKCS#12 Appendix B key derivation, SHA-1, PBKDF2-HMAC-SHA256 through
//! `ring` as the rest of this crate already does, 3DES-CBC and AES-256-CBC)
//! is the standard, documented kind; what is specific to NSS and the least
//! certain by inspection alone is double-checked here: the derived key must
//! first decrypt `metaData`'s own check value to the literal bytes
//! `password-check`, and the key found in `nssPrivate` is only trusted once
//! it decrypts a stored login's username back to readable text. Either
//! check failing stops everything for that profile; nothing is written on a
//! guess.

use std::path::Path;

use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit};

/// One login Betterbird had, decrypted; dropped as soon as it is used.
#[derive(Debug, PartialEq)]
pub struct Credential {
    /// `imap://host`, `smtp://host` or `mailbox://host`, as `logins.json` has it.
    pub origin: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug, PartialEq)]
pub enum Reason {
    /// No `key4.db`/`logins.json` in the profile (nothing to read).
    NoFiles,
    /// `key4.db`'s own check value did not decrypt right: a primary
    /// password is set (or the format is one this does not know), the
    /// person must say which.
    NotEmpty,
    Unsupported(String),
}

// ---- DER (just enough: SEQUENCE, OID, OCTET STRING, INTEGER) -------------

enum Der<'a> {
    Seq(Vec<Der<'a>>),
    Oid(&'a [u8]),
    Octets(&'a [u8]),
    Int(i64),
}

fn der_len(d: &[u8]) -> Option<(usize, &[u8])> {
    let b0 = *d.first()?;
    if b0 & 0x80 == 0 {
        Some((b0 as usize, &d[1..]))
    } else {
        let n = (b0 & 0x7f) as usize;
        if n == 0 || n > 4 || d.len() < 1 + n {
            return None;
        }
        let len = d[1..1 + n].iter().fold(0usize, |a, &b| (a << 8) | b as usize);
        Some((len, &d[1 + n..]))
    }
}

fn der_one(d: &[u8]) -> Option<(Der<'_>, &[u8])> {
    let tag = *d.first()?;
    let (len, rest) = der_len(&d[1..])?;
    if rest.len() < len {
        return None;
    }
    let (content, after) = rest.split_at(len);
    let node = match tag {
        0x30 | 0x31 => {
            let mut items = Vec::new();
            let mut c = content;
            while !c.is_empty() {
                let (n, r) = der_one(c)?;
                items.push(n);
                c = r;
            }
            Der::Seq(items)
        }
        0x06 => Der::Oid(content),
        0x04 => Der::Octets(content),
        0x02 => Der::Int(content.iter().fold(0i64, |a, &b| (a << 8) | b as i64)),
        _ => return None,
    };
    Some((node, after))
}

fn der_parse(d: &[u8]) -> Option<Der<'_>> {
    der_one(d).map(|(n, _)| n)
}

impl<'a> Der<'a> {
    fn seq(&self) -> Option<&[Der<'a>]> {
        match self {
            Der::Seq(s) => Some(s),
            _ => None,
        }
    }

    fn oid(&self) -> Option<&'a [u8]> {
        match self {
            Der::Oid(o) => Some(o),
            _ => None,
        }
    }

    fn octets(&self) -> Option<&'a [u8]> {
        match self {
            Der::Octets(o) => Some(o),
            _ => None,
        }
    }

    fn int(&self) -> Option<i64> {
        match self {
            Der::Int(i) => Some(*i),
            _ => None,
        }
    }
}

impl Value {
    fn int(&self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(*i),
            _ => None,
        }
    }
}

// Known OIDs (DER content bytes, not re-decoded to arcs: compared directly).
const OID_PBE_SHA1_3DES: [u8; 11] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x0c, 0x05, 0x01, 0x03];
const OID_PBES2: [u8; 9] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05, 0x0d];
const OID_AES256_CBC: [u8; 9] = [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2a];
const OID_DES_EDE3_CBC: [u8; 8] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x03, 0x07];

// ---- A minimal reader of key4.db's own pages ------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Null,
    Int(i64),
    Blob(Vec<u8>),
    Text(String),
}

impl Value {
    fn blob(&self) -> Option<&[u8]> {
        match self {
            Value::Blob(b) => Some(b),
            _ => None,
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Value::Text(t) => Some(t),
            _ => None,
        }
    }
}

struct Sqlite {
    data: Vec<u8>,
    page_size: usize,
}

fn varint(d: &[u8]) -> (i64, usize) {
    let mut v: i64 = 0;
    for (i, &b) in d.iter().enumerate().take(9) {
        if i == 8 {
            return ((v << 8) | b as i64, 9);
        }
        v = (v << 7) | (b & 0x7f) as i64;
        if b & 0x80 == 0 {
            return (v, i + 1);
        }
    }
    (v, d.len())
}

impl Sqlite {
    fn open(data: Vec<u8>) -> Option<Sqlite> {
        if data.len() < 100 || &data[0..16] != b"SQLite format 3\0" {
            return None;
        }
        let mut page_size = u16::from_be_bytes([data[16], data[17]]) as usize;
        if page_size == 1 {
            page_size = 65536;
        }
        (page_size >= 512 && data.len() >= page_size).then_some(Sqlite { data, page_size })
    }

    fn page(&self, num: u32) -> Option<&[u8]> {
        let start = (num as usize - 1) * self.page_size;
        self.data.get(start..start + self.page_size)
    }

    /// Local payload size kept on the page itself, table leaf pages (the
    /// SQLite file format's own formula; this crate's data never overflows
    /// it, this is just not to miscount if it ever did).
    fn local_size(&self, payload: usize) -> usize {
        let u = self.page_size;
        let x = u - 35;
        if payload <= x {
            return payload;
        }
        let m = (u - 12) * 32 / 255 - 23;
        let k = m + (payload - m) % (u - 4);
        if k <= x { k } else { m }
    }

    fn follow_overflow(&self, mut page_no: u32, mut remaining: usize, out: &mut Vec<u8>) {
        while remaining > 0 {
            let Some(p) = self.page(page_no) else { break };
            if p.len() < 4 {
                break;
            }
            let next = u32::from_be_bytes([p[0], p[1], p[2], p[3]]);
            let take = remaining.min(self.page_size - 4);
            out.extend_from_slice(&p[4..4 + take]);
            remaining -= take;
            if next == 0 {
                break;
            }
            page_no = next;
        }
    }

    /// Every row's payload bytes under the table b-tree rooted at `num`.
    fn collect(&self, num: u32, out: &mut Vec<Vec<u8>>, depth: u32) {
        if depth > 20 {
            return;
        }
        let Some(page) = self.page(num) else { return };
        let hdr = if num == 1 { 100 } else { 0 };
        if page.len() < hdr + 8 {
            return;
        }
        let kind = page[hdr];
        let ncells = u16::from_be_bytes([page[hdr + 3], page[hdr + 4]]) as usize;
        let ptrs = hdr + if matches!(kind, 0x02 | 0x05) { 12 } else { 8 };
        let cell = |i: usize| -> Option<usize> {
            let at = ptrs + 2 * i;
            (at + 1 < page.len()).then(|| u16::from_be_bytes([page[at], page[at + 1]]) as usize)
        };
        match kind {
            0x0d => {
                for i in 0..ncells {
                    let Some(cp) = cell(i) else { continue };
                    let Some(c) = page.get(cp..) else { continue };
                    let (payload_len, n1) = varint(c);
                    let (_rowid, n2) = varint(&c[n1.min(c.len())..]);
                    let body = n1 + n2;
                    let local = self.local_size(payload_len as usize);
                    let Some(chunk) = c.get(body..(body + local).min(c.len())) else { continue };
                    let mut payload = chunk.to_vec();
                    if local < payload_len as usize {
                        if let Some(ov) = c.get(body + local..body + local + 4) {
                            let page_no = u32::from_be_bytes([ov[0], ov[1], ov[2], ov[3]]);
                            self.follow_overflow(page_no, payload_len as usize - local, &mut payload);
                        }
                    }
                    out.push(payload);
                }
            }
            0x05 => {
                for i in 0..ncells {
                    let Some(cp) = cell(i) else { continue };
                    if let Some(c) = page.get(cp..cp + 4) {
                        self.collect(u32::from_be_bytes([c[0], c[1], c[2], c[3]]), out, depth + 1);
                    }
                }
                if let Some(r) = page.get(hdr + 8..hdr + 12) {
                    self.collect(u32::from_be_bytes([r[0], r[1], r[2], r[3]]), out, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn record(payload: &[u8]) -> Vec<Value> {
        let (hlen, n0) = varint(payload);
        let mut pos = n0;
        let mut types = Vec::new();
        while pos < hlen as usize && pos < payload.len() {
            let (t, n) = varint(&payload[pos..]);
            types.push(t);
            pos += n;
        }
        let mut body = pos;
        types
            .into_iter()
            .map(|t| match t {
                0 => Value::Null,
                1..=6 => {
                    let n = [0, 1, 2, 3, 4, 6, 8][t as usize];
                    let v = payload.get(body..body + n).map_or(0i64, |b| {
                        let mut v = if b.first().is_some_and(|x| x & 0x80 != 0) { -1i64 } else { 0 };
                        for &x in b {
                            v = (v << 8) | x as i64;
                        }
                        v
                    });
                    body += n;
                    Value::Int(v)
                }
                7 => {
                    body += 8;
                    Value::Null
                }
                8 => Value::Int(0),
                9 => Value::Int(1),
                n if n >= 12 => {
                    let len = if n % 2 == 0 { (n - 12) / 2 } else { (n - 13) / 2 } as usize;
                    let bytes = payload.get(body..body + len).unwrap_or(&[]).to_vec();
                    body += len;
                    if n % 2 == 0 { Value::Blob(bytes) } else { Value::Text(String::from_utf8_lossy(&bytes).into_owned()) }
                }
                _ => Value::Null,
            })
            .collect()
    }

    /// `(column names in order, rows)` of `name`, found through `sqlite_master`.
    fn table(&self, name: &str) -> Option<(Vec<String>, Vec<Vec<Value>>)> {
        let mut schema = Vec::new();
        self.collect(1, &mut schema, 0);
        let ddl = schema.iter().map(|p| Sqlite::record(p)).find_map(|r| {
            (r.first()?.text()? == "table" && r.get(2)?.text()? == name).then(|| r.get(4)?.text().map(str::to_string))?
        })?;
        let root = schema.iter().map(|p| Sqlite::record(p)).find_map(|r| (r.first()?.text()? == "table" && r.get(2)?.text()? == name).then(|| r.get(3)?.int())?)?;
        let cols = Sqlite::columns(&ddl);
        let mut raw = Vec::new();
        self.collect(root as u32, &mut raw, 0);
        Some((cols, raw.iter().map(|p| Sqlite::record(p)).collect()))
    }

    /// The column names of a `CREATE TABLE name (col type, ...)` statement.
    fn columns(ddl: &str) -> Vec<String> {
        let Some(open) = ddl.find('(') else { return Vec::new() };
        let mut depth = 0i32;
        let mut end = ddl.len();
        for (i, c) in ddl[open..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let inner = &ddl[open + 1..end];
        let mut parts = Vec::new();
        let (mut d, mut start) = (0i32, 0);
        for (i, c) in inner.char_indices() {
            match c {
                '(' => d += 1,
                ')' => d -= 1,
                ',' if d == 0 => {
                    parts.push(&inner[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        parts.push(&inner[start..]);
        parts
            .into_iter()
            .filter_map(|p| {
                let p = p.trim().trim_start_matches('"').trim_start_matches('`');
                let name: String = p.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                (!name.is_empty() && !name.eq_ignore_ascii_case("primary") && !name.eq_ignore_ascii_case("unique")).then_some(name)
            })
            .collect()
    }

    fn column<'a>(cols: &[String], row: &'a [Value], name: &str) -> Option<&'a Value> {
        cols.iter().position(|c| c.eq_ignore_ascii_case(name)).and_then(|i| row.get(i))
    }
}

// ---- The PKCS#12 Appendix B key derivation (SHA-1 based) ------------------

fn sha1(d: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, d).as_ref().to_vec()
}

/// RFC 7292 Appendix B.2: a diversifier byte `id`, iterated hashing with
/// `salt` and `password` folded in, `n` bytes of output. `password` is
/// empty here (no primary password): the BMPString (UTF-16BE) encoding of
/// an empty string is just its null terminator, two zero bytes.
fn pkcs12_pbe(password: &[u8], salt: &[u8], iterations: u32, id: u8, n: usize) -> Vec<u8> {
    const V: usize = 64;
    let d = vec![id; V];
    let fill = |s: &[u8]| -> Vec<u8> {
        if s.is_empty() {
            return Vec::new();
        }
        let len = s.len().div_ceil(V) * V;
        s.iter().cycle().take(len).copied().collect()
    };
    let mut i = fill(salt);
    i.extend(fill(password));
    if i.is_empty() {
        i = vec![0u8; V];
    }
    let mut out = Vec::with_capacity(n + 20);
    while out.len() < n {
        let mut a = sha1(&[d.as_slice(), i.as_slice()].concat());
        for _ in 1..iterations.max(1) {
            a = sha1(&a);
        }
        out.extend_from_slice(&a);
        let b: Vec<u8> = a.iter().cycle().take(V).copied().collect();
        for chunk in i.chunks_mut(V) {
            let mut carry = 0u16;
            for k in (0..chunk.len()).rev() {
                let sum = chunk[k] as u16 + b[k] as u16 + carry;
                chunk[k] = sum as u8;
                carry = sum >> 8;
            }
        }
    }
    out.truncate(n);
    out
}

fn des3_cbc_decrypt(key: &[u8], iv: &[u8], ct: &[u8]) -> Option<Vec<u8>> {
    if key.len() != 24 || iv.len() != 8 || ct.is_empty() || !ct.len().is_multiple_of(8) {
        return None;
    }
    let dec = cbc::Decryptor::<des::TdesEde3>::new_from_slices(key, iv).ok()?;
    dec.decrypt_padded_vec::<Pkcs7>(ct).ok()
}

fn aes256_cbc_decrypt(key: &[u8], iv: &[u8], ct: &[u8]) -> Option<Vec<u8>> {
    if key.len() != 32 || iv.len() != 16 || ct.is_empty() || !ct.len().is_multiple_of(16) {
        return None;
    }
    let dec = cbc::Decryptor::<aes::Aes256>::new_from_slices(key, iv).ok()?;
    dec.decrypt_padded_vec::<Pkcs7>(ct).ok()
}

fn pbkdf2_sha256_pw(password: &[u8], salt: &[u8], iterations: u32, n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    let iters = std::num::NonZeroU32::new(iterations.max(1)).unwrap();
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, iters, salt, password, &mut out);
    out
}

/// Tries both ways NSS is known to combine key and IV for the legacy 3DES
/// derivation (one 32-byte pass under `id=1`, or two passes under `id=1`/`id=2`)
/// since which one is used is the least certain part of this reader; the
/// caller's own check of the cleartext is what actually decides.
fn des3_wrapped(global_salt: &[u8], salt: &[u8], iterations: u32, ct: &[u8]) -> Option<Vec<u8>> {
    let pw = sha1(global_salt);
    let combined = pkcs12_pbe(&pw, salt, iterations, 1, 32);
    if let Some(c) = des3_cbc_decrypt(&combined[..24], &combined[24..32], ct) {
        return Some(c);
    }
    let key = pkcs12_pbe(&pw, salt, iterations, 1, 24);
    let iv = pkcs12_pbe(&pw, salt, iterations, 2, 8);
    des3_cbc_decrypt(&key, &iv, ct)
}

/// Parses the `SEQUENCE{SEQUENCE{OID,params},OCTETSTRING}` shape `metaData`
/// and `nssPrivate` use, and decrypts it with no master password (its
/// effective key material is `sha1(globalSalt)`), whichever algorithm it
/// names.
fn decrypt_wrapped(der: &Der, global_salt: &[u8]) -> Option<Vec<u8>> {
    let outer = der.seq()?;
    let alg = outer.first()?.seq()?;
    let oid = alg.first()?.oid()?;
    let ct = outer.get(1)?.octets()?;
    if oid == OID_PBE_SHA1_3DES {
        let params = alg.get(1)?.seq()?;
        let salt = params.first()?.octets()?;
        let iterations = params.get(1)?.int()? as u32;
        des3_wrapped(global_salt, salt, iterations, ct)
    } else if oid == OID_PBES2 {
        let params = alg.get(1)?.seq()?;
        let kdf = params.first()?.seq()?;
        let kdf_params = kdf.get(1)?.seq()?;
        let salt = kdf_params.first()?.octets()?;
        let iterations = kdf_params.get(1)?.int()? as u32;
        let scheme = params.get(1)?.seq()?;
        if scheme.first()?.oid()? != OID_AES256_CBC {
            return None;
        }
        let iv_content = scheme.get(1)?.octets()?;
        // NSS's own DER encoder writes the 16-byte AES-CBC IV as though it
        // were a nested OCTET STRING of 14 bytes (a long-known NSS encoding
        // quirk): the real IV is that element's own tag and short-form
        // length byte, `04 0e`, followed by its 14 content bytes.
        if iv_content.len() != 14 {
            return None;
        }
        let mut iv = vec![0x04, 0x0e];
        iv.extend_from_slice(iv_content);
        let key = pbkdf2_sha256_pw(&sha1(global_salt), salt, iterations, 32);
        aes256_cbc_decrypt(&key, &iv, ct)
    } else {
        None
    }
}

/// `nssPrivate`'s `CKA_VALUE`-shaped blobs decrypt to the key that
/// `logins.json`'s entries are encrypted with directly (no further PBE: the
/// `AlgorithmIdentifier`'s "params" there is the plain IV).
fn decrypt_direct(der: &Der, key: &[u8]) -> Option<Vec<u8>> {
    let outer = der.seq()?;
    // `SEQUENCE { OCTET STRING (unused), AlgorithmIdentifier { OID, IV },
    // OCTET STRING ciphertext }`: unlike the wrapped-key shape, this one's
    // own IV is a plain 16-byte octet string, no 14-byte quirk.
    let alg = outer.get(1)?.seq()?;
    let oid = alg.first()?.oid()?;
    let iv = alg.get(1)?.octets()?;
    let ct = outer.get(2)?.octets()?;
    if oid == OID_DES_EDE3_CBC {
        des3_cbc_decrypt(key, iv, ct)
    } else if oid == OID_AES256_CBC {
        aes256_cbc_decrypt(key, iv, ct)
    } else {
        None
    }
}

/// Every blob of `nssPrivate`, in no particular column: which one is the
/// actual master key is decided by the caller trying each against a known
/// login, never assumed from a column's name.
fn candidate_keys(db: &Sqlite, global_salt: &[u8]) -> Vec<Vec<u8>> {
    let Some((cols, rows)) = db.table("nssPrivate") else { return Vec::new() };
    let mut out = Vec::new();
    for row in &rows {
        for (i, v) in row.iter().enumerate() {
            let Value::Blob(b) = v else { continue };
            if cols.get(i).is_some_and(|c| c.eq_ignore_ascii_case("id")) {
                continue;
            }
            if let Some(der) = der_parse(b) {
                if let Some(clear) = decrypt_wrapped(&der, global_salt) {
                    if clear.len() == 24 || clear.len() == 32 {
                        out.push(clear);
                    }
                }
            }
        }
    }
    out
}

#[derive(serde::Deserialize)]
struct LoginsFile {
    logins: Vec<LoginEntry>,
}

#[derive(serde::Deserialize)]
struct LoginEntry {
    hostname: String,
    #[serde(rename = "encryptedUsername")]
    encrypted_username: String,
    #[serde(rename = "encryptedPassword")]
    encrypted_password: String,
}

fn decrypt_field(b64: &str, key: &[u8]) -> Option<String> {
    let bytes = crate::util::b64_decode(b64.as_bytes());
    let der = der_parse(&bytes)?;
    let clear = decrypt_direct(&der, key)?;
    String::from_utf8(clear).ok()
}

/// The accounts Betterbird has saved a password for, in `profile` (a
/// directory with `key4.db` and `logins.json`), with no primary password.
pub fn recover(profile: &Path) -> Result<Vec<Credential>, Reason> {
    let key4 = profile.join("key4.db");
    let logins = profile.join("logins.json");
    if !key4.is_file() || !logins.is_file() {
        return Err(Reason::NoFiles);
    }
    let raw = std::fs::read(&key4).map_err(|e| Reason::Unsupported(e.to_string()))?;
    let db = Sqlite::open(raw).ok_or_else(|| Reason::Unsupported("key4.db: not an SQLite file".into()))?;
    let (cols, rows) = db.table("metaData").ok_or(Reason::NotEmpty)?;
    let row = rows.iter().find(|r| Sqlite::column(&cols, r, "id").and_then(Value::text) == Some("password")).ok_or(Reason::NotEmpty)?;
    let item2 = Sqlite::column(&cols, row, "item2").and_then(Value::blob).ok_or(Reason::NotEmpty)?;
    let item1 = Sqlite::column(&cols, row, "item1").and_then(Value::blob).ok_or(Reason::NotEmpty)?;
    let der = der_parse(item2).ok_or(Reason::NotEmpty)?;
    let check = decrypt_wrapped(&der, item1).ok_or(Reason::NotEmpty)?;
    if check != b"password-check" {
        return Err(Reason::NotEmpty);
    }

    let text = std::fs::read_to_string(&logins).map_err(|e| Reason::Unsupported(e.to_string()))?;
    let file: LoginsFile = serde_json::from_str(&text).map_err(|_| Reason::Unsupported("logins.json: unreadable".into()))?;
    if file.logins.is_empty() {
        return Ok(Vec::new());
    }
    for key in candidate_keys(&db, item1) {
        let mut out = Vec::new();
        let mut all_ok = true;
        for l in &file.logins {
            match (decrypt_field(&l.encrypted_username, &key), decrypt_field(&l.encrypted_password, &key)) {
                (Some(username), Some(password)) => out.push(Credential { origin: l.hostname.clone(), username, password }),
                _ => {
                    all_ok = false;
                    break;
                }
            }
        }
        if all_ok && !out.is_empty() {
            return Ok(out);
        }
    }
    Err(Reason::Unsupported("le password non si sono decifrate con nessuna delle chiavi trovate".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- a synthetic profile, to test the reader without ever touching a
    // real one: builds the same shapes `recover` expects (encrypts "the
    // NSS way" to prove the DER and SQLite reading, not that this matches
    // a real NSS build byte for byte).

    fn der_len_enc(out: &mut Vec<u8>, len: usize) {
        if len < 128 {
            out.push(len as u8);
        } else {
            let b = len.to_be_bytes();
            let s = b.iter().position(|&x| x != 0).unwrap_or(7);
            out.push(0x80 | (8 - s) as u8);
            out.extend_from_slice(&b[s..]);
        }
    }

    fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        der_len_enc(&mut out, content.len());
        out.extend_from_slice(content);
        out
    }

    fn seq(items: &[Vec<u8>]) -> Vec<u8> {
        tlv(0x30, &items.concat())
    }

    fn oid(b: &[u8]) -> Vec<u8> {
        tlv(0x06, b)
    }

    fn octets(b: &[u8]) -> Vec<u8> {
        tlv(0x04, b)
    }

    fn int(v: i64) -> Vec<u8> {
        let mut b = v.to_be_bytes().to_vec();
        while b.len() > 1 && b[0] == 0 && b[1] & 0x80 == 0 {
            b.remove(0);
        }
        tlv(0x02, &b)
    }

    fn des3_encrypt(key: &[u8], iv: &[u8], pt: &[u8]) -> Vec<u8> {
        use cbc::cipher::BlockModeEncrypt;
        let enc = cbc::Encryptor::<des::TdesEde3>::new_from_slices(key, iv).unwrap();
        enc.encrypt_padded_vec::<Pkcs7>(pt)
    }

    fn wrap_3des(global_salt: &[u8], salt: &[u8], iterations: u32, plain: &[u8]) -> Vec<u8> {
        let pw = sha1(global_salt);
        let combined = pkcs12_pbe(&pw, salt, iterations, 1, 32);
        let ct = des3_encrypt(&combined[..24], &combined[24..32], plain);
        seq(&[seq(&[oid(&OID_PBE_SHA1_3DES), seq(&[octets(salt), int(iterations as i64)])]), octets(&ct)])
    }

    fn direct_3des(key: &[u8], iv: &[u8], plain: &[u8]) -> Vec<u8> {
        let ct = des3_encrypt(key, iv, plain);
        seq(&[octets(iv), seq(&[oid(&OID_DES_EDE3_CBC), octets(iv)]), octets(&ct)])
    }

    // ---- a tiny SQLite writer, one page per table, cells placed in order.

    fn varint_enc(mut v: u64, out: &mut Vec<u8>) {
        let mut groups = Vec::new();
        loop {
            groups.push((v & 0x7f) as u8);
            v >>= 7;
            if v == 0 {
                break;
            }
        }
        groups.reverse();
        let n = groups.len();
        for (i, g) in groups.into_iter().enumerate() {
            out.push(if i + 1 < n { g | 0x80 } else { g });
        }
    }

    enum Col {
        Text(String),
        Blob(Vec<u8>),
        Int(i64),
    }

    fn record(cols: &[Col]) -> Vec<u8> {
        let mut types = Vec::new();
        let mut body = Vec::new();
        for c in cols {
            match c {
                Col::Text(s) => {
                    varint_enc((s.len() * 2 + 13) as u64, &mut types);
                    body.extend_from_slice(s.as_bytes());
                }
                Col::Blob(b) => {
                    varint_enc((b.len() * 2 + 12) as u64, &mut types);
                    body.extend_from_slice(b);
                }
                Col::Int(v) => {
                    varint_enc(1, &mut types);
                    body.push(*v as u8);
                }
            }
        }
        let mut header = Vec::new();
        varint_enc(0, &mut header); // placeholder, fixed below
        let hlen = header.len() + types.len();
        header.clear();
        varint_enc(hlen as u64, &mut header);
        [header, types, body].concat()
    }

    fn leaf_page(page_size: usize, rows: &[(i64, Vec<u8>)], file_header: bool) -> Vec<u8> {
        let mut page = vec![0u8; page_size];
        let hdr = if file_header { 100 } else { 0 };
        page[hdr] = 0x0d;
        page[hdr + 3..hdr + 5].copy_from_slice(&(rows.len() as u16).to_be_bytes());
        let mut ptrs = Vec::new();
        let mut at = hdr + 8 + 2 * rows.len();
        for (rowid, payload) in rows {
            let mut cell = Vec::new();
            varint_enc(payload.len() as u64, &mut cell);
            varint_enc(*rowid as u64, &mut cell);
            cell.extend_from_slice(payload);
            ptrs.push(at as u16);
            page[at..at + cell.len()].copy_from_slice(&cell);
            at += cell.len();
        }
        for (i, p) in ptrs.into_iter().enumerate() {
            page[hdr + 8 + 2 * i..hdr + 10 + 2 * i].copy_from_slice(&p.to_be_bytes());
        }
        page
    }

    /// `metaData` on page 2, `nssPrivate` on page 3; page 1 is the schema.
    fn build_key4(meta_row: Vec<u8>, private_rows: Vec<Vec<u8>>) -> Vec<u8> {
        const PS: usize = 4096;
        // rootpage as a plain INTEGER column: use the 1-byte/varint serial directly.
        let schema_rows: Vec<(i64, Vec<u8>)> = [1i64, 2i64]
            .into_iter()
            .zip([2i64, 3i64])
            .map(|(rid, root)| {
                let name = if root == 2 { "metaData" } else { "nssPrivate" };
                let sql = if root == 2 { "CREATE TABLE metaData (id TEXT PRIMARY KEY, item1 BLOB, item2 BLOB)" } else { "CREATE TABLE nssPrivate (id INTEGER PRIMARY KEY, a11 BLOB, a102 BLOB)" };
                let mut types = Vec::new();
                let mut body = Vec::new();
                let text_col = |s: &str, types: &mut Vec<u8>, body: &mut Vec<u8>| {
                    varint_enc((s.len() * 2 + 13) as u64, types);
                    body.extend_from_slice(s.as_bytes());
                };
                text_col("table", &mut types, &mut body);
                text_col(name, &mut types, &mut body);
                text_col(name, &mut types, &mut body);
                // rootpage: small positive int fits in 1 byte (serial type 1).
                varint_enc(1, &mut types);
                body.push(root as u8);
                text_col(sql, &mut types, &mut body);
                let mut header = Vec::new();
                varint_enc(0, &mut header);
                let hlen = header.len() + types.len();
                header.clear();
                varint_enc(hlen as u64, &mut header);
                (rid, [header, types, body].concat())
            })
            .collect();
        let mut page1 = leaf_page(PS, &schema_rows, true);
        // file header
        page1[0..16].copy_from_slice(b"SQLite format 3\0");
        page1[16..18].copy_from_slice(&(PS as u16).to_be_bytes());
        page1[56..60].copy_from_slice(&1u32.to_be_bytes()); // UTF-8
        let page2 = leaf_page(PS, &[(1, meta_row)], false);
        let private: Vec<(i64, Vec<u8>)> = private_rows.into_iter().enumerate().map(|(i, r)| (i as i64 + 1, r)).collect();
        let page3 = leaf_page(PS, &private, false);
        [page1, page2, page3].concat()
    }

    #[test]
    fn a_synthetic_profile_is_read_and_its_login_decrypted() {
        let global_salt = b"theglobalsalt012345".to_vec();
        let salt = b"abcdefgh12345678".to_vec();
        let iterations = 1u32;
        let meta_item2 = wrap_3des(&global_salt, &salt, iterations, b"password-check");
        let meta_row = record(&[Col::Text("password".into()), Col::Blob(global_salt.clone()), Col::Blob(meta_item2)]);

        let pw = sha1(&global_salt);
        let combined = pkcs12_pbe(&pw, b"keysalt1", 2, 1, 32);
        let master_key = &combined[..24]; // a 24-byte "master key", wrapped below
        let wrapped = wrap_3des(&global_salt, b"keysalt1", 2, master_key);
        let private_row = record(&[Col::Int(1), Col::Blob(wrapped), Col::Blob(b"ignored".to_vec())]);

        let db = build_key4(meta_row, vec![private_row]);

        let dir = std::env::temp_dir().join(format!("mail-nss-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("key4.db"), &db).unwrap();

        let iv = b"IVBYTES8".to_vec();
        let user_enc = direct_3des(master_key, &iv, b"anna@example.org");
        let pass_enc = direct_3des(master_key, &iv, b"s3cret!");
        let logins = serde_json::json!({
            "logins": [{
                "hostname": "imap://imap.example.org",
                "encryptedUsername": crate::util::b64_encode(&user_enc),
                "encryptedPassword": crate::util::b64_encode(&pass_enc),
            }]
        });
        std::fs::write(dir.join("logins.json"), logins.to_string()).unwrap();

        let creds = recover(&dir).unwrap();
        assert_eq!(creds.len(), 1);
        assert_eq!((creds[0].origin.as_str(), creds[0].username.as_str(), creds[0].password.as_str()), ("imap://imap.example.org", "anna@example.org", "s3cret!"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_profile_with_no_matching_key_reports_not_empty() {
        let dir = std::env::temp_dir().join(format!("mail-nss-test-primary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wrong = wrap_3des(b"globalsaltx", b"somesalt", 1, b"not the right check value");
        let meta_row = record(&[Col::Text("password".into()), Col::Blob(b"globalsaltx".to_vec()), Col::Blob(wrong)]);
        let db = build_key4(meta_row, vec![]);
        std::fs::write(dir.join("key4.db"), &db).unwrap();
        std::fs::write(dir.join("logins.json"), "{\"logins\":[]}").unwrap();
        assert_eq!(recover(&dir), Err(Reason::NotEmpty));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_files_is_reported_plainly() {
        let dir = std::env::temp_dir().join(format!("mail-nss-test-none-{}", std::process::id()));
        assert_eq!(recover(&dir), Err(Reason::NoFiles));
    }
}
