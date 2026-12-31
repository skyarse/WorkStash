use crate::{
    app::App,
    desktop,
    i18n::{msg, tr, Lang},
    library::{unix_now, Library},
    ui::secret_field,
};
use anyhow::{ensure, Context, Result};
use chacha20poly1305::{
    aead::{Aead, Payload},
    KeyInit, XChaCha20Poly1305, XNonce,
};
use eframe::egui;
use hmac::Mac;
use rand::{rngs::SysRng, TryRng};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;
type Key = Zeroizing<[u8; 32]>;
type Unlock = mpsc::Receiver<Result<(Key, Vec<u8>)>>;
#[derive(Default)]
pub struct Vault {
    salt: Option<Vec<u8>>,
    key: Option<Key>,
    pass: Zeroizing<String>,
    confirm: Zeroizing<String>,
    last: Option<Instant>,
    pending: Option<Unlock>,
    error: bool,
}
fn new_salt() -> Result<Vec<u8>> {
    Ok([
        SysRng.try_next_u64()?.to_ne_bytes(),
        SysRng.try_next_u64()?.to_ne_bytes(),
    ]
    .concat())
}

fn key(password: &str, salt: &[u8]) -> Result<Key> {
    let mut k = Zeroizing::new([0; 32]);
    let p = argon2::Params::new(65536, 3, 4, Some(32)).unwrap();
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, p)
        .hash_password_into(password.as_bytes(), salt, &mut k[..])
        .map_err(|_| anyhow::anyhow!(msg("safe.invalid")))?;
    Ok(k)
}
fn seal(key: &Key, context: &str, secret: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = XNonce::default();
    SysRng.try_fill_bytes(&mut nonce)?;
    let data = XChaCha20Poly1305::new((&**key).into())
        .encrypt(
            &nonce,
            Payload {
                msg: secret,
                aad: context.as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!(msg("safe.invalid")))?;
    Ok([nonce.as_slice(), data.as_slice()].concat())
}
fn decrypt(key: &Key, context: &str, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(bytes.len() >= 40, msg("safe.invalid"));
    let plain = XChaCha20Poly1305::new((&**key).into())
        .decrypt(
            (&bytes[..24]).into(),
            Payload {
                msg: &bytes[24..],
                aad: context.as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!(msg("safe.invalid")))?;
    Ok(Zeroizing::new(plain))
}
pub fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS vault_header(id INTEGER PRIMARY KEY CHECK(id=1),salt BLOB NOT NULL,proof BLOB NOT NULL);
 CREATE TABLE IF NOT EXISTS vault_items(entry INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,token TEXT NOT NULL,otp INTEGER NOT NULL,data BLOB NOT NULL, PRIMARY KEY(token,otp));
 CREATE INDEX IF NOT EXISTS vault_entry ON vault_items(entry);
 CREATE TRIGGER IF NOT EXISTS remove_vault_field AFTER DELETE ON credential_secrets BEGIN DELETE FROM vault_items WHERE token=OLD.token; END;")?;
    Ok(())
}
fn store(
    db: &Connection,
    key: &Key,
    entry: i64,
    token: &str,
    otp: bool,
    value: &str,
) -> Result<()> {
    ensure!(!value.is_empty(), msg("safe.invalid"));
    if otp {
        code(value, unix_now())?;
    }
    let data = seal(key, &format!("{token}/{otp}"), value.as_bytes())?;
    db.execute(
        "INSERT OR REPLACE INTO vault_items VALUES(?,?,?,?)",
        params![entry, token, otp, data],
    )?;
    Ok(())
}
fn code(seed: &str, now: i64) -> Result<String> {
    let raw = Zeroizing::new(
        seed.trim()
            .trim_end_matches('=')
            .replace([' ', '-'], "")
            .to_ascii_uppercase(),
    );
    let secret = Zeroizing::new(
        data_encoding::BASE32_NOPAD
            .decode(raw.as_bytes())
            .context(msg("safe.seed"))?,
    );
    ensure!(secret.len() >= 10, msg("safe.seed"));
    let mut mac = <hmac::Hmac<sha1::Sha1> as hmac::KeyInit>::new_from_slice(&secret)
        .context(msg("safe.seed"))?;
    mac.update(&(now as u64 / 30).to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = (digest[19] & 15) as usize;
    let value = u32::from_be_bytes(digest[offset..offset + 4].try_into().unwrap()) & 0x7fff_ffff;
    Ok(format!("{:06}", value % 1_000_000))
}
impl Vault {
    pub fn load(lib: &Library) -> Result<Self> {
        let salt = lib
            .db
            .query_row("SELECT salt FROM vault_header WHERE id=1", [], |r| r.get(0))
            .optional()?;
        Ok(Self {
            salt,
            ..Self::default()
        })
    }
    fn password(&mut self, ui: &mut egui::Ui, lang: Lang) {
        if self.pending.is_some() {
            ui.spinner();
            return;
        }
        let create = self.salt.is_none();
        secret_field(
            ui,
            egui::TextEdit::singleline(&mut *self.pass).hint_text(tr(lang, "safe.pass")),
            true,
        );
        if create {
            secret_field(
                ui,
                egui::TextEdit::singleline(&mut *self.confirm).hint_text(tr(lang, "safe.repeat")),
                true,
            );
        }
        if self.error {
            ui.colored_label(ui.visuals().error_fg_color, tr(lang, "safe.invalid"));
        }
        let valid = if create {
            self.pass.chars().count() >= 12 && self.pass == self.confirm
        } else {
            !self.pass.is_empty()
        };
        if ui
            .add_enabled(
                valid,
                egui::Button::new(tr(lang, if create { "safe.create" } else { "safe.unlock" })),
            )
            .clicked()
        {
            let pass = std::mem::take(&mut self.pass);
            self.confirm = Default::default();
            let salt = self.salt.clone().map_or_else(new_salt, Ok);
            let (tx, rx) = mpsc::channel();
            self.pending = Some(rx);
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let result = salt.and_then(|salt| key(&pass, &salt).map(|k| (k, salt)));
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        }
    }
    fn unlock(&mut self, db: &Connection, key: Key, salt: Vec<u8>) -> Result<()> {
        if self.salt.is_some() {
            let proof: Vec<u8> = db.query_row(
                "SELECT proof FROM vault_header WHERE id=1 AND salt=?",
                [&salt],
                |r| r.get(0),
            )?;
            decrypt(&key, "WorkStash/v1", &proof)?;
        } else {
            let proof = seal(&key, "WorkStash/v1", b"")?;
            db.execute(
                "INSERT INTO vault_header VALUES(1,?,?)",
                params![salt, proof],
            )?;
            self.salt = Some(salt);
        }
        self.key = Some(key);
        self.last = Some(Instant::now());
        Ok(())
    }
    pub fn locked(&self) -> bool {
        self.salt.is_some() && self.key.is_none()
    }
}
pub fn gate(app: &mut App, root: &mut egui::Ui) -> bool {
    let ctx = &root.ctx().clone();
    let v = &mut app.vault;
    if let Some(rx) = &v.pending {
        match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {}
            r => {
                v.pending = None;
                let result = r
                    .context(msg("safe.invalid"))
                    .and_then(|r| r)
                    .and_then(|(key, salt)| v.unlock(&app.library.as_ref().unwrap().db, key, salt));
                v.error = result.is_err();
                if result.is_ok() && app.desk.settings.auto_lock == 0 {
                    app.desk.settings.auto_lock = 5;
                }
            }
        }
    }
    if !v.locked()
        && !app
            .panel
            .is_some_and(|p| p.kind == crate::panel::Panel::Settings)
        && (!v.pass.is_empty() || !v.confirm.is_empty())
    {
        v.pass = Default::default();
        v.confirm = Default::default();
    }
    if v.key.is_some() {
        let timeout = Duration::from_secs(60 * app.desk.settings.auto_lock.clamp(1, 120) as u64);
        let last = v.last.get_or_insert_with(Instant::now);
        if last.elapsed() >= timeout
            || ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::L))
        {
            lock(app);
        } else {
            if ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Text(_)
                            | egui::Event::Key { .. }
                            | egui::Event::PointerButton { .. }
                            | egui::Event::MouseWheel { .. }
                            | egui::Event::PointerMoved(_)
                    )
                })
            }) {
                *last = Instant::now();
            }
            ctx.request_repaint_after(timeout.saturating_sub(last.elapsed()));
        }
    }
    if !app.vault.locked() {
        let day = unix_now() / 86400;
        if app.desk.live && app.desk.settings.notifications && app.desk.layout.notified_day != day {
            ctx.request_repaint_after(Duration::from_secs(
                (86400 - unix_now().rem_euclid(86400)) as u64,
            ));
            if app.library.is_some() {
                app.refresh_desk();
                if !app.desk.deadlines.is_empty() {
                    desktop::notify(tr(app.lang(), "desk.due_notice"));
                }
                app.desk.layout.notified_day = day;
            }
        }
        return false;
    }
    let lang = app.lang();
    egui::CentralPanel::default().show(root, |ui| {
        ui.add_space(ui.available_height() * 0.32);
        ui.vertical_centered(|ui| {
            ui.heading(tr(lang, "safe.locked"));
            app.vault.password(ui, lang);
            if ui.button(tr(lang, "nav.switch_library")).clicked() {
                app.start_picker(crate::desktop::Picker::Library, ctx);
            }
        });
    });
    true
}
fn lock(app: &mut App) {
    app.runner = None;
    app.schedule.cancel();
    app.board.github.lock();
    app.vault.key = None;
    if let Some(server) = &mut app.server {
        server.key = Default::default();
    }
    if let Some(flow) = &mut app.flow {
        flow.forget_key();
    }
    app.secret = Default::default();
    app.panel = None;
    app.palette = None;
    app.prompt_fill = None;
    app.access = Default::default();
    if let Some((hash, wayland, _)) = app.secret_clipboard.take() {
        desktop::clear_secret_clipboard(hash, wayland);
    }
    app.secret_jobs
        .retain(|job| !matches!(job, crate::app::SecretTask::CopyCredential(..)));
    app.flush_draft_now();
}
pub fn settings(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang();
    if app.library.is_none() {
        return;
    }
    ui.collapsing(tr(lang, "safe.title"), |ui| {
        ui.weak(tr(lang, "safe.note"));
        if app.vault.key.is_none() {
            app.vault.password(ui, lang);
            return;
        }
        ui.add(
            egui::Slider::new(&mut app.desk.settings.auto_lock, 1..=120)
                .text(tr(lang, "safe.minutes")),
        );
        if ui.button(tr(lang, "safe.lock")).clicked() {
            lock(app);
            return;
        }
        if ui.button(tr(lang, "safe.import")).clicked() {
            app.start_picker(crate::desktop::Picker::Passwords, ui.ctx());
        }
        ui.weak(tr(lang, "safe.import_hint"));
        if ui.button(tr(lang, "safe.scan")).clicked() {
            let r = duplicates(
                &app.library.as_ref().unwrap().db,
                app.vault.key.as_ref().unwrap(),
            );
            match r {
                Ok(names) => {
                    app.status = format!("{} {}", tr(lang, "safe.reused"), names.join(", "))
                }
                Err(e) => app.status = e.to_string(),
            }
        }
    });
}
fn duplicates(db: &Connection, k: &Key) -> Result<Vec<String>> {
    use sha2::Digest;
    let mut seen = std::collections::HashMap::new();
    let mut names = std::collections::BTreeSet::new();
    let mut stmt=db.prepare("SELECT v.token,v.data,e.title FROM vault_items v JOIN entries e ON v.entry=e.id WHERE otp=0 AND trashed_at IS NULL")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let token: String = row.get(0)?;
        let title: String = row.get(2)?;
        let digest = sha2::Sha256::digest(&*decrypt(
            k,
            &format!("{token}/false"),
            &row.get::<_, Vec<u8>>(1)?,
        )?);
        if let Some(other) = seen.insert(digest, title.clone()) {
            names.insert(other);
            names.insert(title);
        }
    }
    Ok(names.into_iter().collect())
}
pub fn fields(app: &mut App, ui: &mut egui::Ui) {
    let Some(k) = &app.vault.key else { return };
    let lang = app.lang();
    let detail = app.selected_detail.as_ref().unwrap();
    let token = app
        .access
        .selected
        .as_ref()
        .unwrap_or(&detail.summary.token);
    let db = &app.library.as_ref().unwrap().db;
    ui.strong(tr(lang, "safe.title"));
    ui.horizontal_wrapped(|ui| {
        for otp in [false, true] {
            if ui
                .add_enabled(
                    !app.secret.is_empty(),
                    egui::Button::new(tr(lang, if otp { "safe.totp" } else { "safe.store" })),
                )
                .clicked()
            {
                match store(db, k, detail.summary.id, token, otp, &app.secret) {
                    Ok(()) => {
                        app.secret = Default::default();
                        app.status = tr(lang, "safe.saved").into();
                    }
                    Err(e) => app.status = e.to_string(),
                }
            }
            if ui
                .button(tr(lang, if otp { "safe.copy_code" } else { "safe.copy" }))
                .clicked()
            {
                let r = (|| -> Result<_> {
                    let data: Vec<u8> = db
                        .query_row(
                            "SELECT data FROM vault_items WHERE token=? AND otp=?",
                            params![token, otp],
                            |row| row.get(0),
                        )
                        .context(msg("safe.empty"))?;
                    let plain = decrypt(k, &format!("{token}/{otp}"), &data)?;
                    let s = std::str::from_utf8(&plain)?;
                    let text = Zeroizing::new(if otp {
                        code(s, unix_now())?
                    } else {
                        s.to_owned()
                    });
                    Ok(desktop::copy_secret(&text, ui.ctx()))
                })();
                match r {
                    Ok((hash, wayland)) => {
                        app.secret_clipboard =
                            Some((hash, wayland, Instant::now() + Duration::from_secs(30)));
                        ui.ctx().request_repaint_after(Duration::from_secs(30));
                        app.status = tr(
                            lang,
                            if wayland {
                                "status.secret_wayland"
                            } else {
                                "status.secret_fallback"
                            },
                        )
                        .into();
                    }
                    Err(e) => app.status = e.to_string(),
                }
            }
        }
    });
}
pub fn import(app: &mut App, path: &Path) -> Result<()> {
    let k = app.vault.key.as_ref().context(msg("safe.locked"))?;
    let file = std::fs::File::open(path)?;
    ensure!(
        file.metadata()?.len() <= 16 * 1024 * 1024,
        msg("safe.import_hint")
    );
    let section = app.scope.section().unwrap_or(1);
    let tx = app.library.as_mut().unwrap().db.transaction()?;
    let mut n = 0;
    let mut add = |name: &str, user: &str, password: &str, url: &str, group: &str| -> Result<()> {
        if name.trim().is_empty() || password.is_empty() {
            return Ok(());
        }
        let url = crate::model::web_url(url)
            .map(|x| x.to_string())
            .unwrap_or_default();
        let fields = crate::model::EntryFields {
            login: user.into(),
            url,
            ..Default::default()
        };
        let indexed = fields.search_text("");
        let fields = serde_json::to_string(&fields)?;
        let (id,token):(i64,String)=tx.query_row("INSERT INTO entries(section,kind,title,fields,created_at,updated_at) VALUES(?1,'credential',?2,?3,?4,?4) RETURNING id,token",params![section,name,fields,unix_now()],|r|Ok((r.get(0)?,r.get(1)?)))?;
        store(&tx, k, id, &token, false, password)?;
        let tags = crate::library::parse_tags_input(
            &group.split_whitespace().collect::<Vec<_>>().join("-"),
        );
        crate::library::replace_entry_tags_tx(&tx, id, &tags)?;
        crate::library::upsert_fts_row(&tx, id, name, &indexed, &tags)?;
        n += 1;
        Ok(())
    };
    if path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("json"))
    {
        let root: serde_json::Value =
            serde_json::from_reader(file).map_err(|_| anyhow::anyhow!(msg("safe.import_hint")))?;
        let folders: std::collections::HashMap<_, _> = root["folders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| Some((v["id"].as_str()?, v["name"].as_str()?)))
            .collect();
        for v in root["items"].as_array().context(msg("safe.import_hint"))? {
            let login = &v["login"];
            if let (Some(name), Some(password)) = (v["name"].as_str(), login["password"].as_str()) {
                add(
                    name,
                    login["username"].as_str().unwrap_or(""),
                    password,
                    login["uris"][0]["uri"].as_str().unwrap_or(""),
                    v["folderId"]
                        .as_str()
                        .and_then(|id| folders.get(id).copied())
                        .unwrap_or(""),
                )?;
            }
        }
    } else {
        let mut reader = csv::Reader::from_reader(file);
        let header = reader.headers()?.clone();
        let col = |names: &[&str]| {
            header
                .iter()
                .position(|v| names.contains(&v.trim().to_ascii_lowercase().as_str()))
                .context(msg("safe.import_hint"))
        };
        let cols = [
            col(&["name", "title"])?,
            col(&["username", "login_username"])?,
            col(&["password", "login_password"])?,
            col(&["url", "login_uri"])?,
        ];
        let group = col(&["group", "folder"]).ok();
        for row in reader.records() {
            let row = row.map_err(|_| anyhow::anyhow!(msg("safe.import_hint")))?;
            add(
                &row[cols[0]],
                &row[cols[1]],
                &row[cols[2]],
                &row[cols[3]],
                group.and_then(|i| row.get(i)).unwrap_or(""),
            )?;
        }
    }
    ensure!(n > 0, msg("safe.import_hint"));
    tx.commit()?;
    app.reload()?;
    app.status = format!("{} {n}", msg("safe.saved"));
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_vaults_use_fresh_16_byte_salts() -> Result<()> {
        let salt = new_salt()?;
        assert_eq!(salt.len(), 16);
        assert_ne!(salt, new_salt()?);
        Ok(())
    }

    #[test]
    fn sealing_the_same_secret_uses_fresh_nonces() -> Result<()> {
        let k = Zeroizing::new(rand::random());
        let first = seal(&k, "a", b"example")?;
        let second = seal(&k, "a", b"example")?;
        assert_ne!(first[..24], second[..24]);
        for record in [first, second] {
            assert_eq!(&**decrypt(&k, "a", &record)?, b"example");
        }
        Ok(())
    }

    #[test]
    fn otp_vector_and_authenticated_encryption() -> Result<()> {
        assert_eq!(code("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 59)?, "287082");
        let k = Zeroizing::new([42; 32]);
        let mut data = seal(&k, "a", b"example")?;
        assert_eq!(&**decrypt(&k, "a", &data)?, b"example");
        assert!(decrypt(&k, "b", &data).is_err());
        data[1] ^= 1;
        assert!(decrypt(&k, "a", &data).is_err());
        Ok(())
    }
    #[test]
    fn imported_secrets_stay_out_of_search_and_relock() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut app = App::default();
        app.load(dir.path())?;
        let k = Zeroizing::new([42; 32]);
        app.vault
            .unlock(&app.library.as_ref().unwrap().db, k.clone(), vec![1; 16])?;
        let p = dir.path().join("accounts.csv");
        std::fs::write(
            &p,
            "Title,Username,Password,URL,Group\na,x,fictional_test_value,https://example.org/needle,ops\nb,y,fictional_test_value,,ops\n",
        )?;
        import(&mut app, &p)?;
        let db = &app.library.as_ref().unwrap();
        assert!(db.search_ids("fictional_test_value")?.is_empty());
        assert_eq!(db.search_ids("needle")?.len(), 1);
        assert_eq!(duplicates(&db.db, &k)?.len(), 2);
        assert!(app.entries.iter().all(|e| e.tags == ["ops"]));
        let archive = dir.path().join("vault.tar.gz");
        db.backup_to_archive(&archive)?;
        let dest = crate::collections::restore_temp(&archive, dir.path())?;
        let copy = Library::open(dest.path())?;
        let token = &app.entries[0].token;
        copy.write_secret(token, |slot| {
            assert_ne!(slot, token);
            Ok(())
        })?;
        assert_eq!(duplicates(&copy.db, &k)?.len(), 2);
        let mut v = Vault::load(db)?;
        assert!(v.locked());
        assert!(v
            .unlock(&db.db, Zeroizing::new([0; 32]), vec![1; 16])
            .is_err());
        assert!(v.locked());
        Ok(())
    }
}
