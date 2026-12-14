use crate::i18n::{msg, msg_fmt};
use crate::{
    i18n::{tr, tr_fmt, Lang},
    library::asset_path,
};
use anyhow::{Context, Result};
use eframe::egui;
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    io::{BufReader, Read},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

const PAGE: usize = 25;
const MAX_PREVIEW_ROWS: usize = 10_000;
const SNIFF_LIMIT: u64 = 64 * 1024;

pub struct Table {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    search_rows: Vec<String>,
    filtered: Vec<usize>,
    filter: String,
    page: usize,
    truncated: bool,
}

pub enum TableState {
    Loading {
        asset: String,
        rx: mpsc::Receiver<Result<Table>>,
    },
    Ready {
        asset: String,
        result: Result<Table>,
    },
}

impl TableState {
    pub fn asset(&self) -> &str {
        match self {
            Self::Loading { asset, .. } | Self::Ready { asset, .. } => asset,
        }
    }

    pub fn start(root: PathBuf, asset: String, ctx: egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let asset_clone = asset.clone();
        thread::spawn(move || {
            let result = Table::open(&root, &asset_clone);
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        Self::Loading { asset, rx }
    }

    pub fn poll(&mut self) {
        if let Self::Loading { asset, rx } = self {
            if let Ok(result) = rx.try_recv() {
                let asset = std::mem::take(asset);
                *self = Self::Ready { asset, result };
            }
        }
    }
}

impl Table {
    pub fn open(root: &Path, relative: &str) -> Result<Self> {
        let path = asset_path(root, relative)?;
        let (headers, rows, truncated) = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
        {
            load_csv(&path)?
        } else {
            load_snapshot(&path)?
        };
        let search_rows: Vec<String> = rows
            .iter()
            .map(|row| {
                let mut joined = String::new();
                for (i, cell) in row.iter().enumerate() {
                    if i > 0 {
                        joined.push('\0');
                    }
                    joined.push_str(&cell.to_lowercase());
                }
                joined
            })
            .collect();
        let filtered: Vec<usize> = (0..rows.len()).collect();
        Ok(Self {
            headers,
            rows,
            search_rows,
            filtered,
            filter: String::new(),
            page: 0,
            truncated,
        })
    }

    pub fn set_filter(&mut self, query: &str) {
        let trimmed = query.trim();
        let needle = trimmed.to_lowercase();
        self.filtered.clear();
        if needle.is_empty() {
            self.filtered.extend(0..self.rows.len());
        } else {
            for (idx, row_text) in self.search_rows.iter().enumerate() {
                if row_text.contains(&needle) {
                    self.filtered.push(idx);
                }
            }
        }
        self.page = 0;
    }

    /// Render the table viewer. Returns `Some(cell_text)` when the user clicks a cell to copy.
    pub fn show(&mut self, ui: &mut egui::Ui, lang: Lang) -> Option<String> {
        let mut copied = None;
        ui.horizontal(|ui| {
            let edit = ui.add_sized(
                [(ui.available_width() - 34.).max(80.), 28.],
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text(tr(lang, "table.filter_hint")),
            );
            if edit.changed() {
                let q = self.filter.clone();
                self.set_filter(&q);
            }
            if ui
                .add_enabled(!self.filter.is_empty(), egui::Button::new("×"))
                .on_hover_text(tr(lang, "table.clear_filter"))
                .clicked()
            {
                self.filter.clear();
                self.set_filter("");
            }
        });

        let total = self.filtered.len();
        let total_pages = total.div_ceil(PAGE).max(1);
        if self.page >= total_pages {
            self.page = total_pages - 1;
        }
        let first = self.page * PAGE;
        let last = (first + PAGE).min(total);
        let has_next = last < total;

        ui.horizontal_wrapped(|ui| {
            if total == 0 {
                ui.label(tr(lang, "table.no_rows"));
            } else {
                ui.label(tr_fmt(
                    lang,
                    "table.rows_range",
                    &[
                        ("first", &(first + 1).to_string()),
                        ("last", &last.to_string()),
                        ("total", &total.to_string()),
                        ("all", &self.rows.len().to_string()),
                    ],
                ));
            }
            if self.truncated {
                ui.label(
                    egui::RichText::new(tr_fmt(
                        lang,
                        "table.truncated",
                        &[("limit", &MAX_PREVIEW_ROWS.to_string())],
                    ))
                    .small()
                    .weak(),
                );
            }
            if self.page > 0 || has_next {
                if ui
                    .add_enabled(self.page > 0, egui::Button::new(tr(lang, "table.prev")))
                    .clicked()
                {
                    self.page -= 1;
                }
                if ui
                    .add_enabled(has_next, egui::Button::new(tr(lang, "table.next")))
                    .clicked()
                {
                    self.page += 1;
                }
            }
        });

        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .id_salt("table-scroll")
            .show(ui, |ui| {
                egui::Grid::new("table-grid")
                    .striped(true)
                    .min_col_width(72.)
                    .max_col_width(260.)
                    .show(ui, |ui| {
                        for h in &self.headers {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for &row_idx in &self.filtered[first..last] {
                            let row = &self.rows[row_idx];
                            for cell in row {
                                let resp = ui
                                    .add(egui::Label::new(cell).wrap().sense(egui::Sense::click()))
                                    .on_hover_text(tr(lang, "table.copy_cell_tip"));
                                if resp.clicked() && !cell.is_empty() {
                                    copied = Some(cell.clone());
                                }
                            }
                            ui.end_row();
                        }
                    });
            });
        copied
    }
}

fn detect_csv_delimiter(path: &Path) -> Result<u8> {
    let mut sample = Vec::new();
    fs::File::open(path)?
        .take(SNIFF_LIMIT)
        .read_to_end(&mut sample)?;
    let bytes = sample.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&sample);
    // Stop at the first newline outside quotes so multiline quoted headers are counted accurately.
    let mut end = bytes.len();
    let mut in_quotes = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                if in_quotes && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 1;
                } else {
                    in_quotes = !in_quotes;
                }
            }
            b'\n' if !in_quotes => {
                end = i;
                break;
            }
            _ => {}
        }
        i += 1;
    }
    let header_bytes = &bytes[..end];
    let mut best = (b',', 0usize);
    for candidate in *b",;\t" {
        let mut quoted = false;
        let mut count = 0usize;
        let mut idx = 0;
        while idx < header_bytes.len() {
            let b = header_bytes[idx];
            if b == b'"' {
                if quoted && idx + 1 < header_bytes.len() && header_bytes[idx + 1] == b'"' {
                    idx += 1;
                } else {
                    quoted = !quoted;
                }
            } else if !quoted && b == candidate {
                count += 1;
            }
            idx += 1;
        }
        if count > best.1 {
            best = (candidate, count);
        }
    }
    Ok(best.0)
}

fn decode_utf8_or_cp1251(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    const CP1251_HIGH: [char; 128] = [
        '\u{0402}', '\u{0403}', '\u{201A}', '\u{0453}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{20AC}', '\u{2030}', '\u{0409}', '\u{2039}', '\u{040A}', '\u{040C}',
        '\u{040B}', '\u{040F}', '\u{0452}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}',
        '\u{2022}', '\u{2013}', '\u{2014}', '\u{FFFD}', '\u{2122}', '\u{0459}', '\u{203A}',
        '\u{045A}', '\u{045C}', '\u{045B}', '\u{045F}', '\u{00A0}', '\u{040E}', '\u{045E}',
        '\u{0408}', '\u{00A4}', '\u{0490}', '\u{00A6}', '\u{00A7}', '\u{0401}', '\u{00A9}',
        '\u{0404}', '\u{00AB}', '\u{00AC}', '\u{00AD}', '\u{00AE}', '\u{0407}', '\u{00B0}',
        '\u{00B1}', '\u{0406}', '\u{0456}', '\u{0491}', '\u{00B5}', '\u{00B6}', '\u{00B7}',
        '\u{0451}', '\u{2116}', '\u{0454}', '\u{00BB}', '\u{0458}', '\u{0405}', '\u{0455}',
        '\u{0457}', 'А', 'Б', 'В', 'Г', 'Д', 'Е', 'Ж', 'З', 'И', 'Й', 'К', 'Л', 'М', 'Н', 'О', 'П',
        'Р', 'С', 'Т', 'У', 'Ф', 'Х', 'Ц', 'Ч', 'Ш', 'Щ', 'Ъ', 'Ы', 'Ь', 'Э', 'Ю', 'Я', 'а', 'б',
        'в', 'г', 'д', 'е', 'ж', 'з', 'и', 'й', 'к', 'л', 'м', 'н', 'о', 'п', 'р', 'с', 'т', 'у',
        'ф', 'х', 'ц', 'ч', 'ш', 'щ', 'ъ', 'ы', 'ь', 'э', 'ю', 'я',
    ];
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b < 0x80 {
            out.push(b as char);
        } else {
            out.push(CP1251_HIGH[(b - 0x80) as usize]);
        }
    }
    out
}

fn load_csv(path: &Path) -> Result<(Vec<String>, Vec<Vec<String>>, bool)> {
    let delimiter = detect_csv_delimiter(path)?;
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_path(path)?;
    let mut headers: Vec<String> = reader
        .byte_headers()?
        .iter()
        .map(decode_utf8_or_cp1251)
        .collect();
    if let Some(first) = headers.first_mut() {
        if let Some(stripped) = first.strip_prefix('\u{feff}') {
            *first = stripped.to_owned();
        }
    }
    let mut rows = Vec::new();
    let mut truncated = false;
    for record in reader.byte_records() {
        let rec = record?;
        if rows.len() >= MAX_PREVIEW_ROWS {
            truncated = true;
            break;
        }
        let row: Vec<String> = rec.iter().map(decode_utf8_or_cp1251).collect();
        while headers.len() < row.len() {
            headers.push(msg_fmt(
                "table.column",
                &[("count", &(headers.len() + 1).to_string())],
            ));
        }
        rows.push(row);
    }
    let width = headers.len();
    for row in &mut rows {
        row.resize(width, String::new());
    }
    Ok((headers, rows, truncated))
}

fn load_snapshot(path: &Path) -> Result<(Vec<String>, Vec<Vec<String>>, bool)> {
    let mut snapshot: Value = serde_json::from_reader(BufReader::new(fs::File::open(path)?))?;
    let raw_rows = snapshot["rows"]
        .as_array_mut()
        .context(msg("error.no_rows"))?;
    let mut raw_rows = std::mem::take(raw_rows);
    let truncated = raw_rows.len() > MAX_PREVIEW_ROWS;
    raw_rows.truncate(MAX_PREVIEW_ROWS);

    let mut seen = HashSet::new();
    let fields = snapshot["table"]["columns"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["name"].as_str());
    let keys = raw_rows
        .iter()
        .filter_map(Value::as_object)
        .flat_map(|r| r.keys().map(String::as_str));
    let headers: Vec<String> = fields
        .chain(keys)
        .filter(|k| seen.insert(*k))
        .map(str::to_owned)
        .collect();

    let rows: Vec<Vec<String>> = raw_rows
        .into_iter()
        .map(|row| {
            headers
                .iter()
                .map(|key| match row.get(key) {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_string(),
                })
                .collect()
        })
        .collect();
    Ok((headers, rows, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{library::Library, model::EntryKind};

    #[test]
    fn opens_snapshot_and_semicolon_bom_csv_with_filtering() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let snapshot = serde_json::json!({
            "table": {"columns": [{"name": "z"}, {"name": "a"}]},
            "rows": [{"a": false, "z": "пример", "id": 1}]
        });
        lib.snapshot(1, EntryKind::Table, "example", "demo", &snapshot)?;

        let csv_path = dir.path().join("excel.CSV");
        let mut text = String::from("\u{feff}Имя;Описание\r\n");
        for n in 0..26 {
            text.push_str(&format!("строка_{n};\"один; два\nтри\"\r\n"));
        }
        fs::write(&csv_path, text)?;
        lib.import(1, &csv_path)?;

        let entries = lib.entry_summaries()?;
        let csv_entry = entries.iter().find(|e| e.title == "excel.CSV").unwrap();
        let snap_entry = entries.iter().find(|e| e.title == "demo").unwrap();

        let mut csv_table = Table::open(&lib.root, csv_entry.asset.as_deref().unwrap())?;
        assert_eq!(csv_table.headers, ["Имя", "Описание"]);
        assert_eq!(csv_table.rows.len(), 26);
        assert_eq!(csv_table.rows[0], ["строка_0", "один; два\nтри"]);
        csv_table.set_filter("строка_25");
        assert_eq!(csv_table.filtered.len(), 1);
        assert_eq!(csv_table.rows[csv_table.filtered[0]][0], "строка_25");

        let snap_table = Table::open(&lib.root, snap_entry.asset.as_deref().unwrap())?;
        assert_eq!(snap_table.headers, ["z", "a", "id"]);
        assert_eq!(snap_table.rows[0], ["пример", "false", "1"]);
        Ok(())
    }

    #[test]
    fn csv_supports_cp1251_wide_rows_and_multiline_quoted_headers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        // "Имя\nКлиента";Город\r\nИван;Москва;Лишняя
        let mut raw = Vec::new();
        // CP1251 bytes: И=0xC8, м=0xEC, я=0xFF, Г=0xC3, о=0xEE, р=0xF0, д=0xE4
        raw.extend_from_slice(b"\"\xC8\xEC\xFF\n1\";\xC3\xEE\xF0\xEE\xE4\r\n");
        // П=0xCF, р=0xF0, и=0xE8, в=0xE2, е=0xE5, т=0xF2
        raw.extend_from_slice(b"\xCF\xF0\xE8\xE2\xE5\xF2;MSK;EXTRA\r\n");
        let csv_path = dir.path().join("cp1251.csv");
        fs::write(&csv_path, raw)?;
        lib.import(1, &csv_path)?;

        let entry = lib.entry_summaries()?.pop().unwrap();
        let mut table = Table::open(&lib.root, entry.asset.as_deref().unwrap())?;
        assert_eq!(table.headers, ["Имя\n1", "Город", "Колонка 3"]);
        assert_eq!(table.rows[0], ["Привет", "MSK", "EXTRA"]);
        table.set_filter("привет");
        assert_eq!(table.filtered, vec![0]);
        Ok(())
    }
}
