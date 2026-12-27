use crate::i18n::{msg, msg_fmt};
use crate::{
    i18n::{tr, tr_fmt, Lang},
    library::asset_path,
};
use anyhow::{ensure, Context, Result};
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
const SNIFF_LIMIT: usize = 64 * 1024;
const MAX_COLUMNS: usize = 1024;
const MAX_CELLS: usize = 250_000;
const MAX_CSV_BYTES: usize = 8 * 1024 * 1024;
const MAX_SNAPSHOT_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Windows1251,
}

struct CsvPreview {
    encoding: Encoding,
    header: csv::ByteRecord,
    rows: Vec<csv::ByteRecord>,
}

impl CsvPreview {
    fn decode(&self) -> (Vec<String>, Vec<Vec<String>>) {
        let decode = |record: &csv::ByteRecord| {
            record
                .iter()
                .map(|bytes| match self.encoding {
                    Encoding::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
                    Encoding::Windows1251 => decode_cp1251(bytes),
                })
                .collect::<Vec<_>>()
        };
        let mut headers = decode(&self.header);
        let width = self
            .rows
            .iter()
            .map(csv::ByteRecord::len)
            .max()
            .unwrap_or_default();
        while headers.len() < width {
            headers.push(msg_fmt(
                "table.column",
                &[("count", &(headers.len() + 1).to_string())],
            ));
        }
        // egui ends each row explicitly. Missing trailing cells need no storage.
        (headers, self.rows.iter().map(decode).collect())
    }
}

pub struct Table {
    csv: Option<CsvPreview>,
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
        let (headers, rows, truncated, csv) = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
        {
            let (csv, truncated) = load_csv(&path)?;
            let (headers, rows) = csv.decode();
            (headers, rows, truncated, Some(csv))
        } else {
            let (headers, rows, truncated) = load_snapshot(&path)?;
            (headers, rows, truncated, None)
        };
        let search_rows = Self::index(&rows);
        let filtered: Vec<usize> = (0..rows.len()).collect();
        Ok(Self {
            csv,
            headers,
            rows,
            search_rows,
            filtered,
            filter: String::new(),
            page: 0,
            truncated,
        })
    }

    fn index(rows: &[Vec<String>]) -> Vec<String> {
        rows.iter()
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
            .collect()
    }

    fn set_encoding(&mut self, encoding: Encoding) {
        let Some(csv) = &mut self.csv else { return };
        if encoding == csv.encoding {
            return;
        }
        csv.encoding = encoding;
        (self.headers, self.rows) = csv.decode();
        self.search_rows = Self::index(&self.rows);
        self.set_filter(&self.filter.clone());
    }

    pub fn set_filter(&mut self, query: &str) {
        query.clone_into(&mut self.filter);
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
        if let Some(csv) = &self.csv {
            let mut encoding = csv.encoding;
            ui.horizontal_wrapped(|ui| {
                ui.label(tr(lang, "table.encoding"));
                ui.selectable_value(&mut encoding, Encoding::Utf8, "UTF-8");
                ui.selectable_value(&mut encoding, Encoding::Windows1251, "Windows-1251");
            });
            self.set_encoding(encoding);
        }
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
                    egui::RichText::new(tr(lang, "table.truncated"))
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

fn detect_csv_delimiter(sample: &[u8]) -> u8 {
    let bytes = sample.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(sample);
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
    best.0
}

fn decode_cp1251(bytes: &[u8]) -> String {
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

fn load_csv(path: &Path) -> Result<(CsvPreview, bool)> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_CSV_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let delimiter = detect_csv_delimiter(&bytes[..bytes.len().min(SNIFF_LIMIT)]);
    // Bound the parser's offset array even for a single record made only of delimiters.
    let limit = bytes
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == delimiter)
        .nth(MAX_CELLS)
        .map_or(MAX_CSV_BYTES, |(pos, _)| pos.min(MAX_CSV_BYTES));
    let limited = bytes.len() > limit;
    bytes.truncate(limit);
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_reader(bytes.as_slice());
    let header = reader.byte_headers()?.clone();
    ensure!(
        header.len() <= MAX_COLUMNS && (!limited || reader.position().byte() < limit as u64),
        msg("table.limit")
    );
    let mut cells = header.len();
    let mut rows = Vec::new();
    let mut truncated = limited;
    let valid_utf8 =
        |rec: &csv::ByteRecord| rec.iter().all(|cell| std::str::from_utf8(cell).is_ok());
    let mut utf8 = valid_utf8(&header);
    let mut record = csv::ByteRecord::new();
    while reader.read_byte_record(&mut record)? {
        cells += record.len();
        if rows.len() >= MAX_PREVIEW_ROWS
            || cells > MAX_CELLS
            || record.len() > MAX_COLUMNS
            || (limited && reader.position().byte() >= limit as u64)
        {
            truncated = true;
            break;
        }
        utf8 &= valid_utf8(&record);
        rows.push(std::mem::take(&mut record));
    }
    let encoding = if utf8 {
        Encoding::Utf8
    } else {
        Encoding::Windows1251
    };
    Ok((
        CsvPreview {
            header,
            rows,
            encoding,
        },
        truncated,
    ))
}

fn load_snapshot(path: &Path) -> Result<(Vec<String>, Vec<Vec<String>>, bool)> {
    let file = fs::File::open(path)?;
    ensure!(
        file.metadata()?.len() <= MAX_SNAPSHOT_BYTES,
        msg("table.limit")
    );
    let mut snapshot: Value =
        serde_json::from_reader(BufReader::new(file.take(MAX_SNAPSHOT_BYTES)))?;
    let raw_rows = snapshot["rows"]
        .as_array_mut()
        .context(msg("error.no_rows"))?;
    let mut raw_rows = std::mem::take(raw_rows);
    let mut truncated = raw_rows.len() > MAX_PREVIEW_ROWS;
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
        .take(MAX_COLUMNS + 1)
        .map(str::to_owned)
        .collect();

    ensure!(headers.len() <= MAX_COLUMNS, msg("table.limit"));
    let row_limit = MAX_CELLS / headers.len().max(1);
    truncated |= raw_rows.len() > row_limit;
    raw_rows.truncate(row_limit);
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

    #[test]
    fn csv_uses_one_encoding_for_the_preview_and_can_switch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let lib = Library::open(dir.path())?;
        let file = lib.root.join("files/test.csv");
        fs::write(&file, b"key,\xd0\xb0\n1,\xd2\xe5\xf1\xf2\n2,\xd0\xb0\n")?;
        let mut table = Table::open(&lib.root, "files/test.csv")?;
        assert_eq!(table.headers[1], "Р°");
        assert_eq!(table.rows[0][1], "Тест");
        assert_eq!(table.rows[1][1], "Р°");
        table.set_filter("Р°");
        assert_eq!(table.filtered, [1]);
        table.set_encoding(Encoding::Utf8);
        assert_eq!(table.rows[1][1], "а");
        assert!(table.filtered.is_empty());
        table.set_encoding(Encoding::Windows1251);
        assert_eq!(table.filtered, [1]);
        Ok(())
    }
    #[test]
    fn wide_records_do_not_pad_narrow_rows_or_exceed_the_preview_budget() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("table.csv");
        fs::write(
            &file,
            format!("key,value\n{}\n{}", ",".repeat(999), "1,2\n".repeat(999)),
        )?;
        let (data, truncated) = load_csv(&file)?;
        let (headers, rows) = data.decode();
        assert!(!truncated);
        assert_eq!(headers.len(), 1000);
        assert_eq!(rows.iter().map(Vec::len).sum::<usize>(), 2998);
        fs::write(&file, format!("a,b\n1,2\n{}", ",".repeat(MAX_COLUMNS)))?;
        let (data, truncated) = load_csv(&file)?;
        assert!(truncated);
        assert_eq!(data.rows.len(), 1);
        let columns = (0..1000)
            .map(|k| serde_json::json!({"name":k.to_string()}))
            .collect::<Vec<_>>();
        let value = serde_json::json!({"table":{"columns":columns},"rows":vec![serde_json::json!({});1000]});
        fs::write(&file, value.to_string())?;
        let (headers, rows, truncated) = load_snapshot(&file)?;
        assert!(truncated && headers.len() * rows.len() <= MAX_CELLS);
        Ok(())
    }
}
