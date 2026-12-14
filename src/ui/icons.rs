use eframe::egui::{self, Color32, Rect, Vec2};

// Each cell corresponds to one 24-unit tile in icons.svg, in left-to-right order.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Icon {
    Folder,
    Layers,
    Server,
    Key,
    Book,
    Terminal,
    Box,
    Hash,
    Star,
    Spark,
    Play,
    Network,
    Grid,
    Clock,
    Trash,
    Inbox,
    Pin,
    Right,
    Down,
    Check,
}

// Keep the original stored IDs so existing sections pick up their icons on first launch.
pub(super) const SECTIONS: [(&str, Icon, &str); 12] = [
    ("", Icon::Folder, "kind.folder"),
    ("◆", Icon::Layers, "template.infra"),
    ("▣", Icon::Server, "template.servers"),
    ("●", Icon::Key, "template.access"),
    ("≡", Icon::Book, "template.docs"),
    (">_", Icon::Terminal, "template.commands"),
    ("□", Icon::Box, "org.box"),
    ("#", Icon::Hash, "nav.tags"),
    ("★", Icon::Star, "nav.favorites"),
    ("✦", Icon::Spark, "template.prompts"),
    ("▶", Icon::Play, "template.automation"),
    ("@network", Icon::Network, "template.network"),
];

const SIDE: usize = 48;
const COUNT: usize = Icon::Check as usize + 1;
const MASK: &[u8; SIDE * SIDE * COUNT] = include_bytes!(concat!(env!("OUT_DIR"), "/icons.alpha"));

impl Icon {
    pub(super) fn section(key: &str) -> Option<Self> {
        SECTIONS
            .iter()
            .find(|&&(id, _, _)| id == key)
            .map(|&(_, icon, _)| icon)
    }

    pub(super) fn image(self, ui: &egui::Ui, size: f32, tint: Color32) -> egui::Image<'static> {
        let id = egui::Id::new("workspace-icons");
        let texture = ui
            .data(|data| data.get_temp::<egui::TextureHandle>(id))
            .unwrap_or_else(|| {
                let image = egui::ColorImage {
                    size: [SIDE * COUNT, SIDE],
                    pixels: MASK
                        .iter()
                        .copied()
                        .map(Color32::from_white_alpha)
                        .collect(),
                };
                let texture = ui
                    .ctx()
                    .load_texture("workspace-icons", image, Default::default());
                ui.data_mut(|data| data.insert_temp(id, texture.clone()));
                texture
            });
        let tile = self as usize;
        let uv = Rect::from_x_y_ranges(
            tile as f32 / COUNT as f32..=(tile + 1) as f32 / COUNT as f32,
            0.0..=1.0,
        );
        egui::Image::new((texture.id(), Vec2::splat(size)))
            .uv(uv)
            .tint(tint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_tile_has_a_visible_icon_and_transparent_edges() {
        for tile in 0..COUNT {
            let mut opaque = 0;
            for row in MASK.as_chunks::<{ SIDE * COUNT }>().0 {
                let pixels = &row[tile * SIDE..(tile + 1) * SIDE];
                assert_eq!((pixels[0], pixels[SIDE - 1]), (0, 0));
                opaque += pixels.iter().filter(|&&a| a > 128).count();
            }
            assert!(opaque > 60, "empty icon {tile}");
        }
    }
}
