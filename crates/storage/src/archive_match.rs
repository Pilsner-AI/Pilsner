//! Archived workspace search as defined by the pinned Paseo text matcher.

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    Word,
    Inside,
    Scattered,
}

/// An empty result means the workspace names match on their own. Otherwise,
/// rank matching agents by class, with their input order breaking ties.
pub(crate) fn matching_agents(
    query: &str,
    names: &[&str],
    agents: &[(&str, &str, &str)],
) -> Option<Vec<usize>> {
    let normalized = query.to_lowercase();
    let tokens: Vec<Vec<u16>> = normalized
        .split(|ch| js_space(ch as u32))
        .filter(|token| !token.is_empty())
        .map(|token| token.encode_utf16().collect())
        .collect();
    let names: Vec<_> = names.iter().map(|name| units(name)).collect();
    let own: Vec<_> = tokens
        .iter()
        .map(|token| names.iter().filter_map(|name| classify(token, name)).min())
        .collect();
    if own.iter().all(Option::is_some) {
        return Some(Vec::new());
    }

    let mut matched: [Vec<usize>; 3] = Default::default();
    for (index, (_, title, _)) in agents.iter().enumerate() {
        let title = units(title);
        let mut worst = Class::Word;
        let found = tokens.iter().zip(&own).all(|(token, own)| {
            let best = own.iter().copied().chain(classify(token, &title)).min();
            if let Some(class) = best {
                worst = worst.max(class);
            }
            best.is_some()
        });
        if found {
            matched[worst as usize].push(index);
        }
    }
    let matched: Vec<_> = matched.into_iter().flatten().collect();
    (!matched.is_empty()).then_some(matched)
}

fn units(value: &str) -> Vec<u16> {
    value.to_lowercase().encode_utf16().collect()
}

fn js_space(ch: u32) -> bool {
    matches!(ch, 0x09..=0x0D | 0x20 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000 | 0xFEFF)
}

fn ascii_word(ch: u16) -> bool {
    u8::try_from(ch).is_ok_and(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
}

fn classify(query: &[u16], field: &[u16]) -> Option<Class> {
    let mut inside = false;
    for (i, window) in field.windows(query.len()).enumerate() {
        if window == query {
            if i == 0 || !ascii_word(field[i - 1]) {
                return Some(Class::Word);
            }
            inside = true;
        }
    }
    if inside {
        return Some(Class::Inside);
    }

    let mut next = 0;
    for &ch in field {
        if js_space(ch.into()) {
            next = 0;
        } else if query[next] == ch {
            next += 1;
            if next == query.len() {
                return Some(Class::Scattered);
            }
        }
    }

    let budget = match query.len() {
        0..=3 => return None,
        4..=7 => 1,
        _ => 2,
    };
    field
        .split(|ch| !ascii_word(*ch))
        .filter(|word| !word.is_empty())
        .any(|word| {
            [word.len(), query.len(), query.len() + budget]
                .into_iter()
                .any(|len| {
                    let candidate = &word[..len.min(word.len())];
                    if query.len() == 4 {
                        transposition(query, candidate)
                    } else {
                        edit_within(query, candidate, budget)
                    }
                })
        })
        .then_some(Class::Scattered)
}

fn transposition(a: &[u16], b: &[u16]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let Some(i) = a.iter().zip(b).position(|(x, y)| x != y) else {
        return false;
    };
    i + 1 < a.len() && a[i] == b[i + 1] && a[i + 1] == b[i] && a[i + 2..] == b[i + 2..]
}

fn edit_within(query: &[u16], word: &[u16], budget: usize) -> bool {
    if query.len().abs_diff(word.len()) > budget {
        return false;
    }
    let miss = budget + 1;
    let mut older = vec![miss; word.len() + 1];
    let mut previous: Vec<_> = (0..=word.len()).map(|n| n.min(miss)).collect();
    let mut current = older.clone();
    for i in 1..=query.len() {
        // Only the diagonal band can still reach the allowed distance.
        let start = i.saturating_sub(budget).max(1);
        let end = (i + budget).min(word.len());
        current[start - 1] = if start == 1 { i.min(miss) } else { miss };
        if end < word.len() {
            current[end + 1] = miss;
        }
        let mut best = current[start - 1];
        for j in start..=end {
            let mut distance = (previous[j - 1] + usize::from(query[i - 1] != word[j - 1]))
                .min(previous[j] + 1)
                .min(current[j - 1] + 1);
            if i > 1 && j > 1 && query[i - 1] == word[j - 2] && query[i - 2] == word[j - 1] {
                distance = distance.min(older[j - 2] + 1);
            }
            current[j] = distance;
            best = best.min(distance);
        }
        if best > budget {
            return false;
        }
        std::mem::swap(&mut older, &mut previous);
        std::mem::swap(&mut previous, &mut current);
    }
    previous[word.len()] <= budget
}

#[cfg(test)]
mod tests {
    use super::matching_agents;

    #[test]
    fn separates_workspace_only_hits_from_agent_hits_and_misses() {
        let names = ["Billing dashboard", "paseo", "main"];
        let agents = [
            ("receipts", "Notes", "audit"),
            ("second", "Invoice audit", "codex"),
        ];
        assert_eq!(
            matching_agents(" BILLING\u{feff}Main ", &names, &agents),
            Some(vec![])
        );
        assert_eq!(
            matching_agents("billing audit", &names, &agents),
            Some(vec![1])
        );
        assert_eq!(matching_agents("receipts", &names, &agents), None);
        assert_eq!(matching_agents("notes invoice", &names, &agents), None);
        assert_eq!(matching_agents("\t", &[], &[]), Some(vec![]));
    }

    #[test]
    fn ranks_the_loosest_token_and_breaks_ties_by_input_order() {
        let agents = [
            ("0", "a-u-d-i-t report", "codex"),
            ("1", "Reaudit report", "codex"),
            ("2", "Audit report", "codex"),
            ("3", "Report on audits", "codex"),
        ];
        assert_eq!(
            matching_agents("audit report", &[], &agents),
            Some(vec![2, 3, 1, 0])
        );
    }

    #[test]
    fn uses_the_pinned_typo_budgets_and_word_local_subsequences() {
        let names = [
            "Main",
            "configuration",
            "Label as Design",
            "paseo-babysit",
            "abcdefgh",
        ];
        for query in ["mian", "confug", "pasbab", "abxxefgh"] {
            assert_eq!(matching_agents(query, &names, &[]), Some(vec![]), "{query}");
        }
        for query in ["mail", "labdes", "abxxxfgx"] {
            assert_eq!(matching_agents(query, &names, &[]), None, "{query}");
        }
        assert_eq!(matching_agents("\u{e9}", &["\u{c9}"], &[]), Some(vec![]));
    }
}
