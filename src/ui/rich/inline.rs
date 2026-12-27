use eframe::egui::{self, text::LayoutJob, Color32, FontFamily, FontId, Stroke, TextFormat};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Face {
    #[default]
    Sans,
    Mono,
    Serif,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub size: u8,
    pub face: Face,
    pub fg: Option<Color32>,
    pub bg: Option<Color32>,
}

#[derive(Clone, Copy)]
pub enum Format {
    Bold,
    Italic,
    Underline,
    Strike,
    Size(u8),
    Family(Face),
    Ink(Color32),
    Marker(Color32),
    Clear,
}

impl Style {
    pub fn apply(&mut self, format: Format) {
        match format {
            Format::Bold => self.bold = !self.bold,
            Format::Italic => self.italic = !self.italic,
            Format::Underline => self.underline = !self.underline,
            Format::Strike => self.strike = !self.strike,
            Format::Size(n) => self.size = n,
            Format::Family(f) => self.face = f,
            Format::Ink(c) => self.fg = Some(c),
            Format::Marker(c) => self.bg = Some(c),
            Format::Clear => *self = Default::default(),
        }
    }

    fn with_css(mut self, css: &str) -> Option<Self> {
        for property in css.split(';').filter(|v| !v.trim().is_empty()) {
            let (k, v) = property.split_once(':')?;
            let value = v.trim();
            match k.trim() {
                "font-size" => {
                    self.size = value.strip_suffix("px")?.parse::<u8>().ok()?.clamp(10, 60)
                }
                "font-family" => {
                    self.face = match value {
                        "monospace" => Face::Mono,
                        "serif" => Face::Serif,
                        "sans-serif" => Face::Sans,
                        _ => return None,
                    }
                }
                "color" => self.fg = Some(Color32::from_hex(value).ok()?),
                "background-color" => self.bg = Some(Color32::from_hex(value).ok()?),
                _ => return None,
            }
        }
        Some(self)
    }

    fn markup(self, text: &str, out: &mut String) {
        if self
            == (Self {
                face: Face::Mono,
                ..Default::default()
            })
            && !text.contains('`')
        {
            out.push('`');
            out.push_str(text);
            out.push('`');
            return;
        }
        let mut css = String::new();
        if self.size != 0 {
            css.push_str(&format!("font-size:{}px;", self.size));
        }
        match self.face {
            Face::Mono => css.push_str("font-family:monospace;"),
            Face::Serif => css.push_str("font-family:serif;"),
            Face::Sans => (),
        }
        for (key, col) in [("color", self.fg), ("background-color", self.bg)] {
            if let Some(c) = col {
                css.push_str(&format!("{key}:#{:02x}{:02x}{:02x};", c.r(), c.g(), c.b()));
            }
        }
        if !css.is_empty() {
            out.push_str(&format!("<span style=\"{css}\">"));
        }
        let tags = [
            (self.bold, "<strong>", "</strong>"),
            (self.italic, "<em>", "</em>"),
            (self.underline, "<u>", "</u>"),
            (self.strike, "<s>", "</s>"),
        ];
        for (on, start, _) in tags {
            if on {
                out.push_str(start);
            }
        }
        out.push_str(text);
        for (on, _, end) in tags.into_iter().rev() {
            if on {
                out.push_str(end);
            }
        }
        if !css.is_empty() {
            out.push_str("</span>");
        }
    }

    fn format(self, ui: &egui::Ui, heading: usize) -> TextFormat {
        let color = self.fg.unwrap_or_else(|| ui.visuals().text_color());
        let stroke = Stroke::new(1.0_f32, color);
        let bold = self.bold || heading > 0;
        let family = match (self.face, bold) {
            (Face::Mono, false) => FontFamily::Monospace,
            (Face::Mono, true) => FontFamily::Name("mono-bold".into()),
            (Face::Serif, false) => FontFamily::Name("serif".into()),
            (Face::Serif, true) => FontFamily::Name("serif-bold".into()),
            (Face::Sans, true) => FontFamily::Name("bold".into()),
            _ => FontFamily::Proportional,
        };
        let size = if self.size > 0 {
            self.size as f32
        } else {
            [15., 27., 23., 20., 18., 17., 16.][heading.min(6)]
        };
        TextFormat {
            font_id: FontId::new(size, family),
            color,
            italics: self.italic,
            background: self.bg.unwrap_or(Color32::TRANSPARENT),
            underline: if self.underline { stroke } else { Stroke::NONE },
            strikethrough: if self.strike { stroke } else { Stroke::NONE },
            ..Default::default()
        }
    }
}

pub fn fonts(ctx: &egui::Context) {
    let mut defs = egui::FontDefinitions::default();
    for (name, file, alt) in [
        ("bold", "DejaVuSans-Bold.ttf", "NotoSans-Bold.ttf"),
        ("serif", "DejaVuSerif.ttf", "NotoSerif-Regular.ttf"),
        ("serif-bold", "DejaVuSerif-Bold.ttf", "NotoSerif-Bold.ttf"),
        (
            "mono-bold",
            "DejaVuSansMono-Bold.ttf",
            "NotoSansMono-Bold.ttf",
        ),
    ] {
        let mut list = defs.families[&if name.starts_with("mono") {
            FontFamily::Monospace
        } else {
            FontFamily::Proportional
        }]
            .clone();
        let data = [
            format!("truetype/dejavu/{file}"),
            format!("dejavu-sans-fonts/{file}"),
            format!("dejavu-serif-fonts/{file}"),
            format!("dejavu-sans-mono-fonts/{file}"),
            format!("google-noto/{alt}"),
            format!("truetype/noto/{alt}"),
            format!("dejavu/{file}"),
        ]
        .iter()
        .find_map(|p| std::fs::read(format!("/usr/share/fonts/{p}")).ok());
        if let Some(data) = data {
            defs.font_data
                .insert(name.into(), egui::FontData::from_owned(data).into());
            list.insert(0, name.into());
        }
        defs.families.insert(FontFamily::Name(name.into()), list);
    }
    ctx.set_fonts(defs);
}

#[derive(Default)]
pub struct Inline {
    pub plain: String,
    pub styles: Vec<Style>,
}

impl Inline {
    pub fn parse(text: &str) -> Self {
        let mut doc = Self::default();
        doc.read(text, Style::default(), 0);
        doc
    }

    fn read(&mut self, mut text: &str, style: Style, depth: u8) {
        // Avoid rescanning the tail for every unmatched opening tag.
        let mut unmatched = std::collections::HashSet::new();
        let mut escaped = false;
        while !text.is_empty() {
            if !escaped && depth < 12 && matches!(text.as_bytes()[0], b'<' | b'*' | b'~' | b'`') {
                if let Some((inner, styled, rest)) = span(text, style, &mut unmatched) {
                    if text.starts_with('`') {
                        self.plain.push_str(inner);
                        self.styles.extend(inner.chars().map(|_| styled));
                    } else {
                        self.read(inner, styled, depth + 1);
                    }
                    text = rest;
                    continue;
                }
            }
            let ch = text.chars().next().unwrap();
            escaped = ch == '\\' && !escaped;
            self.plain.push(ch);
            self.styles.push(style);
            text = &text[ch.len_utf8()..];
        }
    }

    pub fn apply(&mut self, range: Range<usize>, action: Format) {
        let count = self.styles.len();
        for style in &mut self.styles[range.start.min(count)..range.end.min(count)] {
            style.apply(action);
        }
    }

    pub fn update(&mut self, next: String, typing: Option<Style>) {
        let start = next
            .chars()
            .zip(self.plain.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let len = next.chars().count();
        let old = self.styles.len();
        let end = next
            .chars()
            .rev()
            .zip(self.plain.chars().rev())
            .take(len.min(old) - start)
            .take_while(|(a, b)| a == b)
            .count();
        let style = typing
            .or_else(|| self.styles.get(start.saturating_sub(1)).copied())
            .unwrap_or_default();
        self.styles.splice(
            start..old - end,
            std::iter::repeat_n(style, len - start - end),
        );
        self.plain = next;
    }

    fn runs(&self, mut visit: impl FnMut(&str, Style)) {
        let mut start = 0;
        let mut style = self.styles.first().copied().unwrap_or_default();
        for ((pos, ch), &s) in self.plain.char_indices().zip(&self.styles) {
            if style != s || ch == '\n' {
                if start < pos {
                    visit(&self.plain[start..pos], style);
                }
                start = pos;
                style = s;
                if ch == '\n' {
                    visit("\n", Style::default());
                    start += 1;
                }
            }
        }
        visit(&self.plain[start..], style);
    }
    pub fn markdown(&self) -> String {
        let mut out = String::new();
        self.runs(|s, style| {
            if !s.is_empty() {
                style.markup(s, &mut out)
            }
        });
        out
    }
    pub fn layout(&self, ui: &egui::Ui, heading: usize) -> LayoutJob {
        let mut job = LayoutJob::default();
        self.runs(|s, style| job.append(s, 0., style.format(ui, heading)));
        job
    }
}

fn span<'a>(
    s: &'a str,
    style: Style,
    unmatched: &mut std::collections::HashSet<&'static str>,
) -> Option<(&'a str, Style, &'a str)> {
    if let Some(after) = s.strip_prefix("<span style=\"") {
        if unmatched.contains("</span>") {
            return None;
        }
        let limit = after.floor_char_boundary(256.min(after.len()));
        let (css, _) = after[..limit].split_once("\">")?;
        let tail = &after[css.len() + 2..];
        let (inner, rest) = tail.split_once("</span>").or_else(|| {
            unmatched.insert("</span>");
            None
        })?;
        return Some((inner, style.with_css(css)?, rest));
    }
    for (start, end, op) in [
        ("<strong>", "</strong>", Format::Bold),
        ("<em>", "</em>", Format::Italic),
        ("<u>", "</u>", Format::Underline),
        ("<s>", "</s>", Format::Strike),
        ("**", "**", Format::Bold),
        ("*", "*", Format::Italic),
        ("~~", "~~", Format::Strike),
        ("`", "`", Format::Family(Face::Mono)),
    ] {
        if let Some(tail) = s.strip_prefix(start) {
            if unmatched.contains(end) {
                return None;
            }
            let (inner, rest) = tail.split_once(end).or_else(|| {
                unmatched.insert(end);
                None
            })?;
            if inner.is_empty()
                || (matches!(start, "*" | "**" | "~~")
                    && (inner.starts_with(char::is_whitespace)
                        || inner.ends_with(char::is_whitespace)
                        || inner
                            .as_bytes()
                            .iter()
                            .rev()
                            .take_while(|&&b| b == b'\\')
                            .count()
                            % 2
                            == 1
                        || (start == "*"
                            && inner.starts_with('.')
                            && !rest.starts_with(char::is_whitespace)
                            && !rest.is_empty())))
            {
                return None;
            }
            let mut styled = style;
            styled.apply(op);
            return Some((inner, styled, rest));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_masks_and_escaped_stars_survive_visual_edits() {
        for raw in ["Files: *.rs and *.toml", "a * b * c", r"\*literal\*"] {
            let mut doc = Inline::parse(raw);
            assert_eq!(doc.plain, raw);
            doc.update(format!("{raw}!"), None);
            assert_eq!(doc.markdown(), format!("{raw}!"));
        }
        let doc = Inline::parse("*.rs and *italic*");
        assert_eq!(doc.plain, "*.rs and italic");
        assert!(doc.styles.last().unwrap().italic);
    }
}
