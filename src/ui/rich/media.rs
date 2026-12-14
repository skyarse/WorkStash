use crate::{
    i18n::msg,
    library::{asset_path, Library},
    model::JoplinMeta,
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use image::DynamicImage;
use std::{
    collections::VecDeque,
    io::{Cursor, Read},
};

const LIMIT: u64 = 24 * 1024 * 1024;
fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    let reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let (w, h) = reader.into_dimensions()?;
    ensure!(
        u64::from(w) * u64::from(h) <= 16_000_000,
        msg("rich.image_limit")
    );
    Ok(image::load_from_memory(bytes)?)
}

fn clipboard() -> Result<DynamicImage> {
    use wl_clipboard_rs::paste::{get_contents, ClipboardType, MimeType, Seat};
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        for mime in ["image/png", "image/jpeg"] {
            if let Ok((pipe, _)) = get_contents(
                ClipboardType::Regular,
                Seat::Unspecified,
                MimeType::Specific(mime),
            ) {
                let mut bytes = Vec::new();
                pipe.take(LIMIT + 1).read_to_end(&mut bytes)?;
                ensure!(bytes.len() as u64 <= LIMIT, msg("rich.image_limit"));
                return decode(&bytes);
            }
        }
    }
    let raw = arboard::Clipboard::new()?
        .get_image()
        .context(msg("rich.no_image"))?;
    ensure!(
        raw.width.saturating_mul(raw.height) <= 16_000_000,
        msg("rich.image_limit")
    );
    let data =
        image::RgbaImage::from_raw(raw.width as u32, raw.height as u32, raw.bytes.into_owned())
            .context(msg("rich.no_image"))?;
    Ok(DynamicImage::ImageRgba8(data))
}

pub fn dropped(lib: &Library, slot: &str, path: &std::path::Path) -> Result<String> {
    ensure!(
        path.is_file() && path.metadata()?.len() <= LIMIT,
        msg("rich.image_limit")
    );
    save(lib, slot, decode(&std::fs::read(path)?)?)
}

pub fn paste(lib: &Library, slot: &str) -> Result<String> {
    save(lib, slot, clipboard()?)
}

fn save(lib: &Library, slot: &str, picture: DynamicImage) -> Result<String> {
    let mut bytes = Cursor::new(Vec::new());
    picture.write_to(&mut bytes, image::ImageFormat::Png)?;
    ensure!(bytes.position() <= LIMIT, msg("rich.image_limit"));
    let key: String = lib.db.query_row(
        "INSERT INTO note_images(slot,data) VALUES(?,?) RETURNING key",
        rusqlite::params![slot, bytes.into_inner()],
        |r| r.get(0),
    )?;
    Ok(format!("![{}](workstash-image:{key})", msg("rich.image")))
}

#[derive(Default)]
pub struct Images(VecDeque<(String, Option<egui::TextureHandle>)>);

fn load(lib: &Library, meta: Option<&JoplinMeta>, url: &str) -> Result<DynamicImage> {
    let bytes = if let Some(key) = url.strip_prefix("workstash-image:") {
        lib.db.query_row(
            "SELECT data FROM note_images WHERE key=? AND length(data)<=?",
            rusqlite::params![key, LIMIT],
            |r| r.get::<_, Vec<u8>>(0),
        )?
    } else {
        let id = url
            .strip_prefix("joplin://")
            .or_else(|| url.strip_prefix(":/"))
            .context(msg("rich.no_image"))?;
        let rel = meta
            .and_then(|m| {
                m.attachments
                    .iter()
                    .find(|a| a.item_id.eq_ignore_ascii_case(id))
            })
            .and_then(|a| a.asset.as_ref())
            .context(msg("rich.no_image"))?;
        let path = asset_path(&lib.root, rel)?;
        ensure!(path.metadata()?.len() <= LIMIT, msg("rich.image_limit"));
        std::fs::read(path)?
    };
    decode(&bytes)
}

impl Images {
    pub fn show(&mut self, ui: &mut egui::Ui, lib: &Library, meta: Option<&JoplinMeta>, url: &str) {
        let key = format!("{}:{url}", meta.map_or("", |m| m.batch.as_str()));
        if !self.0.iter().any(|(s, _)| s == &key) {
            let bounds =
                egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), 320.));
            if !ui.is_rect_visible(bounds) {
                ui.allocate_space(bounds.size());
                return;
            }
            let texture = load(lib, meta, url).ok().map(|img| {
                let resized = if img.width() > 960 || img.height() > 640 {
                    img.thumbnail(960, 640)
                } else {
                    img
                };
                let data = egui::ColorImage::from_rgba_unmultiplied(
                    [resized.width() as usize, resized.height() as usize],
                    resized.to_rgba8().as_raw(),
                );
                ui.ctx().load_texture(&key, data, Default::default())
            });
            if self.0.len() >= 8 {
                self.0.pop_front();
            }
            self.0.push_back((key.clone(), texture));
        }
        if let Some(texture) = self
            .0
            .iter()
            .find(|(s, _)| s == &key)
            .and_then(|(_, tex)| tex.as_ref())
        {
            ui.add(
                egui::Image::new(texture)
                    .max_size(egui::vec2(ui.available_width(), 320.))
                    .shrink_to_fit(),
            );
        } else {
            ui.weak(msg("rich.no_image"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::EntryKind;
    #[test]
    fn removed_image_is_collected_only_after_its_last_version_expires() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let md = save(&lib, "new/text", DynamicImage::new_rgba8(8, 8))?;
        let url = super::super::blocks::picture(&md).unwrap();
        let id = lib.save_text(None, 1, EntryKind::Note, "test", &md, &[])?;
        for n in 1..=20 {
            lib.save_text(Some(id), 1, EntryKind::Note, "test", &n.to_string(), &[])?;
        }
        assert!(load(&lib, None, url).is_ok());
        lib.save_text(Some(id), 1, EntryKind::Note, "test", "21", &[])?;
        assert!(load(&lib, None, url).is_err());
        Ok(())
    }

    #[test]
    fn saved_image_survives_reopen_and_trash_until_purge() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(dir.path())?;
        let md = save(&lib, "new/text", DynamicImage::new_rgba8(32, 32))?;
        let url = super::super::blocks::picture(&md).unwrap();
        let id = lib.save_text(None, 1, EntryKind::Note, "test", &md, &[])?;
        let dest = dir.path().join("export.md");
        lib.export_entry_file(id, &dest)?;
        assert!(std::fs::read_to_string(&dest)?.contains("](data:image/png;base64,iVBOR"));
        let other = lib.save_text(None, 1, EntryKind::Note, "other", &md, &[])?;
        lib.export_entry_file(other, &dest)?;
        assert_eq!(std::fs::read_to_string(&dest)?, md);
        drop(lib);
        let mut lib = Library::open(dir.path())?;
        lib.trash_entries(&[id])?;
        assert_eq!(load(&lib, None, url)?.width(), 32);
        lib.purge_trash(&[id])?;
        assert!(load(&lib, None, url).is_err());
        Ok(())
    }
}
