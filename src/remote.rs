use crate::i18n::{msg, msg_fmt};
use crate::{library::extract_workflow_credentials, model::EntryKind};
use anyhow::{anyhow, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashSet},
    io::Read,
    time::Duration,
};
use url::Url;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Resource {
    Workflow,
    Table,
}

impl Resource {
    fn path(self) -> &'static str {
        match self {
            Self::Workflow => "workflows",
            Self::Table => "data-tables",
        }
    }

    pub fn entry_kind(self) -> EntryKind {
        match self {
            Self::Workflow => EntryKind::Workflow,
            Self::Table => EntryKind::Table,
        }
    }
}

pub struct Remote {
    agent: ureq::Agent,
    root: Url,
    key: Zeroizing<String>,
}

pub struct Choice {
    pub id: String,
    pub name: String,
    pub source_url: String,
}

pub struct Snapshot {
    pub kind: Resource,
    pub source: String,
    pub title: String,
    pub value: Value,
}

/// Normalize an n8n server URL (HTTPS, lowercase host, no credentials/query/fragment,
/// no trailing `/` or `/api/v1`) so saved profiles match imported `source` URLs reliably.
pub fn normalize_base_url(base: &str) -> Result<String> {
    let mut url = Url::parse(base.trim()).context(msg("error.https"))?;
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        msg("error.n8n_https")
    );
    let mut path = url.path().trim_end_matches('/').to_owned();
    if let Some(stripped) = path.strip_suffix("/api/v1") {
        path = stripped.trim_end_matches('/').to_owned();
    }
    url.set_path(&path);
    Ok(url.to_string().trim_end_matches('/').to_owned())
}

fn copy_payload(data: &Value) -> Result<Value> {
    ensure!(
        data["nodes"].is_array() && data["connections"].is_object(),
        msg("error.n8n_response")
    );
    let name = data["name"].as_str().unwrap_or("Workflow");
    Ok(
        json!({"name":format!("{name} (WorkStash)"),"nodes":data["nodes"],"connections":data["connections"],"settings":{}}),
    )
}
impl Remote {
    pub fn create_copy(&self, data: &Value) -> Result<()> {
        let url = self.endpoint(&["workflows"])?;
        let r = self
            .agent
            .post(url.as_str())
            .set("X-N8N-API-KEY", &self.key)
            .send_json(copy_payload(data)?)
            .map_err(|e| match e {
                ureq::Error::Status(code, _) => {
                    anyhow!(msg_fmt("error.n8n_http", &[("code", &code.to_string())]))
                }
                _ => anyhow!(msg("error.n8n_connection")),
            })?;
        ensure!((200..300).contains(&r.status()), msg("error.redirect"));
        Ok(())
    }
    pub fn new(base: &str, key: &str) -> Result<Self> {
        let normalized = normalize_base_url(base)?;
        let mut root = Url::parse(&normalized)?;
        let trimmed_key = key.trim();
        ensure!(!trimmed_key.is_empty(), msg("error.enter_key"));
        let path = root.path().trim_end_matches('/');
        root.set_path(&format!("{path}/api/v1"));
        Ok(Self {
            agent: ureq::AgentBuilder::new()
                .redirects(0)
                .timeout(Duration::from_secs(30))
                .build(),
            root,
            key: Zeroizing::new(trimmed_key.to_owned()),
        })
    }

    fn endpoint(&self, segments: &[&str]) -> Result<Url> {
        let mut url = self.root.clone();
        for s in segments {
            ensure!(!s.is_empty() && *s != "." && *s != "..", msg("error.id"));
            url.path_segments_mut()
                .map_err(|_| anyhow!(msg("error.address")))?
                .pop_if_empty()
                .push(s);
        }
        Ok(url)
    }

    fn get_with_size(&self, url: &Url) -> Result<(Value, usize)> {
        let r = self
            .agent
            .get(url.as_str())
            .set("X-N8N-API-KEY", &self.key)
            .call()
            .map_err(|e| match e {
                ureq::Error::Status(code, _) => {
                    anyhow!(msg_fmt("error.n8n_http", &[("code", &code.to_string())]))
                }
                _ => anyhow!(msg("error.n8n_connection")),
            })?;
        ensure!((200..300).contains(&r.status()), msg("error.redirect"));
        let mut bytes = Vec::new();
        r.into_reader()
            .take(32 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 32 * 1024 * 1024, msg("error.response_size"));
        let size = bytes.len();
        let value = serde_json::from_slice(&bytes).context(msg("error.n8n_response"))?;
        Ok((value, size))
    }

    fn get(&self, url: &Url) -> Result<Value> {
        Ok(self.get_with_size(url)?.0)
    }

    fn pages(&self, url: Url) -> Result<Vec<Value>> {
        let mut rows = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = HashSet::new();
        let mut total = 0usize;
        loop {
            let mut page = url.clone();
            page.query_pairs_mut().append_pair("limit", "100");
            if let Some(c) = &cursor {
                page.query_pairs_mut().append_pair("cursor", c);
            }
            let (mut response, page_bytes) = self.get_with_size(&page)?;
            total = total.saturating_add(page_bytes);
            ensure!(total <= 64 * 1024 * 1024, msg("error.page_size"));
            let data = response["data"]
                .as_array_mut()
                .context(msg("error.no_data"))?;
            rows.append(data);
            match response["nextCursor"].as_str().filter(|s| !s.is_empty()) {
                None => return Ok(rows),
                Some(c) => {
                    ensure!(
                        seen.insert(c.to_owned()) && seen.len() < 2000,
                        msg("error.pagination")
                    );
                    cursor = Some(c.to_owned());
                }
            }
        }
    }

    pub fn list(&self, kind: Resource) -> Result<Vec<Choice>> {
        self.pages(self.endpoint(&[kind.path()])?)?
            .into_iter()
            .map(|v| {
                let id = v["id"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| v["id"].as_i64().map(|n| n.to_string()))
                    .context(msg("error.no_id"))?;
                let name = v["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&id)
                    .to_owned();
                let source_url = self.endpoint(&[kind.path(), &id])?.to_string();
                Ok(Choice {
                    id,
                    name,
                    source_url,
                })
            })
            .collect()
    }

    pub fn download(&self, kind: Resource, id: &str) -> Result<Snapshot> {
        let url = self.endpoint(&[kind.path(), id])?;
        let meta = self.get(&url)?;
        let title = meta["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_owned();
        let value = if kind == Resource::Table {
            json!({
                "table": meta,
                "rows": self.pages(self.endpoint(&[kind.path(), id, "rows"])?)?,
            })
        } else {
            ensure!(meta["nodes"].is_array(), msg("error.no_nodes"));
            meta
        };
        Ok(Snapshot {
            kind,
            title,
            source: url.to_string(),
            value,
        })
    }
}

/// Parse an imported n8n `source` URL back into `(base_url, Resource, resource_id)`
/// so saved workflows/tables can be refreshed with one click.
pub fn parse_source_url(source: &str) -> Option<(String, Resource, String)> {
    let url = Url::parse(source).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.collect();
    if segments.len() < 4 {
        return None;
    }
    let raw_id = *segments.last()?;
    let id = percent_decode(raw_id)?;
    if id.is_empty() || id == "." || id == ".." {
        return None;
    }
    let kind_seg = segments[segments.len() - 2];
    let kind = match kind_seg {
        "workflows" => Resource::Workflow,
        "data-tables" => Resource::Table,
        _ => return None,
    };
    let prefix = &segments[..segments.len() - 2];
    if prefix.len() < 2 || prefix[prefix.len() - 2] != "api" || prefix[prefix.len() - 1] != "v1" {
        return None;
    }
    let mut base = url.clone();
    let base_segments = &prefix[..prefix.len() - 2];
    let base_path = if base_segments.is_empty() {
        String::new()
    } else {
        format!("/{}", base_segments.join("/"))
    };
    base.set_path(&base_path);
    Some((base.to_string().trim_end_matches('/').to_owned(), kind, id))
}

/// Build a concise human-readable diff summary between an existing snapshot and a refreshed one.
pub fn diff_snapshots(kind: EntryKind, old_val: &Value, new_val: &Value) -> String {
    match kind {
        EntryKind::Workflow => {
            let old_nodes: BTreeSet<&str> = old_val["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|n| n["name"].as_str())
                .collect();
            let new_nodes: BTreeSet<&str> = new_val["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|n| n["name"].as_str())
                .collect();
            let added_nodes: Vec<&str> = new_nodes.difference(&old_nodes).copied().collect();
            let removed_nodes: Vec<&str> = old_nodes.difference(&new_nodes).copied().collect();

            let old_creds: BTreeSet<String> = extract_workflow_credentials(old_val)
                .into_iter()
                .map(|c| format!("{} ({})", c.name, c.cred_type))
                .collect();
            let new_creds: BTreeSet<String> = extract_workflow_credentials(new_val)
                .into_iter()
                .map(|c| format!("{} ({})", c.name, c.cred_type))
                .collect();
            let added_creds: Vec<&str> = new_creds
                .difference(&old_creds)
                .map(String::as_str)
                .collect();
            let removed_creds: Vec<&str> = old_creds
                .difference(&new_creds)
                .map(String::as_str)
                .collect();

            let mut parts = Vec::new();
            if !added_nodes.is_empty() {
                parts.push(msg_fmt(
                    "snapshot.nodes_added",
                    &[
                        ("count", &added_nodes.len().to_string()),
                        ("nodes", &added_nodes.join(", ")),
                    ],
                ));
            }
            if !removed_nodes.is_empty() {
                parts.push(msg_fmt(
                    "snapshot.nodes_removed",
                    &[
                        ("count", &removed_nodes.len().to_string()),
                        ("nodes", &removed_nodes.join(", ")),
                    ],
                ));
            }
            if !added_creds.is_empty() {
                parts.push(format!("+credentials: {}", added_creds.join(", ")));
            }
            if !removed_creds.is_empty() {
                parts.push(format!("-credentials: {}", removed_creds.join(", ")));
            }
            if parts.is_empty() {
                if old_val == new_val {
                    msg("snapshot.same").into()
                } else {
                    msg("snapshot.parameters").into()
                }
            } else {
                parts.join(" · ")
            }
        }
        EntryKind::Table => {
            let old_rows = old_val["rows"].as_array().map_or(0, Vec::len) as isize;
            let new_rows = new_val["rows"].as_array().map_or(0, Vec::len) as isize;
            let delta = new_rows - old_rows;
            let old_cols: BTreeSet<&str> = old_val["table"]["columns"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["name"].as_str())
                .collect();
            let new_cols: BTreeSet<&str> = new_val["table"]["columns"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["name"].as_str())
                .collect();
            let added_cols: Vec<&str> = new_cols.difference(&old_cols).copied().collect();
            let removed_cols: Vec<&str> = old_cols.difference(&new_cols).copied().collect();
            let mut parts = Vec::new();
            if delta > 0 {
                parts.push(msg_fmt(
                    "snapshot.more_rows",
                    &[
                        ("old_rows", &old_rows.to_string()),
                        ("new_rows", &new_rows.to_string()),
                        ("delta", &delta.to_string()),
                    ],
                ));
            } else if delta < 0 {
                parts.push(msg_fmt(
                    "snapshot.fewer_rows",
                    &[
                        ("old_rows", &old_rows.to_string()),
                        ("new_rows", &new_rows.to_string()),
                        ("delta", &delta.to_string()),
                    ],
                ));
            } else {
                parts.push(msg_fmt(
                    "snapshot.row_count",
                    &[("new_rows", &new_rows.to_string())],
                ));
            }
            if !added_cols.is_empty() {
                parts.push(msg_fmt(
                    "snapshot.columns_added",
                    &[("names", &added_cols.join(", "))],
                ));
            }
            if !removed_cols.is_empty() {
                parts.push(msg_fmt(
                    "snapshot.columns_removed",
                    &[("names", &removed_cols.join(", "))],
                ));
            }
            parts.join(" · ")
        }
        _ => msg("snapshot.updated").into(),
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn workflow_copy_omits_identity_activation_and_execution_history() {
        let data = serde_json::json!({"id":"7","nodes":[],"connections":{},"active":true,"pinData":{},"settings":{"errorWorkflow":"9"}});
        let copy = super::copy_payload(&data).unwrap();
        assert_eq!(
            copy,
            serde_json::json!({"name":"Workflow (WorkStash)","nodes":[],"connections":{},"settings":{}})
        );
    }
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn key_stays_on_https_server_and_ids_stay_in_path() -> Result<()> {
        for bad in [
            "http://n8n.example",
            "https://user:password@n8n.example",
            "https://n8n.example/?token=1",
        ] {
            assert!(Remote::new(bad, "dummy").is_err());
        }
        let r = Remote::new("https://n8n.example/sub/api/v1/", "dummy")?;
        assert_eq!(
            r.endpoint(&["workflows", "a/b"])?.as_str(),
            "https://n8n.example/sub/api/v1/workflows/a%2Fb"
        );
        assert!(r.endpoint(&[".."]).is_err());
        assert_eq!(
            parse_source_url("https://n8n.example/sub/api/v1/workflows/42"),
            Some((
                "https://n8n.example/sub".into(),
                Resource::Workflow,
                "42".into()
            ))
        );
        assert_eq!(
            parse_source_url("https://N8N.Example/sub/api/v1/workflows/a%2Fb"),
            Some((
                "https://n8n.example/sub".into(),
                Resource::Workflow,
                "a/b".into()
            ))
        );
        assert_eq!(
            normalize_base_url("  https://N8N.Example/sub/api/v1/ ")?,
            "https://n8n.example/sub"
        );
        let trimmed = Remote::new("https://n8n.example", "  secret-key \n")?;
        assert_eq!(trimmed.key.as_str(), "secret-key");
        Ok(())
    }

    #[test]
    fn downloads_all_table_rows_with_get() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let responses = [
            (
                "/api/v1/data-tables?limit=100",
                r#"{"data":[{"id":"t1","name":"Example"}],"nextCursor":null}"#,
            ),
            (
                "/api/v1/data-tables/t1",
                r#"{"id":"t1","name":"Example","columns":[]}"#,
            ),
            (
                "/api/v1/data-tables/t1/rows?limit=100",
                r#"{"data":[{"id":1}],"nextCursor":"A+B"}"#,
            ),
            (
                "/api/v1/data-tables/t1/rows?limit=100&cursor=A%2BB",
                r#"{"data":[{"id":2}],"nextCursor":null}"#,
            ),
        ];
        let server = thread::spawn(move || {
            for (path, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let lines: Vec<_> = BufReader::new(&stream)
                    .lines()
                    .map_while(std::result::Result::ok)
                    .take_while(|l| !l.is_empty())
                    .collect();
                assert_eq!(lines[0], format!("GET {path} HTTP/1.1"));
                assert!(lines
                    .iter()
                    .any(|l| l.eq_ignore_ascii_case("x-n8n-api-key: dummy")));
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let r = Remote {
            root: Url::parse(&format!("http://{address}/api/v1"))?,
            key: Zeroizing::new("dummy".into()),
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(3))
                .build(),
        };
        let list = r.list(Resource::Table)?;
        let snapshot = r.download(Resource::Table, &list[0].id)?;
        assert_eq!(snapshot.title, "Example");
        assert_eq!(snapshot.value["rows"][1]["id"], 2);
        server.join().unwrap();
        Ok(())
    }
}
