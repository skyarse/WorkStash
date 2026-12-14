use std::collections::{HashMap, HashSet};

/// Extract unique `{{variable}}` placeholder names in order of first appearance.
pub fn extract_variables(template: &str) -> Vec<String> {
    let mut vars = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            break;
        };
        let raw_name = &after_open[..close];
        if raw_name.contains("{{") || raw_name.contains('\n') {
            rest = after_open;
            continue;
        }
        let name = raw_name.trim();
        if !name.is_empty() && seen.insert(name.to_owned()) {
            vars.push(name.to_owned());
        }
        rest = &after_open[close + 2..];
    }
    vars
}

/// Replace `{{variable}}` placeholders with supplied values without mutating the source template.
pub fn render_template(template: &str, values: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            out.push_str("{{");
            out.push_str(after_open);
            return out;
        };
        let raw_name = &after_open[..close];
        if raw_name.contains("{{") || raw_name.contains('\n') {
            out.push_str("{{");
            rest = after_open;
            continue;
        }
        let name = raw_name.trim();
        if !name.is_empty() {
            if let Some(val) = values.get(name) {
                out.push_str(val);
                rest = &after_open[close + 2..];
                continue;
            }
        }
        out.push_str("{{");
        out.push_str(raw_name);
        out.push_str("}}");
        rest = &after_open[close + 2..];
    }
    out.push_str(rest);
    out
}

pub fn initial_values(vars: &[String]) -> HashMap<String, String> {
    vars.iter()
        .map(|var| {
            let first = var
                .split_once('=')
                .map(|(_, choices)| choices.split('|').next().unwrap_or("").trim())
                .unwrap_or_default();
            (var.clone(), first.to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_defaults_and_choices_work_before_and_after_editing() {
        let template = "{{name}} {{lang=Rust}} {{tone=short|long}} {{tone=short|long}}";
        let mut vals = initial_values(&extract_variables(template));
        assert_eq!(render_template(template, &vals), " Rust short short");
        vals.insert("tone=short|long".into(), "long".into());
        vals.insert("lang=Rust".into(), String::new());
        assert_eq!(render_template(template, &vals), "  long long");
    }

    #[test]
    fn extracts_unique_variables_in_order_and_renders() {
        let tpl = "Напиши {{ формат }} на тему «{{ тема }}» для {{ аудитория }}. Повтори {{тема}}.";
        let vars = extract_variables(tpl);
        assert_eq!(vars, vec!["формат", "тема", "аудитория"]);

        let mut values = HashMap::new();
        values.insert("формат".into(), "пост".into());
        values.insert("тема".into(), "Rust".into());
        values.insert("аудитория".into(), "разработчиков".into());
        assert_eq!(
            render_template(tpl, &values),
            "Напиши пост на тему «Rust» для разработчиков. Повтори Rust."
        );
    }

    #[test]
    fn ignores_empty_multiline_and_unclosed_braces() {
        let tpl = "{{}} {{a\nb}} {{unclosed and {{valid}}";
        assert_eq!(extract_variables(tpl), vec!["valid"]);
        let mut values = HashMap::new();
        values.insert("valid".into(), "OK".into());
        assert_eq!(
            render_template(tpl, &values),
            "{{}} {{a\nb}} {{unclosed and OK"
        );
    }
}
