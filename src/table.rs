use crate::library::asset_path;
use anyhow::{Context, Result};
use eframe::egui;
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

const PAGE: usize = 25;

pub struct Table {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    filtered: Vec<usize>,
    filter: String,
    page: usize,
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
        let (headers, rows) = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
        {
            load_csv(&path)?
        } else {
            load_snapshot(&path)?
        };
        let filtered: Vec<usize> = (0..rows.len()).collect();
        Ok(Self {
            headers,
            rows,
            filtered,
            filter: String::new(),
            page: 0,
        })
    }

    pub fn set_filter(&mut self, query: &str) {
        let trimmed = query.trim();
        let needle = trimmed.to_lowercase();
        self.filtered.clear();
        if needle.is_empty() {
            self.filtered.extend(0..self.rows.len());
        } else {
            for (idx, row) in self.rows.iter().enumerate() {
                if row.iter().any(|cell| cell.to_lowercase().contains(&needle)) {
                    self.filtered.push(idx);
                }
            }
        }
        self.page = 0;
    }

    /// Render the table viewer. Returns `Some(cell_text)` when the user clicks a cell to copy.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let mut copied = None;
        ui.horizontal(|ui| {
            let edit = ui.add_sized(
                [(ui.available_width() - 34.).max(80.), 28.],
                egui::TextEdit::singleline(&mut self.filter).hint_text("Фильтр по строкам…"),
            );
            if edit.changed() {
                let q = self.filter.clone();
                self.set_filter(&q);
            }
            if ui
                .add_enabled(!self.filter.is_empty(), egui::Button::new("×"))
                .on_hover_text("Сбросить фильтр")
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
                ui.label("Нет строк");
            } else {
                ui.label(format!(
                    "Строки {}–{} из {} (всего {})",
                    first + 1,
                    last,
                    total,
                    self.rows.len()
                ));
            }
            if self.page > 0 || has_next {
                if ui
                    .add_enabled(self.page > 0, egui::Button::new("Назад"))
                    .clicked()
                {
                    self.page -= 1;
                }
                if ui
                    .add_enabled(has_next, egui::Button::new("Далее"))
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
                                    .on_hover_text("Нажмите, чтобы скопировать значение");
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
    let mut reader = BufReader::new(fs::File::open(path)?);
    let mut first_line = String::new();
    reader.read_line(&mut first_line)?;
    let line = first_line.trim_start_matches('\u{feff}');
    let mut best = (b',', 0usize);
    for candidate in *b",;\t" {
        let mut in_quotes = false;
        let mut count = 0usize;
        for &b in line.as_bytes() {
            if b == b'"' {
                in_quotes = !in_quotes;
            } else if !in_quotes && b == candidate {
                count += 1;
            }
        }
        if count > best.1 {
            best = (candidate, count);
        }
    }
    Ok(best.0)
}

fn load_csv(path: &Path) -> Result<(Vec<String>, Vec<Vec<String>>)> {
    let delimiter = detect_csv_delimiter(path)?;
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_path(path)?;
    let mut headers: Vec<String> = reader.headers()?.iter().map(str::to_owned).collect();
    if let Some(first) = headers.first_mut() {
        if let Some(stripped) = first.strip_prefix('\u{feff}') {
            *first = stripped.to_owned();
        }
    }
    let mut rows = Vec::new();
    for record in reader.records() {
        let rec = record?;
        let mut row: Vec<String> = rec.iter().map(str::to_owned).collect();
        row.resize(headers.len(), String::new());
        rows.push(row);
    }
    Ok((headers, rows))
}

fn load_snapshot(path: &Path) -> Result<(Vec<String>, Vec<Vec<String>>)> {
    let mut snapshot: Value = serde_json::from_reader(BufReader::new(fs::File::open(path)?))?;
    let raw_rows = snapshot["rows"]
        .as_array_mut()
        .context("В сохранённой таблице нет строк")?;
    let raw_rows = std::mem::take(raw_rows);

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
    Ok((headers, rows))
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
}
