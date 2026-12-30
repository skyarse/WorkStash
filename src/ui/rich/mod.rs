mod blocks;
mod inline;
mod media;
use crate::{
    i18n::{tr, Lang},
    library::{draft_slot, Library},
    model::{Draft, JoplinMeta},
};
use blocks::{code_parts, split, Kind};
use eframe::egui::{self, Color32, TextEdit};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use egui_extras::syntax_highlighting::{self, CodeTheme};
pub use inline::fonts;
use inline::{Face, Format, Inline, Style};
pub use media::Images;
use std::ops::Range;

#[derive(Default)]
pub struct Editor {
    source: bool,
    split_view: bool,
    find: String,
    replace: String,
    preview: CommonMarkCache,
    active: usize,
    selection: Range<usize>,
    field: Option<egui::Id>,
    typing: Option<Style>,
    session: u64,
    undo: Vec<String>,
    redo: Vec<String>,
    ink: Option<Color32>,
    marker: Option<Color32>,
}
enum Action {
    Style(Format),
    Heading(usize),
    Task,
    Code,
    Table,
    Image,
    Undo,
    Redo,
}
impl Editor {
    pub fn start(&mut self, source: bool) {
        *self = Self {
            session: self.session + 1,
            source,
            ..Default::default()
        };
    }
    fn toolbar(&mut self, ui: &mut egui::Ui, lang: Lang) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4., 4.);
            ui.selectable_value(&mut self.source, false, tr(lang, "rich.visual"));
            ui.selectable_value(&mut self.source, true, "Markdown");
            if self.source {
                ui.checkbox(&mut self.split_view, tr(lang, "book.split"));
            }
            if ui
                .add_enabled(
                    !self.undo.is_empty(),
                    egui::Button::new(tr(lang, "rich.undo")),
                )
                .on_hover_text(tr(lang, "rich.undo"))
                .clicked()
            {
                action = Some(Action::Undo);
            }
            if ui
                .add_enabled(
                    !self.redo.is_empty(),
                    egui::Button::new(tr(lang, "rich.redo")),
                )
                .on_hover_text(tr(lang, "rich.redo"))
                .clicked()
            {
                action = Some(Action::Redo);
            }
        });
        if self.source {
            return action;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4., 4.);
            ui.menu_button(tr(lang, "rich.heading"), |ui| {
                for n in 0..=6 {
                    let label = if n == 0 {
                        tr(lang, "rich.text").to_owned()
                    } else {
                        format!("H{n}")
                    };
                    if ui.button(label).clicked() {
                        action = Some(Action::Heading(n));
                        ui.close();
                    }
                }
            });
            ui.menu_button(tr(lang, "rich.font"), |ui| {
                for (key, f) in [
                    ("rich.sans", Face::Sans),
                    ("rich.mono", Face::Mono),
                    ("rich.serif", Face::Serif),
                ] {
                    if ui.button(tr(lang, key)).clicked() {
                        action = Some(Action::Style(Format::Family(f)));
                        ui.close();
                    }
                }
            });
            ui.menu_button(tr(lang, "rich.size"), |ui| {
                for size in [12, 14, 16, 18, 20, 24, 28, 32, 40, 48] {
                    if ui.button(format!("{size} px")).clicked() {
                        action = Some(Action::Style(Format::Size(size)));
                        ui.close();
                    }
                }
            });
            for (label, key, format) in [
                (egui::RichText::new("B").strong(), "rich.bold", Format::Bold),
                (
                    egui::RichText::new("I").italics(),
                    "rich.italic",
                    Format::Italic,
                ),
                (
                    egui::RichText::new("U").underline(),
                    "rich.underline",
                    Format::Underline,
                ),
                (
                    egui::RichText::new("S").strikethrough(),
                    "rich.strike",
                    Format::Strike,
                ),
                (egui::RichText::new("Tx"), "rich.clear", Format::Clear),
            ] {
                if ui.button(label).on_hover_text(tr(lang, key)).clicked() {
                    action = Some(Action::Style(format));
                }
            }
            for (key, ink, default, make) in [
                (
                    "rich.ink",
                    &mut self.ink,
                    Color32::from_rgb(39, 130, 220),
                    Format::Ink as fn(Color32) -> Format,
                ),
                (
                    "rich.marker",
                    &mut self.marker,
                    Color32::from_rgb(238, 196, 74),
                    Format::Marker,
                ),
            ] {
                let color = ink.get_or_insert(default);
                if ui
                    .button(egui::RichText::new(tr(lang, key)).color(*color))
                    .clicked()
                {
                    action = Some(Action::Style(make(*color)));
                }
                ui.color_edit_button_srgba(color)
                    .on_hover_text(tr(lang, "rich.choose"));
            }
            for (key, op) in [
                ("rich.task", Action::Task),
                ("rich.table", Action::Table),
                ("rich.code", Action::Code),
                ("rich.paste", Action::Image),
            ] {
                if ui.button(tr(lang, key)).clicked() {
                    action = Some(op);
                }
            }
        });
        for (key, op) in [
            (egui::Key::B, Format::Bold),
            (egui::Key::I, Format::Italic),
            (egui::Key::U, Format::Underline),
        ] {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, key)) {
                action = Some(Action::Style(op));
            }
        }
        action
    }

    fn remember(&mut self, body: &str) {
        if body.len() <= 1024 * 1024 {
            self.undo.push(body.to_owned());
            while self.undo.len() > 40
                || self.undo.iter().map(String::len).sum::<usize>() > 4 * 1024 * 1024
            {
                self.undo.remove(0);
            }
        } else {
            self.undo.clear();
        }
        self.redo.clear();
    }

    fn change(
        &mut self,
        body: &mut String,
        action: Action,
        lang: Lang,
        image: Option<String>,
    ) -> bool {
        if matches!(action, Action::Undo | Action::Redo) {
            let (from, to) = if matches!(action, Action::Undo) {
                (&mut self.undo, &mut self.redo)
            } else {
                (&mut self.redo, &mut self.undo)
            };
            if let Some(old) = from.pop() {
                to.push(std::mem::replace(body, old));
                self.session += 1;
                self.field = None;
                self.typing = None;
                return true;
            }
            return false;
        }
        let blocks = split(body);
        let index = self.active.min(blocks.len() - 1);
        let block = &blocks[index];
        let start = block.offset;
        let end = start + block.source.len();
        let mut range = start..end;
        let replacement = match action {
            Action::Style(format) => {
                let prefix = match block.kind {
                    Kind::Heading(n) => n + 1,
                    Kind::Task(_) => 6,
                    Kind::Text => 0,
                    _ => return false,
                };
                let mut doc = Inline::parse(&block.source[prefix..]);
                if self.selection.is_empty() {
                    let style = self.typing.get_or_insert_with(|| {
                        doc.styles
                            .get(self.selection.start.saturating_sub(1))
                            .copied()
                            .unwrap_or_default()
                    });
                    style.apply(format);
                    return false;
                }
                doc.apply(self.selection.clone(), format);
                format!("{}{}", &block.source[..prefix], doc.markdown())
            }
            Action::Heading(_) | Action::Task => {
                let prefix = match block.kind {
                    Kind::Heading(n) => n + 1,
                    Kind::Task(_) => 6,
                    Kind::Text => 0,
                    _ => return false,
                };
                let raw = &block.source[prefix..];
                let plain = Inline::parse(raw);
                let line_no = plain
                    .plain
                    .chars()
                    .take(self.selection.start)
                    .filter(|c| *c == '\n')
                    .count();
                let mut lines: Vec<String> = raw.split('\n').map(str::to_owned).collect();
                let line = lines.len().saturating_sub(1).min(line_no);
                let marker = match action {
                    Action::Heading(0) => String::new(),
                    Action::Heading(n) => format!("{} ", "#".repeat(n)),
                    Action::Task if !matches!(block.kind, Kind::Task(_)) => "- [ ] ".to_string(),
                    _ => String::new(),
                };
                lines[line].insert_str(0, &marker);
                lines.join("\n")
            }
            Action::Code | Action::Table | Action::Image => {
                let mut pos = end;
                if block.kind == Kind::Text && self.field.is_some() {
                    let line = Inline::parse(block.source)
                        .plain
                        .chars()
                        .take(self.selection.end)
                        .filter(|ch| *ch == '\n')
                        .count();
                    if let Some((at, _)) = block.source.match_indices('\n').nth(line) {
                        pos = start + at;
                    }
                }
                range = pos..pos;
                let data = match action {
                    Action::Code => "```\n\n```".to_owned(),
                    Action::Table => format!(
                        "| {} 1 | {} 2 |\n| --- | --- |\n|  |  |",
                        tr(lang, "rich.header"),
                        tr(lang, "rich.header")
                    ),
                    _ => image.unwrap_or_default(),
                };
                format!("{}{data}\n", if pos > 0 { "\n" } else { "" })
            }
            _ => return false,
        };
        if body[range.clone()] == replacement {
            return false;
        }
        self.remember(body);
        body.replace_range(range, &replacement);
        if !matches!(action, Action::Style(_)) {
            self.session += 1;
            self.selection = 0..0;
            self.field = None;
        }
        self.typing = None;
        true
    }

    pub fn drop_image(
        &mut self,
        lib: &Library,
        d: &mut Draft,
        path: &std::path::Path,
    ) -> anyhow::Result<()> {
        let text = media::dropped(lib, &draft_slot(d.id, d.kind), path)?;
        self.remember(&d.body);
        d.body.push_str(&format!("\n\n{text}\n"));
        d.dirty_since = Some(std::time::Instant::now());
        Ok(())
    }
    fn actions(&mut self, ui: &mut egui::Ui, d: &mut Draft, lang: Lang) -> bool {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.menu_button(tr(lang, "book.find"), |ui| {
                ui.add(TextEdit::singleline(&mut self.find).hint_text(tr(lang, "book.find")));
                ui.add(TextEdit::singleline(&mut self.replace).hint_text(tr(lang, "book.replace")));
                if !self.find.is_empty() {
                    let n = d.body.matches(&self.find).count();
                    let fits =
                        d.body.len() + n.saturating_mul(self.replace.len()) <= 4 * 1024 * 1024;
                    if ui
                        .add_enabled(
                            n > 0 && fits,
                            egui::Button::new(format!("{} ({n})", tr(lang, "book.all"))),
                        )
                        .clicked()
                    {
                        self.remember(&d.body);
                        d.body = d.body.replace(&self.find, &self.replace);
                        changed = true;
                        ui.close();
                    }
                }
            });
            ui.menu_button(tr(lang, "book.insert"), |ui| {
                for (key, value) in [
                    ("book.tasks", "- [ ] …\n    - [ ] …"),
                    ("book.callout", "> [!NOTE]\n> …"),
                    ("book.outline", "# …\n\n## …\n\n- …\n    - …"),
                    ("book.link", "[[…]]"),
                    ("book.role", tr(lang, "book.role_template")),
                    ("book.choices", "{{tone=brief|detailed}}"),
                    ("book.input", "{{input}}"),
                ] {
                    if ui.button(tr(lang, key)).clicked() {
                        self.remember(&d.body);
                        d.body.push_str(&format!("\n\n{value}\n"));
                        changed = true;
                        ui.close();
                    }
                }
            });
            if d.kind == crate::model::EntryKind::Prompt {
                ui.menu_button(tr(lang, "book.model"), |ui| {
                    for name in [
                        "GPT", "Claude", "Gemini", "Llama", "Qwen", "DeepSeek", "Mistral",
                    ] {
                        if ui.button(name).clicked() && !d.tags.split(',').any(|t| t.trim() == name)
                        {
                            if !d.tags.trim().is_empty() {
                                d.tags.push_str(", ");
                            }
                            d.tags.push_str(name);
                            changed = true;
                            ui.close();
                        }
                    }
                });
                ui.weak(format!(
                    "≈ {} {}",
                    d.body.chars().count().div_ceil(4),
                    tr(lang, "book.tokens")
                ));
            }
        });
        changed
    }

    pub fn edit(
        &mut self,
        ui: &mut egui::Ui,
        d: &mut Draft,
        lang: Lang,
        lib: &Library,
        images: &mut Images,
        meta: Option<&JoplinMeta>,
    ) -> anyhow::Result<bool> {
        let mut changed = false;
        let large = d.body.len() > 512 * 1024;
        if large {
            self.source = true;
            ui.weak(tr(lang, "rich.large"));
        } else {
            changed = self.actions(ui, d, lang);
        }
        if !large {
            if let Some(action) = self.toolbar(ui, lang) {
                let image = if matches!(action, Action::Image) {
                    Some(media::paste(lib, &draft_slot(d.id, d.kind))?)
                } else {
                    None
                };
                if matches!(action, Action::Style(_)) {
                    if let Some(id) = self.field {
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                }
                changed |= self.change(&mut d.body, action, lang, image);
            }
        }
        let h = (ui.available_height() - 56.).max(136.);
        if self.source && self.split_view && !large {
            ui.columns(2, |cols| {
                egui::ScrollArea::vertical()
                    .id_salt("left-md")
                    .max_height(h)
                    .show(&mut cols[0], |ui| {
                        let before = d.body.clone();
                        if ui
                            .add(
                                TextEdit::multiline(&mut d.body)
                                    .id_salt(("split", self.session))
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(9)
                                    .code_editor(),
                            )
                            .changed()
                        {
                            self.remember(&before);
                            changed = true;
                        }
                    });
                egui::ScrollArea::vertical()
                    .id_salt("right-md")
                    .max_height(h)
                    .show(&mut cols[1], |ui| {
                        Reader {
                            lang,
                            lib,
                            meta,
                            images,
                            cache: &mut self.preview,
                        }
                        .show(ui, &d.body);
                    });
            });
            return Ok(changed);
        }
        egui::ScrollArea::vertical()
            .id_salt(("note-body", self.source))
            .auto_shrink([false, true])
            .max_height(h)
            .show(ui, |ui| {
                let body = &mut d.body;
                if self.source {
                    let before = (body.len() <= 1024 * 1024).then(|| body.clone());
                    let out = TextEdit::multiline(body)
                        .id_salt(("md", self.session))
                        .code_editor()
                        .desired_rows(7)
                        .desired_width(f32::INFINITY)
                        .show(ui);
                    if out.response.changed() {
                        if let Some(before) = before {
                            self.remember(&before);
                        }
                        changed = true;
                    }
                    return;
                }
                let mut replace = None;
                let blocks = split(body);
                for (idx, block) in blocks.iter().enumerate() {
                    ui.push_id((self.session, idx), |ui| {
                        let old = block.source;
                        let update = match block.kind {
                            Kind::Code => {
                                let (language, source) = code_parts(old);
                                let mut language = language.to_owned();
                                let mut code = source.to_owned();
                                let mut edited = false;
                                ui.horizontal_wrapped(|ui| {
                                    edited = ui
                                        .add(
                                            TextEdit::singleline(&mut language)
                                                .hint_text(tr(lang, "rich.language"))
                                                .desired_width(86.),
                                        )
                                        .changed();
                                    copy(ui, lang, &code);
                                    if ui.small_button("×").clicked() {
                                        replace = Some((
                                            block.offset..block.offset + old.len(),
                                            String::new(),
                                        ));
                                    }
                                });
                                let theme = CodeTheme::from_memory(ui.ctx(), ui.style());
                                let mut layouter =
                                    |ui: &egui::Ui, text: &dyn egui::TextBuffer, width: f32| {
                                        let text = text.as_str();
                                        let mut job = syntax_highlighting::highlight(
                                            ui.ctx(),
                                            ui.style(),
                                            &theme,
                                            text,
                                            syntax(language.trim()),
                                        );
                                        job.wrap.max_width = width;
                                        ui.ctx().fonts_mut(|f| f.layout_job(job))
                                    };
                                edited |= ui
                                    .add(
                                        TextEdit::multiline(&mut code)
                                            .code_editor()
                                            .desired_width(f32::INFINITY)
                                            .desired_rows(2)
                                            .layouter(&mut layouter),
                                    )
                                    .changed();
                                edited.then(|| format!("```{language}\n{code}\n```"))
                            }
                            Kind::Table => blocks::table(ui, old, lang),
                            Kind::Picture => {
                                let (alt, mut width) = dimensions(old);
                                let url = blocks::picture(old).unwrap();
                                ui.scope(|ui| {
                                    ui.set_max_width(width as f32);
                                    images.show(ui, lib, meta, url);
                                });
                                let resize = ui
                                    .add(egui::Slider::new(&mut width, 80..=960).suffix(" px"))
                                    .changed();
                                if ui.small_button(tr(lang, "rich.remove")).clicked() {
                                    Some(String::new())
                                } else {
                                    resize.then(|| format!("![{alt}|{width}]({url})"))
                                }
                            }
                            Kind::Text | Kind::Heading(_) | Kind::Task(_) => {
                                let (n, prefix) = match block.kind {
                                    Kind::Heading(n) => (n, n + 1),
                                    Kind::Task(_) => (0, 6),
                                    _ => (0, 0),
                                };
                                let mut doc = Inline::parse(&old[prefix..]);
                                let mut text = doc.plain.clone();
                                let mut marker = old[..prefix].to_owned();
                                let mut edited = false;
                                ui.horizontal_top(|ui| {
                                    if let Kind::Task(mut checked) = block.kind {
                                        if ui.checkbox(&mut checked, "").changed() {
                                            marker = if checked {
                                                "- [x] ".into()
                                            } else {
                                                "- [ ] ".into()
                                            };
                                            edited = true;
                                        }
                                    }
                                    let mut layouter =
                                        |ui: &egui::Ui, s: &dyn egui::TextBuffer, width: f32| {
                                            let s = s.as_str();
                                            let mut job = if s == doc.plain {
                                                doc.layout(ui, n)
                                            } else {
                                                let mut modified = Inline {
                                                    plain: doc.plain.clone(),
                                                    styles: doc.styles.clone(),
                                                };
                                                modified.update(s.to_string(), self.typing);
                                                modified.layout(ui, n)
                                            };
                                            job.wrap.max_width = width;
                                            ui.ctx().fonts_mut(|f| f.layout_job(job))
                                        };
                                    let out = TextEdit::multiline(&mut text)
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(
                                            if blocks.len() == 1 && block.kind == Kind::Text {
                                                5
                                            } else {
                                                1
                                            },
                                        )
                                        .frame(egui::Frame::NONE)
                                        .hint_text(tr(lang, "rich.start"))
                                        .layouter(&mut layouter)
                                        .show(ui);
                                    if out.response.has_focus() {
                                        if idx != self.active || out.response.clicked() {
                                            self.typing = None;
                                        }
                                        self.field = Some(out.response.id);
                                        self.active = idx;
                                        if let Some(r) = out.cursor_range {
                                            let range = r.as_sorted_char_range();
                                            self.selection = range.start.0..range.end.0;
                                        }
                                    }
                                    edited |= out.response.changed();
                                });
                                edited.then(|| {
                                    doc.update(text, self.typing);
                                    format!("{marker}{}", doc.markdown())
                                })
                            }
                        };
                        if let Some(new) = update {
                            replace = Some((block.offset..block.offset + old.len(), new));
                        }
                    });
                }
                if blocks.last().is_some_and(|b| b.kind != Kind::Text)
                    && ui.small_button(tr(lang, "rich.paragraph")).clicked()
                {
                    replace = Some((body.len()..body.len(), "\n".into()));
                }
                if let Some((range, text)) = replace {
                    self.remember(body);
                    body.replace_range(range, &text);
                    changed = true;
                }
            });
        Ok(changed)
    }
}

fn syntax(language: &str) -> &str {
    match language {
        "rust" => "rs",
        "python" => "py",
        "javascript" => "js",
        "bash" | "shell" | "zsh" => "sh",
        "yaml" => "yml",
        "markdown" => "md",
        "c++" => "cpp",
        _ => language,
    }
}

fn copy(ui: &mut egui::Ui, lang: Lang, code: &str) {
    if ui.small_button(tr(lang, "rich.copy")).clicked() {
        ui.ctx().copy_text(code.to_owned());
    }
}

pub struct Reader<'a> {
    pub lang: Lang,
    pub lib: &'a Library,
    pub meta: Option<&'a JoplinMeta>,
    pub cache: &'a mut CommonMarkCache,
    pub images: &'a mut Images,
}
fn dimensions(s: &str) -> (&str, u32) {
    let alt = s
        .trim()
        .trim_start_matches("![")
        .split_once("](")
        .map_or("", |t| t.0);
    alt.rsplit_once('|')
        .and_then(|(name, w)| w.parse::<u32>().ok().map(|n| (name, n.clamp(80, 960))))
        .unwrap_or((alt, 960))
}
impl Reader<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui, source: &str) {
        if source.len() > 512 * 1024 {
            CommonMarkViewer::new().show(ui, self.cache, source);
            return;
        }
        let parts = split(source);
        let mut heads = parts
            .iter()
            .enumerate()
            .filter(|(_, b)| matches!(b.kind, Kind::Heading(_)))
            .peekable();
        let mut jump = None;
        if heads.peek().is_some() {
            ui.menu_button(tr(self.lang, "book.contents"), |ui| {
                egui::ScrollArea::vertical()
                    .max_height(240.)
                    .show(ui, |ui| {
                        for (n, b) in heads.clone() {
                            if ui.button(b.source).clicked() {
                                jump = Some(n);
                                ui.close();
                            }
                        }
                    });
            });
        }
        self.body(ui, &parts[..heads.peek().map_or(parts.len(), |t| t.0)]);
        while let Some((n, b)) = heads.next() {
            let end = heads.peek().map_or(parts.len(), |t| t.0);
            let section = egui::CollapsingHeader::new(
                egui::RichText::new(b.source.trim_start_matches('#').trim())
                    .strong()
                    .size(if b.source.starts_with("##") { 18. } else { 22. }),
            )
            .id_salt(("heading", n, b.source))
            .default_open(true)
            .show(ui, |ui| {
                self.body(ui, &parts[n + 1..end]);
            });
            if jump == Some(n) {
                section.header_response.scroll_to_me(Some(egui::Align::TOP));
            }
        }
    }
    fn body(&mut self, ui: &mut egui::Ui, parts: &[blocks::Block<'_>]) {
        for (i, b) in parts.iter().enumerate() {
            ui.push_id(i, |ui| {
                let s = b.source;
                match b.kind {
                    Kind::Picture => {
                        ui.scope(|ui| {
                            ui.set_max_width(dimensions(s).1 as f32);
                            self.images
                                .show(ui, self.lib, self.meta, blocks::picture(s).unwrap());
                        });
                    }
                    Kind::Text if s.trim_start().starts_with("> [!NOTE]") => {
                        let body = s.trim_start().strip_prefix("> [!NOTE]").unwrap_or(s);
                        let text = body
                            .lines()
                            .map(|line| {
                                line.trim_start()
                                    .strip_prefix('>')
                                    .unwrap_or(line)
                                    .trim_start()
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        egui::Frame::group(ui.style())
                            .fill(ui.visuals().faint_bg_color)
                            .show(ui, |ui| {
                                ui.strong(tr(self.lang, "book.callout"));
                                CommonMarkViewer::new().show(ui, self.cache, text.trim());
                            });
                    }
                    Kind::Code => {
                        let (language, code) = code_parts(s);
                        ui.horizontal_wrapped(|ui| {
                            ui.weak(language);
                            copy(ui, self.lang, code);
                        });
                        let theme = CodeTheme::from_memory(ui.ctx(), ui.style());
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            syntax_highlighting::code_view_ui(ui, &theme, code, syntax(language));
                        });
                    }
                    _ if ["<span style=", "<u>", "<strong>", "<em>", "<s>"]
                        .iter()
                        .any(|tag| s.contains(tag)) =>
                    {
                        let (n, prefix) = match b.kind {
                            Kind::Heading(n) => (n, n + 1),
                            Kind::Task(checked) => {
                                ui.add_enabled(
                                    false,
                                    egui::Checkbox::without_text(&mut checked.clone()),
                                );
                                (0, 6)
                            }
                            _ => (0, 0),
                        };
                        let doc = Inline::parse(&s[prefix..]);
                        ui.add(egui::Label::new(doc.layout(ui, n)).wrap().selectable(true));
                    }
                    _ => {
                        CommonMarkViewer::new().show(ui, self.cache, s);
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_styles_round_trip_and_survive_typing() {
        let mut doc = Inline::parse("Задача **один**");
        assert_eq!(doc.plain, "Задача один");
        assert!(doc.styles[7].bold);
        for f in [
            Format::Underline,
            Format::Italic,
            Format::Size(24),
            Format::Ink(Color32::RED),
            Format::Marker(Color32::WHITE),
            Format::Family(Face::Mono),
        ] {
            doc.apply(0..6, f);
        }
        doc.update("Задача один!".into(), None);
        let copy = Inline::parse(&doc.markdown());
        assert_eq!(doc.plain, copy.plain);
        assert!(doc.styles == copy.styles);
        assert!(copy.styles.last().unwrap().bold);
    }
    #[test]
    fn inline_code_keeps_its_literal_delimiters() {
        let doc = Inline::parse("**Test** `a ** b ** c`");
        assert_eq!(doc.plain, "Test a ** b ** c");
        assert!(doc.markdown().ends_with("`a ** b ** c`"));
    }

    #[test]
    fn blocks_preserve_offsets_code_and_undo() {
        let mut text =
            "Заголовок\n- [x] шаг\n| a | b |\n|---|---|\n|1|2|\n```sh\necho Тест\n```".to_string();
        let b = split(&text);
        assert_eq!(b.len(), 4);
        assert!(matches!(b[2].kind, Kind::Table));
        assert_eq!(code_parts(b[3].source), ("sh", "echo Тест"));
        let mut editor = Editor::default();
        let original = text.clone();
        editor.change(&mut text, Action::Heading(1), Lang::Ru, None);
        assert!(text.starts_with("# Заголовок"));
        editor.change(&mut text, Action::Undo, Lang::Ru, None);
        assert_eq!(text, original);
    }
}
