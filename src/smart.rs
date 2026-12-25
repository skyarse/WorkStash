use crate::{library::Library, model::EntrySummary};
use std::collections::HashSet;

fn swap(s: &str) -> String {
    let a = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`";
    let b = "йцукенгшщзхъфывапролджэячсмитьбюё";
    s.chars()
        .map(|c| {
            a.chars()
                .zip(b.chars())
                .find_map(|(x, y)| {
                    if x == c {
                        Some(y)
                    } else if y == c {
                        Some(x)
                    } else {
                        None
                    }
                })
                .unwrap_or(c)
        })
        .collect()
}

fn near(a: &str, b: &str) -> bool {
    let mut x = a.chars().peekable();
    let mut y = b.chars().peekable();
    let (n, m) = (a.chars().count(), b.chars().count());
    if n < 4 || n.abs_diff(m) > 1 {
        return false;
    }
    let mut changed = false;
    while let (Some(&l), Some(&r)) = (x.peek(), y.peek()) {
        if l == r {
            x.next();
            y.next();
            continue;
        }
        if changed {
            return false;
        }
        changed = true;
        if n >= m {
            x.next();
        }
        if n <= m {
            y.next();
        }
        if n == m && x.peek() == Some(&r) && y.peek() == Some(&l) {
            x.next();
            y.next();
        }
    }
    !changed || (x.next().is_none() && y.next().is_none())
}

pub fn search(
    lib: &Library,
    entries: &[EntrySummary],
    sections: &[(i64, String)],
    query: &str,
) -> anyhow::Result<HashSet<i64>> {
    let mut terms = Vec::new();
    let mut filters = Vec::new();
    let lower = query.to_lowercase();
    for token in lower.split_whitespace() {
        if let Some(tag) = token.strip_prefix('#').filter(|s| !s.is_empty()) {
            filters.push(("tag", tag));
        } else if let Some(pair) = token
            .split_once(':')
            .filter(|(k, v)| matches!(*k, "type" | "is" | "section" | "tag") && !v.is_empty())
        {
            filters.push(pair)
        } else {
            terms.push(token)
        }
    }
    let text = terms.join(" ");
    let mut hits = if text.is_empty() {
        entries.iter().map(|e| e.id).collect()
    } else {
        lib.search_ids(&text)?
    };
    let allowed = |e: &EntrySummary| {
        filters.iter().all(|&(key, v)| match key {
            "type" => {
                e.kind.as_db_str()
                    == match v {
                        "password" | "access" => "credential",
                        "code" => "snippet",
                        _ => v,
                    }
            }
            "tag" => e.tags.iter().any(|t| t.to_lowercase() == v),
            "section" => sections
                .iter()
                .any(|(id, name)| *id == e.section && name.to_lowercase().contains(v)),
            "is" => match v {
                "favorite" => e.favorite,
                "recent" => e.last_used > 0,
                _ => false,
            },
            _ => false,
        })
    };
    let matching: Vec<_> = entries.iter().filter(|e| allowed(e)).collect();
    if !text.is_empty() && !matching.iter().any(|e| hits.contains(&e.id)) && text.len() <= 128 {
        let alt = swap(&text);
        if alt != text {
            hits.extend(lib.search_ids(&alt)?);
        }
        if !matching.iter().any(|e| hits.contains(&e.id)) {
            for e in &matching {
                if e.title
                    .to_lowercase()
                    .split_whitespace()
                    .any(|w| near(&text, w) || near(&alt, w))
                {
                    hits.insert(e.id);
                }
            }
        }
    }
    Ok(matching
        .into_iter()
        .filter(|e| hits.contains(&e.id))
        .map(|e| e.id)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_layout_and_typos() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let section = lib.add_section("Проекты")?;
        let id = lib.save_text(
            None,
            section,
            crate::model::EntryKind::Note,
            "Сервер docker",
            "",
            &["Linux".into()],
        )?;
        let entries = lib.entry_summaries()?;
        for q in ["#linux type:note section:проекты", "cthdth", "dokcer"] {
            assert!(
                search(&lib, &entries, &lib.sections()?, q)?.contains(&id),
                "{q}"
            );
        }
        assert!(search(&lib, &entries, &[], "is:favorite")?.is_empty());
        Ok(())
    }
}
