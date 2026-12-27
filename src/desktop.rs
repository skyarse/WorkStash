use crate::i18n::{msg, msg_fmt};
use anyhow::{anyhow, ensure, Context, Result};
use eframe::egui;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    thread,
};
use zeroize::Zeroizing;

pub fn notify(message: &'static str) {
    thread::spawn(move || {
        if Command::new("notify-send")
            .args(["--", "WorkStash", message])
            .status()
            .is_ok_and(|status| status.success())
        {
            return;
        }
        let _ = pollster::block_on(async {
            let proxy = ashpd::desktop::notification::NotificationProxy::new().await?;
            let note = ashpd::desktop::notification::Notification::new("WorkStash").body(message);
            proxy.add_notification("workstash-notice", note).await
        });
    });
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picker {
    File,
    Folder,
    Joplin,
    NotebookFolder,
    Schedule,
    Passwords,
    Library,
    Html(i64),
    ExportSkill(i64),
    BackupLibrary,
    VerifyBackup,
    ExportEntry { id: i64, default_name: String },
}

/// Open a native XDG Desktop Portal file/folder dialog without blocking the UI thread.
pub fn choose_async(picker: Picker, ctx: egui::Context) -> mpsc::Receiver<Option<PathBuf>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let dialog = rfd::FileDialog::new();
        let chosen = match picker {
            Picker::Passwords => dialog
                .add_filter(msg("safe.import"), &["csv", "json"])
                .pick_file(),
            Picker::File => dialog.set_title(msg("picker.file")).pick_file(),
            Picker::Schedule | Picker::Folder => {
                dialog.set_title(msg("picker.folder")).pick_folder()
            }
            Picker::Library => dialog.set_title(msg("picker.library")).pick_folder(),
            Picker::NotebookFolder => dialog.set_title(msg("import.folder")).pick_folder(),
            Picker::Joplin => dialog
                .set_title(msg("picker.joplin"))
                .add_filter(
                    msg("picker.jex_filter"),
                    &["jex", "JEX", "md", "markdown", "html", "htm", "MD", "HTML"],
                )
                .pick_file(),
            Picker::ExportSkill(_) => dialog.set_title(msg("picker.skill")).pick_folder(),
            Picker::VerifyBackup => dialog
                .set_title(msg("bk.manual"))
                .add_filter(msg("picker.tar_filter"), &["gz", "tgz"])
                .pick_file(),
            Picker::BackupLibrary => dialog
                .set_title(msg("picker.backup"))
                .set_file_name("WorkStash-backup.tar.gz")
                .add_filter(msg("picker.tar_filter"), &["gz", "tgz"])
                .save_file(),
            Picker::Html(_) => dialog
                .set_title(msg("book.html"))
                .set_file_name("WorkStash.html")
                .add_filter("HTML", &["html"])
                .save_file(),
            Picker::ExportEntry { default_name, .. } => dialog
                .set_title(msg("picker.entry"))
                .set_file_name(&default_name)
                .save_file(),
        };
        let _ = tx.send(chosen);
        ctx.request_repaint();
    });
    rx
}

/// Spawn `xdg-open` and reap the child on a background thread to avoid zombie processes.
pub fn open_path(path: PathBuf) {
    thread::spawn(move || {
        let _ = Command::new("xdg-open").arg(&path).status();
    });
}

pub fn open_in_file_manager(path: &Path) -> Result<()> {
    let target = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent().context(msg("error.parent"))?.to_path_buf()
    };
    open_path(target);
    Ok(())
}

const MAX_CLIPBOARD_CHECK_BYTES: u64 = 1024 * 1024;

pub fn store_secret_async(
    source: Option<crate::library::LibrarySource>,
    token: String,
    secret: Zeroizing<String>,
    ctx: egui::Context,
) -> mpsc::Receiver<Result<()>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let res = match source {
            Some(source) => source.reopen().and_then(|lib| {
                lib.write_secret(&token, |slot| store_secret_blocking(slot, &secret))
            }),
            None => store_secret_blocking(&token, &secret),
        };
        let _ = tx.send(res);
        ctx.request_repaint();
    });
    rx
}

pub fn read_secret_async(
    source: crate::library::LibrarySource,
    token: String,
    ctx: egui::Context,
) -> mpsc::Receiver<Result<Zeroizing<String>>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let res = source
            .reopen()
            .and_then(|lib| lib.keyring_slot(&token))
            .and_then(|(slot, _)| read_secret_blocking(&slot));
        let _ = tx.send(res);
        ctx.request_repaint();
    });
    rx
}

pub fn delete_secrets_async(tokens: Vec<String>, ctx: egui::Context) -> mpsc::Receiver<Result<()>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let res = delete_secrets_blocking(&tokens);
        let _ = tx.send(res);
        ctx.request_repaint();
    });
    rx
}

fn secret_attrs(token: &str) -> [(&'static str, &str); 2] {
    [("application", "workstash"), ("entry", token)]
}

fn store_secret_blocking(token: &str, secret: &str) -> Result<()> {
    ensure!(!secret.is_empty(), msg("error.secret_empty"));
    pollster::block_on(async {
        let keyring = oo7::Keyring::new().await.map_err(|e| {
            anyhow!(msg_fmt(
                "error.keyring_unavailable",
                &[("error", &e.to_string())]
            ))
        })?;
        let attrs = secret_attrs(token);
        keyring
            .create_item("WorkStash", &attrs.as_slice(), secret.as_bytes(), true)
            .await
            .map_err(|e| anyhow!(msg_fmt("error.keyring_save", &[("error", &e.to_string())])))?;
        Ok(())
    })
}

pub(crate) fn read_secret_blocking(token: &str) -> Result<Zeroizing<String>> {
    pollster::block_on(async {
        let keyring = oo7::Keyring::new().await.map_err(|e| {
            anyhow!(msg_fmt(
                "error.keyring_unavailable",
                &[("error", &e.to_string())]
            ))
        })?;
        let attrs = secret_attrs(token);
        let items = keyring
            .search_items(&attrs.as_slice())
            .await
            .map_err(|e| anyhow!(msg_fmt("error.keyring_read", &[("error", &e.to_string())])))?;
        let item = items.first().context(msg("error.secret_missing"))?;
        let raw = item
            .secret()
            .await
            .map_err(|e| anyhow!(msg_fmt("error.decrypt", &[("error", &e.to_string())])))?;
        let raw_bytes = Zeroizing::new(raw.as_bytes().to_vec());
        let text = std::str::from_utf8(&raw_bytes)
            .context(msg("error.secret_encoding"))?
            .to_owned();
        Ok(Zeroizing::new(text))
    })
}

pub(crate) fn delete_secrets_blocking(tokens: &[String]) -> Result<()> {
    if tokens.is_empty() {
        return Ok(());
    }
    pollster::block_on(async {
        let keyring = oo7::Keyring::new().await.map_err(|e| {
            anyhow!(msg_fmt(
                "error.keyring_unavailable",
                &[("error", &e.to_string())]
            ))
        })?;
        let mut first_error = None;
        for token in tokens {
            let attrs = secret_attrs(token);
            if let Err(e) = keyring.delete(&attrs.as_slice()).await {
                if first_error.is_none() {
                    first_error = Some(anyhow!(msg_fmt(
                        "error.keyring_delete",
                        &[("error", &e.to_string())]
                    )));
                }
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    })
}

/// Copy a secret to the clipboard with KDE Klipper `x-kde-passwordManagerHint=secret` on Wayland,
/// falling back to egui's clipboard if Wayland data-control is unavailable.
/// Returns `(sha256_hash, klipper_protected)`.
pub fn copy_secret(secret: &str, ctx: &egui::Context) -> ([u8; 32], bool) {
    let hash = sha256_bytes(secret.as_bytes());
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};
        let mut opts = Options::new();
        opts.foreground(false);
        let sources = vec![
            MimeSource {
                source: Source::Bytes(secret.as_bytes().to_vec().into_boxed_slice()),
                mime_type: MimeType::Text,
            },
            MimeSource {
                source: Source::Bytes(b"secret".to_vec().into_boxed_slice()),
                mime_type: MimeType::Specific("x-kde-passwordManagerHint".into()),
            },
        ];
        if opts.copy_multi(sources).is_ok() {
            return (hash, true);
        }
    }
    ctx.copy_text(secret.to_owned());
    (hash, false)
}

/// Clear the clipboard only if it still holds the secret matching `expected_hash`.
/// When the secret was copied via Wayland data-control, inspection runs off the UI thread
/// with a strict size cap and leaves non-text clipboards (images, files) untouched.
pub fn clear_secret_clipboard(expected_hash: [u8; 32], used_wayland: bool) {
    thread::spawn(move || clear_secret_clipboard_on_exit(expected_hash, used_wayland));
}

pub fn clear_secret_clipboard_on_exit(expected_hash: [u8; 32], used_wayland: bool) {
    if used_wayland {
        clear_secret_clipboard_wayland(expected_hash);
    } else if let Ok(mut clipboard) = arboard::Clipboard::new() {
        // Never replace a newer clipboard item, including non-text selections.
        if let Ok(text) = clipboard.get_text().map(Zeroizing::new) {
            if matches_secret(text.as_bytes(), expected_hash) {
                let _ = clipboard.clear();
            }
        }
    }
}

fn matches_secret(data: &[u8], expected_hash: [u8; 32]) -> bool {
    data.len() as u64 <= MAX_CLIPBOARD_CHECK_BYTES && sha256_bytes(data) == expected_hash
}

fn clear_secret_clipboard_wayland(expected_hash: [u8; 32]) {
    use std::io::Read;
    use wl_clipboard_rs::{
        copy::{clear, ClipboardType, Seat},
        paste::{get_contents, ClipboardType as PasteClipboard, MimeType, Seat as PasteSeat},
    };
    if let Ok((pipe, _)) = get_contents(
        PasteClipboard::Regular,
        PasteSeat::Unspecified,
        MimeType::Text,
    ) {
        let mut buf = Zeroizing::new(Vec::new());
        if pipe
            .take(MAX_CLIPBOARD_CHECK_BYTES + 1)
            .read_to_end(&mut buf)
            .is_ok()
            && matches_secret(&buf, expected_hash)
        {
            let _ = clear(ClipboardType::Regular, Seat::All);
        }
    }
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipboard_timeout_preserves_newer_content() {
        let hash = sha256_bytes(b"first");
        assert!(matches_secret(b"first", hash));
        assert!(!matches_secret(b"second", hash));
    }
}
