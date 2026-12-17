//! Phone numbers and addresses in the one form the book compares them in.

/// The country code the book assumes for a number written without one.
pub const DEFAULT_COUNTRY: &str = "39";

/// A phone number as E.164 (`+393331234567`): a `+` or `00` prefix gives the
/// country, else `country` is assumed. A national trunk `0` is dropped except
/// in Italy, where landlines keep it. Text that is not a number (a short code,
/// letters) comes back trimmed and unchanged, which `is_e164` tells apart.
pub fn normalise(raw: &str, country: &str) -> String {
    let raw = raw.trim();
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    let full = if raw.starts_with('+') {
        digits
    } else if let (true, Some(rest)) = (raw.starts_with("00"), digits.strip_prefix("00")) {
        rest.to_string()
    } else {
        let national = if country != "39" { digits.trim_start_matches('0') } else { digits.as_str() };
        format!("{country}{national}")
    };
    let has_letters = raw.chars().any(|c| c.is_alphabetic());
    if has_letters || !(8..=15).contains(&full.len()) || full.starts_with('0') {
        return raw.to_string();
    }
    format!("+{full}")
}

pub fn is_e164(s: &str) -> bool {
    s.strip_prefix('+').is_some_and(|d| (8..=15).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit()))
}

/// An E.164 number written for people: `+39 333 123 4567`.
pub fn pretty(e164: &str) -> String {
    if !is_e164(e164) {
        return e164.to_string();
    }
    let d = &e164[1..];
    if let Some(n) = d.strip_prefix("39") {
        let (a, b) = n.split_at(n.len().min(3));
        let (b, c) = b.split_at(b.len().min(3));
        return ["+39".to_string(), a.into(), b.into(), c.into()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    }
    e164.to_string()
}

pub fn email(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// The number of a WhatsApp JID (`393331234567@s.whatsapp.net`), when it is
/// a phone number: `lid`s and groups have none.
pub fn from_jid(jid: &str) -> Option<String> {
    let (user, server) = jid.split_once('@')?;
    let user = user.split(':').next()?;
    (server == "s.whatsapp.net" && user.bytes().all(|b| b.is_ascii_digit())).then(|| format!("+{user}")).filter(|p| is_e164(p))
}

/// The JID of a number.
pub fn to_jid(e164: &str) -> String {
    format!("{}@s.whatsapp.net", e164.trim_start_matches('+'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_one_way() {
        let n = |s: &str| normalise(s, DEFAULT_COUNTRY);
        assert_eq!(n("333 123 4567"), "+393331234567");
        assert_eq!(n("+39 333-123-4567"), "+393331234567");
        assert_eq!(n("0039 333 1234567"), "+393331234567");
        assert_eq!(n("(02) 1234 5678"), "+390212345678");
        assert_eq!(n("+1 (415) 555-2671"), "+14155552671");
        assert_eq!(normalise("020 7946 0958", "44"), "+442079460958");
    }

    #[test]
    fn what_is_not_a_number_stays_as_it_was() {
        assert_eq!(normalise(" 4242 ", DEFAULT_COUNTRY), "4242");
        assert_eq!(normalise("1-800-FLOWERS", DEFAULT_COUNTRY), "1-800-FLOWERS");
        assert!(!is_e164("4242"));
        assert!(is_e164("+393331234567"));
    }

    #[test]
    fn jids_carry_numbers_only_for_people() {
        assert_eq!(from_jid("393331234567@s.whatsapp.net").as_deref(), Some("+393331234567"));
        assert_eq!(from_jid("393331234567:12@s.whatsapp.net").as_deref(), Some("+393331234567"));
        assert_eq!(from_jid("108366907089011:21@lid"), None);
        assert_eq!(from_jid("1203@g.us"), None);
        assert_eq!(to_jid("+393331234567"), "393331234567@s.whatsapp.net");
    }

    #[test]
    fn pretty_groups_italian_numbers() {
        assert_eq!(pretty("+393331234567"), "+39 333 123 4567");
        assert_eq!(pretty("+14155552671"), "+14155552671");
    }
}
