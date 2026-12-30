use crate::{
    app::App,
    i18n::{msg, tr},
    library::Library,
    remote::Remote,
    ui::secret_field,
};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use serde_json::Value;
use std::{collections::HashMap, sync::mpsc};
use zeroize::Zeroizing;

struct Node {
    name: String,
    position: egui::Pos2,
    info: String,
    search: String,
}
pub struct Flow {
    data: Value,
    nodes: Vec<Node>,
    links: Vec<(usize, usize)>,
    dependencies: Vec<String>,
    search: String,
    selected: usize,
    zoom: f32,
    base: String,
    key: Zeroizing<String>,
    review: bool,
    job: Option<mpsc::Receiver<Result<()>>>,
    status: String,
}
fn reference(v: &Value) -> Option<&str> {
    v.as_str().or_else(|| v["value"].as_str())
}
impl Flow {
    pub fn forget_key(&mut self) {
        self.key = Default::default();
        self.review = false;
    }
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn load(lib: &Library, asset: &str) -> Result<Self> {
        Self::build(serde_json::from_str(&crate::notebook::workflow(
            lib, asset,
        )?)?)
    }
    fn build(data: Value) -> Result<Self> {
        let items = data["nodes"]
            .as_array()
            .context(msg("error.n8n_response"))?;
        ensure!(!items.is_empty() && items.len() <= 1500, msg("flow.limit"));
        let mut nodes = Vec::new();
        let mut ids = HashMap::new();
        let mut deps = std::collections::BTreeSet::new();
        let mut min = egui::pos2(f32::MAX, f32::MAX);
        for (i, node) in items.iter().enumerate() {
            let name = node["name"].as_str().context(msg("error.n8n_response"))?;
            ids.insert(name, i);
            let xy = |axis: usize, default: usize| {
                (node["position"][axis]
                    .as_f64()
                    .unwrap_or(default as f64)
                    .clamp(-30000., 30000.) as f32)
                    * 0.8
            };
            let position = egui::pos2(xy(0, (i % 6) * 240), xy(1, (i / 6) * 120));
            min = min.min(position);
            for (key, kind) in [("workflowId", "Workflow"), ("dataTableId", "Data Table")] {
                if let Some(id) = reference(&node["parameters"][key]) {
                    deps.insert(format!("{kind} · {id}"));
                }
            }
            if let Some(creds) = node["credentials"].as_object() {
                for (kind, c) in creds {
                    deps.insert(format!(
                        "Credential · {kind} · {}",
                        c["name"].as_str().unwrap_or("—")
                    ));
                }
            }
            let info = serde_json::to_string_pretty(node)?;
            nodes.push(Node {
                name: name.into(),
                position,
                search: info.to_lowercase(),
                info,
            });
        }
        for node in &mut nodes {
            node.position -= min.to_vec2();
        }
        let mut links = Vec::new();
        if let Some(graph) = data["connections"].as_object() {
            for (source, ports) in graph {
                let Some(&from) = ids.get(source.as_str()) else {
                    continue;
                };
                for groups in ports.as_object().into_iter().flat_map(|m| m.values()) {
                    for link in groups
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_array)
                        .flatten()
                    {
                        if let Some(&to) = link["node"].as_str().and_then(|name| ids.get(name)) {
                            links.push((from, to));
                        }
                    }
                }
            }
        }
        ensure!(links.len() <= 10000, msg("flow.limit"));
        Ok(Self {
            data,
            nodes,
            links,
            dependencies: deps.into_iter().collect(),
            search: String::new(),
            selected: 0,
            zoom: 1.,
            base: String::new(),
            key: Default::default(),
            review: false,
            job: None,
            status: String::new(),
        })
    }
    fn graph(&mut self, ui: &mut egui::Ui) {
        let size = egui::vec2(144., 44.) * self.zoom;
        let extent = self
            .nodes
            .iter()
            .fold(egui::Vec2::ZERO, |m, n| m.max(n.position.to_vec2()))
            * self.zoom
            + size
            + egui::vec2(20., 20.);
        let (_, area) = ui.allocate_space(extent);
        let rect = |i: usize| {
            egui::Rect::from_min_size(
                area.min + egui::vec2(10., 10.) + self.nodes[i].position.to_vec2() * self.zoom,
                size,
            )
        };
        for &(from, to) in &self.links {
            let a = rect(from);
            let b = rect(to);
            let (start, end) = if a.center().x <= b.center().x {
                (a.right_center(), b.left_center())
            } else {
                (a.left_center(), b.right_center())
            };
            let color = if [from, to].contains(&self.selected) {
                ui.visuals().hyperlink_color
            } else {
                ui.visuals().weak_text_color()
            };
            if start.distance(end) > 1. {
                ui.painter()
                    .arrow(start, end - start, egui::Stroke::new(1.3_f32, color));
            }
        }
        let query = self.search.to_lowercase();
        for (i, node) in self.nodes.iter().enumerate() {
            let r = rect(i);
            if !ui.is_rect_visible(r) {
                continue;
            }
            let response = ui
                .interact(r, ui.scope_id().with(i), egui::Sense::click())
                .on_hover_text(&node.name);
            if response.clicked() {
                self.selected = i;
            }
            let fill = if i == self.selected {
                ui.visuals().selection.bg_fill
            } else if response.hovered() {
                ui.visuals().widgets.hovered.bg_fill
            } else {
                ui.visuals().widgets.inactive.bg_fill
            };
            ui.painter().rect_filled(r, 6., fill);
            let color = if query.is_empty() || node.search.contains(&query) {
                ui.visuals().text_color()
            } else {
                ui.visuals().weak_text_color()
            };
            ui.painter()
                .with_clip_rect(r.intersect(ui.clip_rect()))
                .text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    &node.name,
                    egui::FontId::proportional(13. * self.zoom),
                    color,
                );
        }
    }
}
pub fn window(app: &mut App, ctx: &egui::Context) {
    let lang = app.lang();
    let Some(f) = &mut app.flow else { return };
    if let Some(rx) = &f.job {
        if let Ok(result) = rx.try_recv() {
            f.job = None;
            f.status = match result {
                Ok(()) => tr(lang, "flow.done").into(),
                Err(e) => e.to_string(),
            };
        }
    }
    let mut open = true;
    egui::Window::new(tr(lang, "flow.title"))
        .open(&mut open)
        .default_size([850., 620.])
        .show(ctx, |ui| {
            ui.strong(f.data["name"].as_str().unwrap_or("Workflow"));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut f.search).hint_text(tr(lang, "flow.find")));
                ui.add(egui::Slider::new(&mut f.zoom, 0.5..=1.6).suffix("×"));
            });
            let q = f.search.to_lowercase();
            egui::ScrollArea::horizontal()
                .id_salt("matched")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (i, n) in f
                            .nodes
                            .iter()
                            .enumerate()
                            .filter(|(_, n)| n.search.contains(&q))
                        {
                            ui.selectable_value(&mut f.selected, i, &n.name);
                        }
                    });
                });
            egui::ScrollArea::both()
                .id_salt("canvas")
                .max_height(240.)
                .auto_shrink([false, false])
                .show(ui, |ui| f.graph(ui));
            ui.collapsing(tr(lang, "flow.dep"), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("dep")
                    .max_height(100.)
                    .show(ui, |ui| {
                        for dep in &f.dependencies {
                            ui.label(dep);
                        }
                    });
            });
            egui::ScrollArea::both()
                .id_salt(("params", f.selected))
                .max_height(140.)
                .show(ui, |ui| {
                    ui.monospace(&f.nodes[f.selected].info);
                });
            ui.collapsing(tr(lang, "flow.send"), |ui| {
                ui.weak(tr(lang, "flow.warn"));
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut f.base)
                            .hint_text("https://n8n.example.org"),
                    )
                    .changed()
                {
                    f.review = false;
                }
                secret_field(
                    ui,
                    egui::TextEdit::singleline(&mut *f.key).hint_text("API key"),
                    f.job.is_none(),
                );
                ui.checkbox(&mut f.review, tr(lang, "flow.confirm"));
                if ui
                    .add_enabled(
                        f.review && f.job.is_none(),
                        egui::Button::new(tr(lang, "flow.send")),
                    )
                    .clicked()
                {
                    match Remote::new(&f.base, &f.key) {
                        Err(e) => f.status = e.to_string(),
                        Ok(remote) => {
                            f.review = false;
                            f.key = Default::default();
                            f.status.clear();
                            let (tx, rx) = mpsc::channel();
                            f.job = Some(rx);
                            let data = f.data.clone();
                            let ctx = ctx.clone();
                            std::thread::spawn(move || {
                                let _ = tx.send(remote.create_copy(&data));
                                ctx.request_repaint();
                            });
                        }
                    }
                }
            });
            if f.job.is_some() {
                ui.spinner();
            }
            ui.label(&f.status);
        });
    if !open && f.job.is_none() {
        app.flow = None;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn graph_keeps_branches_and_dependencies() {
        let flow=Flow::build(serde_json::json!({"nodes":[{"name":"a","parameters":{"workflowId":{"value":"7"}}},{"name":"b","parameters":{"dataTableId":"test"}},{"name":"c"}],"connections":{"a":{"main":[[{"node":"b"}],[{"node":"c"}]]}}})).unwrap();
        assert_eq!(flow.links, [(0, 1), (0, 2)]);
        assert_eq!(flow.dependencies, ["Data Table · test", "Workflow · 7"]);
    }
}
