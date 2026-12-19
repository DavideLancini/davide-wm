//! Search over the notes: titles, bodies and tags, in memory. Built from the
//! list the window holds, rebuilt when it changes; a query is a scan of
//! lowercase, accent-free copies of the texts, fast enough per keystroke.

use std::sync::Arc;

use crate::model::Note;

/// Lowercase, with the accents of the Latin letters taken off.
pub fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

struct Doc {
    title: String,
    body: String,
    tags: Vec<String>,
}

pub struct Index {
    docs: Vec<Doc>,
}

impl Index {
    pub fn build(notes: &[Arc<Note>]) -> Index {
        Index { docs: notes.iter().map(|n| Doc { title: fold(&n.title), body: fold(&n.body), tags: n.tags.iter().map(|t| fold(t)).collect() }).collect() }
    }

    /// The positions (in the list the index was built from) of the notes
    /// that have every word of `query`, in the title or the body; `#word`
    /// asks for a tag starting with it. Those with a word in the title come
    /// first, otherwise the list's order stays.
    pub fn query(&self, query: &str) -> Vec<usize> {
        let q = fold(query);
        let terms: Vec<&str> = q.split_whitespace().collect();
        if terms.is_empty() {
            return (0..self.docs.len()).collect();
        }
        let mut hits: Vec<(usize, usize)> = Vec::new();
        for (i, d) in self.docs.iter().enumerate() {
            let mut in_title = 0;
            let all = terms.iter().all(|t| match t.strip_prefix('#') {
                Some(tag) if !tag.is_empty() => d.tags.iter().any(|x| x.starts_with(tag)),
                Some(_) => true,
                None => {
                    let title = d.title.contains(t);
                    in_title += title as usize;
                    title || d.body.contains(t) || d.tags.iter().any(|x| x.contains(t))
                }
            });
            if all {
                hits.push((i, in_title));
            }
        }
        hits.sort_by_key(|(i, t)| (std::cmp::Reverse(*t), *i));
        hits.into_iter().map(|(i, _)| i).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes() -> Vec<Arc<Note>> {
        ["# Spesa\nlatte, pane e caffè #casa\n", "# Riunione\nparlare della spesa con Elisabetta #lavoro\n", "# Città\nuna nota sulla città #viaggi/europa\n"].iter().enumerate().map(|(i, t)| Arc::new(Note::parse(&format!("{i}.md"), t, 0, 0))).collect()
    }

    #[test]
    fn finds_words_in_titles_and_bodies_ignoring_case_and_accents() {
        let i = Index::build(&notes());
        assert_eq!(i.query("spesa"), vec![0, 1]);
        assert_eq!(i.query("CAFFE"), vec![0]);
        assert_eq!(i.query("citta"), vec![2]);
        assert_eq!(i.query("spesa elisabetta"), vec![1]);
        assert_eq!(i.query("zzz"), Vec::<usize>::new());
        assert_eq!(i.query("  "), vec![0, 1, 2]);
    }

    #[test]
    fn hash_words_ask_for_tags() {
        let i = Index::build(&notes());
        assert_eq!(i.query("#lav"), vec![1]);
        assert_eq!(i.query("#viaggi"), vec![2]);
        assert_eq!(i.query("spesa #casa"), vec![0]);
    }
}
