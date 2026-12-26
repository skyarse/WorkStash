use crate::{
    app::App,
    catalog::Scope,
    i18n::{msg, tr},
    library::{asset_path, Library},
    model::EntryKind,
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use std::path::Path;

pub fn diff(a: &str, b: &str) -> Result<String> {
    ensure!(a.len() + b.len() <= 4 * 1024 * 1024, msg("book.limit"));
    let changes = similar::TextDiff::configure()
        .timeout(std::time::Duration::from_millis(120))
        .diff_lines(a, b);
    let mut out = changes.unified_diff().context_radius(2).to_string();
    if out.is_empty() {
        out = msg("book.same").into();
    }
    Ok(out)
}
pub fn workflow(lib: &Library, relative: &str) -> Result<String> {
    let path = asset_path(&lib.root, relative)?;
    ensure!(path.metadata()?.len() <= 2 * 1024 * 1024, msg("book.limit"));
    let data: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    Ok(serde_json::to_string_pretty(&data)?)
}
pub struct Comparison {
    nodes: Option<crate::node_diff::Changes>,
    text: Vec<String>,
}
impl Comparison {
    pub fn plain(diff: String) -> Self {
        Self {
            nodes: None,
            text: diff.lines().map(String::from).collect(),
        }
    }
}
pub fn compare(lib: &Library, id: i64, rev: i64, kind: EntryKind) -> Result<Comparison> {
    if crate::workspace::versioned(kind) {
        let old: String = lib.db.query_row(
            "SELECT body FROM note_history WHERE entry=? AND id=?",
            [id, rev],
            |r| r.get(0),
        )?;
        return Ok(Comparison {
            nodes: None,
            text: diff(&old, &lib.full_entry_text(id)?.context(msg("error.entry"))?)?
                .lines()
                .map(String::from)
                .collect(),
        });
    }
    let old: String = lib.db.query_row(
        "SELECT asset FROM entry_revisions WHERE entry_id=? AND id=?",
        [id, rev],
        |r| r.get(0),
    )?;
    let new: String = lib
        .db
        .query_row("SELECT asset FROM entries WHERE id=?", [id], |r| r.get(0))?;
    let (a, b) = (workflow(lib, &old)?, workflow(lib, &new)?);
    let nodes =
        crate::node_diff::Changes::between(&serde_json::from_str(&a)?, &serde_json::from_str(&b)?);
    Ok(Comparison {
        nodes: Some(nodes),
        text: diff(&a, &b)?.lines().map(String::from).collect(),
    })
}
pub fn changes(app: &mut App, ctx: &egui::Context) {
    let lang = app.lang();
    let Some(text) = &app.changes else { return };
    let mut open = true;
    egui::Window::new(tr(lang, "book.compare"))
        .open(&mut open)
        .default_size([620., 440.])
        .show(ctx, |ui| {
            if let Some(c) = &text.nodes {
                c.panel(ui, lang);
            }
            let text = &text.text;
            ui.weak(tr(lang, "book.legend"));
            egui::ScrollArea::both().show_rows(
                ui,
                ui.text_style_height(&egui::TextStyle::Monospace),
                text.len(),
                |ui, range| {
                    for line in &text[range] {
                        let color = match line.as_bytes().first() {
                            Some(b'+') => egui::Color32::from_rgb(28, 154, 109),
                            Some(b'-') => ui.visuals().error_fg_color,
                            _ => ui.visuals().text_color(),
                        };
                        ui.label(egui::RichText::new(line).monospace().color(color));
                    }
                },
            );
        });
    if !open {
        app.changes = None;
    }
}
pub fn tools(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    let d = app.selected_detail.as_ref().unwrap();
    let id = d.summary.id;
    let mut export = false;
    let mut jump = None;
    ui.horizontal_wrapped(|ui| {
        export = ui
            .small_button(tr(lang, "book.html"))
            .on_hover_text(tr(lang, "book.print"))
            .clicked();
        let mut seen = std::collections::HashSet::new();
        for name in d
            .body
            .split("[[")
            .skip(1)
            .filter_map(|s| s.split_once("]]"))
            .map(|(n, _)| n.trim())
            .filter(|n| !n.is_empty() && n.len() < 512)
            .take(64)
        {
            if !seen.insert(name) {
                continue;
            }
            let mut matching = app.entries.iter().filter(|e| e.title == name);
            if let Some(target) = matching.next().filter(|_| matching.next().is_none()) {
                if ui.link(name).clicked() {
                    jump = Some(target.id);
                }
            } else {
                ui.weak(format!("[[{name}]]"))
                    .on_hover_text(tr(lang, "book.ambiguous"));
            }
        }
    });
    if export {
        app.start_picker(crate::desktop::Picker::Html(id), ui.ctx());
    }
    if let Some(target) = jump {
        app.navigate_to(target, Scope::All, None);
    }
}

fn editor_tag(value: &str) -> bool {
    if matches!(
        value,
        "<strong>" | "</strong>" | "<em>" | "</em>" | "<u>" | "</u>" | "<s>" | "</s>" | "</span>"
    ) {
        return true;
    }
    value
        .strip_prefix("<span style=\"")
        .and_then(|s| s.strip_suffix("\">"))
        .is_some_and(|css| {
            css.split_terminator(';')
                .all(|rule| match rule.split_once(':') {
                    Some(("color" | "background-color", value)) => {
                        value.len() == 7
                            && value.starts_with('#')
                            && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
                    }
                    Some(("font-size", value)) => value
                        .strip_suffix("px")
                        .and_then(|n| n.parse::<u8>().ok())
                        .is_some_and(|n| (8..=96).contains(&n)),
                    Some(("font-family", "monospace" | "serif")) => true,
                    _ => false,
                })
        })
}
fn render(source: &str, mut image: impl FnMut(&str) -> Option<String>) -> String {
    use pulldown_cmark::{html, Event, Options, Parser, Tag};
    let events = Parser::new_ext(
        source,
        Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH,
    )
    .filter_map(|mut e| {
        match &mut e {
            Event::InlineHtml(tag) if editor_tag(tag) => {}
            Event::Html(_) | Event::InlineHtml(_) => return None,
            Event::Start(Tag::Image { dest_url, .. }) => {
                *dest_url = image(dest_url).unwrap_or_default().into()
            }
            Event::Start(Tag::Link { dest_url, .. })
                if crate::model::web_url(dest_url).is_err() =>
            {
                *dest_url = "#".into()
            }
            _ => {}
        }
        Some(e)
    });
    let mut out=r#"<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'"><style>body{font:16px/1.5 sans-serif;max-width:52rem;margin:2em auto;overflow-wrap:anywhere}pre{white-space:pre-wrap;background:#eee;padding:1em}img{max-width:100%}td,th{border:1px solid;padding:.4em}table{border-collapse:collapse}blockquote{border-left:3px solid #399;padding-left:1em}</style>"#.to_string();
    html::push_html(&mut out, events);
    out
}
pub fn export(lib: &Library, id: i64, dest: &Path) -> Result<()> {
    ensure!(
        !dest
            .parent()
            .context(msg("error.destination"))?
            .canonicalize()?
            .starts_with(&lib.root),
        msg("error.external_folder")
    );
    ensure!(
        dest.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("html")),
        msg("book.ext")
    );
    let d = lib.entry_detail(id)?.context(msg("error.entry"))?;
    let text = lib.full_entry_text(id)?.context(msg("error.text"))?;
    let mut budget = 32 * 1024 * 1024usize;
    let mut overflow = false;
    let html = render(&text, |url| {
        let key = url.strip_prefix("workstash-image:")?;
        if overflow {
            return None;
        }
        let data: Vec<u8> = lib
            .db
            .query_row(
                "SELECT data FROM note_images WHERE entry=? AND key=? AND length(data)<=25165824",
                rusqlite::params![d.summary.id, key],
                |r| r.get(0),
            )
            .ok()?;
        if data.len() > budget {
            overflow = true;
            return None;
        }
        budget -= data.len();
        Some(format!(
            "data:image/png;base64,{}",
            data_encoding::BASE64.encode(&data)
        ))
    });
    ensure!(!overflow, msg("rich.image_limit"));
    crate::app::write_atomic(dest, html.as_bytes())?;
    crate::desktop::open_path(dest.canonicalize()?);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn html_blocks_remote_media_and_raw_markup() {
        assert!(editor_tag("<span style=\"color:#ff0011;font-size:12px;\">"));
        assert!(!editor_tag(
            "<span style=\"color:#ff0011;\" onclick=\"bad()\">"
        ));
        let text = render(
            "**ok** ![x](https://example.org/a.png) <script>bad()</script> [link](javascript:bad)",
            |_| None,
        );
        assert!(text.contains("<strong>ok</strong>"));
        assert!(
            !text.contains("example.org")
                && !text.contains("<script")
                && !text.contains("javascript:")
        );
    }
    #[test]
    fn line_changes_include_both_sides() {
        let d = diff("x\na\n", "x\nb\n").unwrap();
        assert!(d.contains("-a\n+b"));
    }
}
