use crate::{
    i18n::{tr, Lang},
    model::{EntryKind, EntrySummary},
};
use std::collections::{BTreeSet, HashSet};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Scope {
    #[default]
    All,
    Favorites,
    Recent,
    Trash,
    Section(i64),
}

impl Scope {
    pub fn section(self) -> Option<i64> {
        match self {
            Self::Section(id) => Some(id),
            _ => None,
        }
    }

    fn includes(self, entry: &EntrySummary) -> bool {
        match self {
            Self::All => true,
            Self::Favorites => entry.favorite,
            Self::Recent => entry.last_used > 0,
            Self::Trash => false,
            Self::Section(id) => entry.section == id,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sort {
    #[default]
    Updated,
    Newest,
    Oldest,
    Title,
    Manual,
}

impl Sort {
    pub const OPTIONS: [Self; 5] = [
        Self::Updated,
        Self::Newest,
        Self::Oldest,
        Self::Title,
        Self::Manual,
    ];

    pub fn label_for(self, lang: Lang) -> &'static str {
        let key = match self {
            Self::Updated => "sort.updated",
            Self::Newest => "sort.newest",
            Self::Oldest => "sort.oldest",
            Self::Manual => "desk.manual",
            Self::Title => "sort.title",
        };
        tr(lang, key)
    }
}

#[derive(Default)]
pub struct Catalog {
    scope: Scope,
    sort: Sort,
    kind: Option<EntryKind>,
    tag: Option<String>,
    query: String,
    valid: bool,
    pub kinds: Vec<EntryKind>,
    pub rows: Vec<usize>,
    pub descendants: std::collections::HashMap<i64, HashSet<i64>>,
}

impl Catalog {
    pub fn invalidate(&mut self) {
        self.valid = false;
    }

    pub fn needs_search(&self, query: &str) -> bool {
        !self.valid || self.query != query.trim()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn refresh(
        &mut self,
        entries: &[EntrySummary],
        scope: Scope,
        sort: Sort,
        kind: &mut Option<EntryKind>,
        tag_filter: Option<&str>,
        query: &str,
        search_hits: Option<&HashSet<i64>>,
    ) -> bool {
        let query = query.trim();
        let tag_filter = tag_filter.map(str::trim).filter(|s| !s.is_empty());
        if self.valid
            && self.scope == scope
            && self.sort == sort
            && self.kind == *kind
            && self.tag.as_deref() == tag_filter
            && self.query == query
        {
            return false;
        }

        if !self.valid || self.scope != scope || self.tag.as_deref() != tag_filter {
            let kinds: BTreeSet<EntryKind> = entries
                .iter()
                .filter(|entry| {
                    (scope.includes(entry)
                        || scope
                            .section()
                            .and_then(|id| self.descendants.get(&id))
                            .is_some_and(|s| s.contains(&entry.section)))
                        && tag_filter
                            .is_none_or(|t| entry.tags.iter().any(|et| et.eq_ignore_ascii_case(t)))
                })
                .map(|entry| entry.kind)
                .collect();
            self.kinds = kinds.into_iter().collect();
        }
        if kind.is_some_and(|k| !self.kinds.contains(&k)) {
            *kind = None;
        }

        self.rows.clear();
        self.rows.extend(
            entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| {
                    (scope.includes(entry)
                        || scope
                            .section()
                            .and_then(|id| self.descendants.get(&id))
                            .is_some_and(|s| s.contains(&entry.section)))
                        && tag_filter
                            .is_none_or(|t| entry.tags.iter().any(|et| et.eq_ignore_ascii_case(t)))
                        && kind.is_none_or(|k| k == entry.kind)
                        && (query.is_empty()
                            || search_hits.is_some_and(|hits| hits.contains(&entry.id)))
                })
                .map(|(index, _)| index),
        );
        if scope == Scope::Recent {
            self.rows
                .sort_by_key(|&i| std::cmp::Reverse(entries[i].last_used));
        } else {
            match sort {
                Sort::Manual => {}
                Sort::Updated => self.rows.sort_by(|&a, &b| {
                    entries[b]
                        .updated_at
                        .cmp(&entries[a].updated_at)
                        .then_with(|| entries[b].id.cmp(&entries[a].id))
                }),
                Sort::Newest => self.rows.sort_by(|&a, &b| {
                    entries[b]
                        .created_at
                        .cmp(&entries[a].created_at)
                        .then_with(|| entries[b].id.cmp(&entries[a].id))
                }),
                Sort::Oldest => self.rows.sort_by(|&a, &b| {
                    entries[a]
                        .created_at
                        .cmp(&entries[b].created_at)
                        .then_with(|| entries[a].id.cmp(&entries[b].id))
                }),
                Sort::Title => self
                    .rows
                    .sort_by_cached_key(|&index| entries[index].title.to_lowercase()),
            }
        }
        self.scope = scope;
        self.sort = sort;
        self.kind = *kind;
        self.tag = tag_filter.map(str::to_owned);
        self.query.clear();
        self.query.push_str(query);
        self.valid = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Library;
    use anyhow::Result;

    #[test]
    fn search_sort_and_favorites_use_fts_hits_and_cache() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let mut library = Library::open(folder.path())?;
        let section = library.add_section("Материалы")?;
        let one = library.save_text(None, section, EntryKind::Note, "Абрикос", "Пример", &[])?;
        let two = library.save_text(None, 1, EntryKind::Prompt, "Яблоко", "пример", &[])?;
        library.save_text(None, 1, EntryKind::Note, "Ананас", "Другое", &[])?;
        library.set_favorite(one, true)?;
        library.set_favorite(two, true)?;

        let entries = library.entry_summaries()?;
        let hits = library.search_ids("ПРИМЕР")?;
        let mut catalog = Catalog::default();
        let mut kind = None;
        assert!(catalog.refresh(
            &entries,
            Scope::Favorites,
            Sort::Title,
            &mut kind,
            None,
            "ПРИМЕР",
            Some(&hits)
        ));
        assert_eq!(
            catalog
                .rows
                .iter()
                .map(|&i| entries[i].id)
                .collect::<Vec<_>>(),
            [one, two]
        );
        assert!(!catalog.refresh(
            &entries,
            Scope::Favorites,
            Sort::Title,
            &mut kind,
            None,
            " ПРИМЕР ",
            Some(&hits)
        ));
        kind = Some(EntryKind::Prompt);
        assert!(catalog.refresh(
            &entries,
            Scope::Favorites,
            Sort::Title,
            &mut kind,
            None,
            "ПРИМЕР",
            Some(&hits)
        ));
        assert_eq!(catalog.rows.len(), 1);
        assert_eq!(entries[catalog.rows[0]].id, two);
        assert!(catalog.refresh(
            &entries,
            Scope::Section(section),
            Sort::Title,
            &mut kind,
            None,
            "ПРИМЕР",
            Some(&hits)
        ));
        assert_eq!(kind, None);
        assert_eq!(entries[catalog.rows[0]].id, one);
        Ok(())
    }
}
