use crate::i18n::{msg, tr, Lang};
use eframe::egui;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

type Key<'a> = (bool, &'a str);
type Edge<'a> = (&'a str, usize, Key<'a>, &'a str, i64);
#[derive(Default)]
struct Graph<'a> {
    nodes: BTreeMap<Key<'a>, &'a Value>,
    outgoing: BTreeMap<Key<'a>, BTreeSet<Edge<'a>>>,
}
fn graph(data: &Value) -> Graph<'_> {
    let mut g = Graph::default();
    let mut ids = BTreeMap::new();
    for n in data["nodes"].as_array().into_iter().flatten() {
        if let Some(name) = n["name"].as_str() {
            let id = n["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map_or((false, name), |id| (true, id));
            ids.insert(name, id);
            g.nodes.insert(id, n);
        }
    }
    for (name, ports) in data["connections"].as_object().into_iter().flatten() {
        let Some(id) = ids.get(name.as_str()) else {
            continue;
        };
        for (port, groups) in ports.as_object().into_iter().flatten() {
            for (index, targets) in groups.as_array().into_iter().flatten().enumerate() {
                for t in targets.as_array().into_iter().flatten() {
                    if let Some(target) = t["node"].as_str() {
                        let to = ids.get(target).copied().unwrap_or((false, target));
                        g.outgoing.entry(*id).or_default().insert((
                            port,
                            index,
                            to,
                            t["type"].as_str().unwrap_or(""),
                            t["index"].as_i64().unwrap_or(0),
                        ));
                    }
                }
            }
        }
    }
    g
}
#[derive(Default)]
pub struct Changes([Vec<String>; 4]);
const LABELS: [&str; 4] = ["nd.add", "nd.remove", "nd.edit", "nd.link"];
impl Changes {
    pub fn between(old: &Value, new: &Value) -> Self {
        let mut c = Self::default();
        let a = graph(old);
        let b = graph(new);
        for (id, v) in &b.nodes {
            let name = v["name"].as_str().unwrap_or_default();
            let Some(u) = a.nodes.get(id) else {
                c.0[0].push(name.into());
                continue;
            };
            let fields: BTreeSet<_> = [u, v]
                .iter()
                .flat_map(|x| x.as_object().into_iter().flat_map(|m| m.keys()))
                .filter(|k| k.as_str() != "position" && u.get(*k) != v.get(*k))
                .map(String::as_str)
                .collect();
            if !fields.is_empty() {
                let old_name = u["name"].as_str().unwrap_or_default();
                let label = if old_name != name {
                    format!("{old_name} → {name}")
                } else {
                    name.into()
                };
                c.0[2].push(format!(
                    "{label} · {}",
                    fields.into_iter().collect::<Vec<_>>().join(", ")
                ));
            }
            if a.outgoing.get(id) != b.outgoing.get(id) {
                c.0[3].push(name.into());
            }
        }
        for (id, n) in &a.nodes {
            if !b.nodes.contains_key(id) {
                c.0[1].push(n["name"].as_str().unwrap_or_default().into());
            }
        }
        c
    }
    pub fn summary(&self) -> Vec<String> {
        let mut parts = vec![];
        for (i, nodes) in self.0.iter().enumerate().filter(|(_, n)| !n.is_empty()) {
            let names = nodes
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            if i < 2 {
                parts.push(crate::i18n::msg_fmt(
                    ["snapshot.nodes_added", "snapshot.nodes_removed"][i],
                    &[("count", &nodes.len().to_string()), ("nodes", &names)],
                ));
            } else {
                parts.push(format!("{} ({}) · {names}", msg(LABELS[i]), nodes.len()));
            }
        }
        parts
    }
    pub fn panel(&self, ui: &mut egui::Ui, lang: Lang) {
        use egui::Color32;
        let colors = [
            Color32::from_rgb(27, 156, 98),
            ui.visuals().error_fg_color,
            ui.visuals().warn_fg_color,
            ui.visuals().hyperlink_color,
        ];
        egui::ScrollArea::vertical()
            .id_salt("nodes")
            .max_height(155.)
            .show(ui, |ui| {
                for (i, nodes) in self.0.iter().enumerate().filter(|(_, n)| !n.is_empty()) {
                    ui.colored_label(
                        colors[i],
                        format!("{} ({})", tr(lang, LABELS[i]), nodes.len()),
                    );
                    ui.horizontal_wrapped(|ui| {
                        for n in nodes {
                            ui.group(|ui| {
                                ui.label(n);
                            });
                        }
                    });
                }
            });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn rename_does_not_break_links() {
        let a = json!({"nodes":[{"id":"a","name":"A"},{"id":"b","name":"B"}],"connections":{"A":{"main":[[{"node":"B"}]]}}});
        let mut b = a.clone();
        b["nodes"][1]["name"] = json!("C");
        b["connections"]["A"]["main"][0][0]["node"] = json!("C");
        assert_eq!(
            Changes::between(&a, &b).0.each_ref().map(Vec::len),
            [0, 0, 1, 0]
        );
        b["connections"]["A"]["main"][0][0]["index"] = json!(2);
        b["nodes"][0]["parameters"] = json!({"n":1});
        assert_eq!(
            Changes::between(&a, &b).0.each_ref().map(Vec::len),
            [0, 0, 2, 1]
        );
        assert_eq!(
            Changes::between(&a, &json!({"nodes":[{"name":"D"}]}))
                .0
                .each_ref()
                .map(Vec::len),
            [1, 2, 0, 0]
        );
    }
}
