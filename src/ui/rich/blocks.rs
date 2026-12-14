use crate::i18n::{tr, Lang};
use eframe::egui;

#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Heading(usize),
    Task(bool),
    Table,
    Code,
    Picture,
}
pub struct Block<'a> {
    pub kind: Kind,
    pub source: &'a str,
    pub offset: usize,
}
fn table_start(line: &str, second: &str) -> bool {
    line.contains('|')
        && second.contains('|')
        && second.contains('-')
        && second
            .chars()
            .all(|ch| matches!(ch, ':' | '|' | '-' | ' ' | '\t'))
}

pub fn picture(s: &str) -> Option<&str> {
    let (_, url) = s.trim().strip_prefix("![")?.split_once("](")?;
    let url = url.strip_suffix(')')?;
    (url.starts_with("workstash-image:") || url.starts_with("joplin://") || url.starts_with(":/"))
        .then_some(url)
}

pub fn split(text: &str) -> Vec<Block<'_>> {
    let mut blocks: Vec<Block<'_>> = Vec::new();
    let mut lines = text.split('\n').peekable();
    let mut start = 0;
    while let Some(line) = lines.next() {
        let next = lines.peek().copied().unwrap_or("");
        let mut end = start + line.len();
        let kind = if let Some(fence) = ["```", "~~~"].iter().find(|f| line.starts_with(**f)) {
            for code in lines.by_ref() {
                end += code.len() + 1;
                if code.trim_end() == *fence {
                    break;
                }
            }
            Kind::Code
        } else if table_start(line, next) {
            while lines
                .peek()
                .is_some_and(|s| s.contains('|') && !s.trim().is_empty())
            {
                end += lines.next().unwrap().len() + 1;
            }
            Kind::Table
        } else if line.starts_with("- [ ] ") {
            Kind::Task(false)
        } else if line.starts_with("- [x] ") || line.starts_with("- [X] ") {
            Kind::Task(true)
        } else if picture(line).is_some() {
            Kind::Picture
        } else {
            let depth = line.bytes().take_while(|b| *b == b'#').count();
            if (1..=6).contains(&depth) && line[depth..].starts_with(' ') {
                Kind::Heading(depth)
            } else {
                Kind::Text
            }
        };
        if let Some(prev) = blocks
            .last_mut()
            .filter(|b| b.kind == Kind::Text && kind == Kind::Text)
        {
            prev.source = &text[prev.offset..end];
        } else {
            blocks.push(Block {
                offset: start,
                kind,
                source: &text[start..end],
            });
        }
        start = end + 1;
    }
    blocks
}

pub fn code_parts(source: &str) -> (&str, &str) {
    let (head, rest) = source.split_once('\n').unwrap_or((source, ""));
    let tail = &head[..3];
    let code = rest
        .strip_suffix(tail)
        .map_or(rest, |s| s.strip_suffix('\n').unwrap_or(s));
    (head[3..].trim(), code)
}

fn cells(line: &str) -> Vec<String> {
    let mut cols = vec![String::new()];
    let s = line.trim();
    let s = s.strip_prefix('|').unwrap_or(s);
    let s = s.strip_suffix('|').unwrap_or(s);
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '|' {
            cols.push(String::new());
            continue;
        }
        let last = cols.last_mut().unwrap();
        if ch == '\\' && chars.peek() == Some(&'|') {
            chars.next();
            last.push('|');
        } else {
            last.push(ch);
        }
    }
    cols.into_iter()
        .map(|c| {
            let c = c.strip_prefix(' ').unwrap_or(&c);
            c.strip_suffix(' ').unwrap_or(c).to_owned()
        })
        .collect()
}

fn serialize(rows: &[Vec<String>], align: &[String]) -> String {
    let line = |cells: &[String]| {
        format!(
            "| {} |",
            cells
                .iter()
                .map(|s| s.replace('|', "\\|"))
                .collect::<Vec<_>>()
                .join(" | ")
        )
    };
    let mut lines = vec![line(&rows[0]), line(align)];
    lines.extend(rows[1..].iter().map(|r| line(r)));
    lines.join("\n")
}

fn oversized_table(source: &str) -> bool {
    let mut width = 0;
    for (row, line) in source.lines().enumerate() {
        width = width.max(line.matches('|').count() + 1);
        if width.saturating_mul(row + 1) > 4096 {
            return true;
        }
    }
    false
}

pub fn table(ui: &mut egui::Ui, source: &str, lang: Lang) -> Option<String> {
    // Bound the rectangular grid even for a sparse table with one very wide row.
    if oversized_table(source) {
        ui.weak(tr(lang, "rich.large_table"));
        let mut text = source.to_owned();
        return ui
            .add(
                egui::TextEdit::multiline(&mut text)
                    .code_editor()
                    .desired_width(f32::INFINITY),
            )
            .changed()
            .then_some(text);
    }
    let mut rows: Vec<_> = source.lines().map(cells).collect();
    let mut align = rows.remove(1);
    let mut changed = false;
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1);
    align.resize(cols, "---".to_owned());
    let mut delete = None;
    egui::ScrollArea::horizontal()
        .id_salt("table")
        .show(ui, |ui| {
            egui::Grid::new("cells").striped(true).show(ui, |ui| {
                for (i, row) in rows.iter_mut().enumerate() {
                    row.resize(cols, String::new());
                    for cell in row {
                        changed |= ui
                            .add(egui::TextEdit::singleline(cell).desired_width(112.))
                            .changed();
                    }
                    if i > 0 && ui.small_button("×").clicked() {
                        delete = Some(i);
                    }
                    ui.end_row();
                }
            });
        });
    if let Some(i) = delete {
        rows.remove(i);
        changed = true;
    }
    ui.horizontal_wrapped(|ui| {
        if ui.small_button(tr(lang, "rich.row")).clicked() {
            rows.push(vec![String::new(); cols]);
            changed = true;
        }
        if ui.small_button(tr(lang, "rich.column")).clicked() {
            for row in &mut rows {
                row.push(String::new());
            }
            align.push("---".into());
            changed = true;
        }
        if cols > 1 && ui.small_button(tr(lang, "rich.less_column")).clicked() {
            for row in &mut rows {
                row.pop();
            }
            align.pop();
            changed = true;
        }
    });
    changed.then(|| serialize(&rows, &align))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tables_preserve_typing_spaces_and_escape_pipes() {
        let row = vec!["a | b".to_owned(), "two ".to_owned()];
        let md = serialize(std::slice::from_ref(&row), &["---".into(), "---".into()]);
        assert_eq!(cells(md.lines().next().unwrap()), row);
        assert!(!oversized_table(&md));
        assert!(oversized_table(&format!(
            "{}\n{}",
            "|x".repeat(256),
            "|a|\n".repeat(128)
        )));
    }
}
