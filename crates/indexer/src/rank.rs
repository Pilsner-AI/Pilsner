use std::{
    cmp::Ordering,
    collections::{BinaryHeap, HashMap},
    hash::Hash,
};

const MAX_TERMS: usize = 8192;
const MAX_QUERY_TERMS: usize = 16;

pub(crate) struct Index<K> {
    next: u64,
    total_words: usize,
    bytes: usize,
    ids: HashMap<K, u64>,
    documents: HashMap<u64, Document<K>>,
    terms: HashMap<String, HashMap<u64, u16>>,
}

struct Document<K> {
    key: K,
    words: usize,
    text: String,
    terms: Vec<String>,
}

impl<K> Default for Index<K> {
    fn default() -> Self {
        Self {
            next: 0,
            total_words: 0,
            bytes: 0,
            ids: HashMap::new(),
            documents: HashMap::new(),
            terms: HashMap::new(),
        }
    }
}

impl<K: Clone + Ord + Hash> Index<K> {
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn get(&self, key: &K) -> Option<&str> {
        Some(&self.documents.get(self.ids.get(key)?)?.text)
    }

    pub fn remove(&mut self, key: &K) -> bool {
        let Some(id) = self.ids.remove(key) else {
            return false;
        };
        let Some(old) = self.documents.remove(&id) else {
            return false;
        };
        self.total_words -= old.words;
        self.bytes -= old.text.len();
        for term in old.terms {
            if let Some(postings) = self.terms.get_mut(&term) {
                postings.remove(&id);
                if postings.is_empty() {
                    self.terms.remove(&term);
                }
            }
        }
        true
    }

    pub fn put(&mut self, key: K, text: String, indexing_prefix: &str) -> bool {
        if self.get(&key) == Some(&text) {
            return false;
        }
        self.remove(&key);
        let id = self.next;
        self.next += 1;
        let mut frequencies: HashMap<String, u16> = HashMap::new();
        let mut words = 0;
        for token in words_of(indexing_prefix)
            .chain(words_of(&text))
            .take(MAX_TERMS)
        {
            let count = frequencies.entry(token).or_default();
            *count = count.saturating_add(1);
            words += 1;
        }
        self.total_words += words;
        self.bytes += text.len();
        for (term, count) in &frequencies {
            self.terms
                .entry(term.clone())
                .or_default()
                .insert(id, *count);
        }
        self.ids.insert(key.clone(), id);
        self.documents.insert(
            id,
            Document {
                key,
                words,
                text,
                terms: frequencies.into_keys().collect(),
            },
        );
        true
    }

    pub fn search(
        &self,
        query: &str,
        limit: usize,
        accept: impl Fn(&K) -> bool,
    ) -> Vec<(&K, f64, String)> {
        let mut terms: Vec<_> = words_of(query).take(MAX_QUERY_TERMS).collect();
        terms.sort_unstable();
        terms.dedup();
        if terms.is_empty() || limit == 0 {
            return Vec::new();
        }
        let Some(mut postings) = terms
            .iter()
            .map(|t| self.terms.get(t))
            .collect::<Option<Vec<_>>>()
        else {
            return Vec::new();
        };
        postings.sort_unstable_by_key(|p| p.len());
        let population = self.documents.len().max(1) as f64;
        let avg = (self.total_words as f64 / population).max(1.0);
        let smallest = postings[0];
        let ordered = postings
            .into_iter()
            .map(|p| {
                let frequency = p.len() as f64;
                let idf = (1.0 + (population - frequency + 0.5) / (frequency + 0.5)).ln();
                (p, idf)
            })
            .collect::<Vec<_>>();
        let mut best = BinaryHeap::with_capacity(limit + 1);
        for id in smallest.keys() {
            let document = &self.documents[id];
            if !accept(&document.key) {
                continue;
            }
            let len_factor = 1.2 * (0.25 + 0.75 * document.words as f64 / avg);
            let mut score = 0.0;
            let mut all = true;
            for (posting, idf) in &ordered {
                let Some(count) = posting.get(id).map(|n| f64::from(*n)) else {
                    all = false;
                    break;
                };
                score += idf * count * 2.2 / (count + len_factor);
            }
            if all {
                push_best(
                    &mut best,
                    Ranked {
                        key: &document.key,
                        score,
                    },
                    limit,
                );
            }
        }
        best.into_sorted_vec()
            .into_iter()
            .map(|Ranked { key, score }| {
                (
                    key,
                    score,
                    snippet(self.get(key).unwrap_or_default(), &terms),
                )
            })
            .collect()
    }
}

pub(crate) fn words_of(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(str::to_lowercase)
}

pub(crate) struct Ranked<'a, K> {
    pub key: &'a K,
    pub score: f64,
}

impl<K: Ord> Ord for Ranked<'_, K> {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.key.cmp(other.key))
    }
}
impl<K: Ord> PartialOrd for Ranked<'_, K> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<K: Ord> PartialEq for Ranked<'_, K> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl<K: Ord> Eq for Ranked<'_, K> {}

pub(crate) fn push_best<'a, K: Ord>(
    heap: &mut BinaryHeap<Ranked<'a, K>>,
    hit: Ranked<'a, K>,
    limit: usize,
) {
    if heap.len() < limit {
        heap.push(hit);
    } else if heap.peek().is_some_and(|worst| hit < worst.clone_ranked()) {
        heap.pop();
        heap.push(hit);
    }
}

impl<'a, K> Ranked<'a, K> {
    fn clone_ranked(&self) -> Self {
        Self {
            key: self.key,
            score: self.score,
        }
    }
}

fn snippet(text: &str, terms: &[String]) -> String {
    let line = text
        .lines()
        .find(|line| {
            let lowercase = line.to_lowercase();
            terms.iter().any(|term| lowercase.contains(term))
        })
        .unwrap_or_else(|| text.lines().next().unwrap_or_default());
    line.chars().take(240).collect()
}
