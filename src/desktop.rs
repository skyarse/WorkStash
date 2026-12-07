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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker {
    File,
    Folder,
    Joplin,
    Library,
}

/// Open a native XDG Desktop Portal file/folder dialog without blocking the UI thread.
pub fn choose_async(picker: Picker, ctx: egui::Context) -> mpsc::Receiver<Option<PathBuf>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let dialog = rfd::FileDialog::new();
        let chosen = match picker {
            Picker::File => dialog.set_title("Выберите файл").pick_file(),
            Picker::Folder => dialog.set_title("Выберите папку").pick_folder(),
            Picker::Library => dialog
                .set_title("Выберите папку для библиотеки WorkStash")
                .pick_folder(),
            Picker::Joplin => dialog
                .set_title("Выберите архив Joplin (.jex)")
                .add_filter("Архив Joplin", &["jex", "JEX"])
                .pick_file(),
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
        path.parent()
            .context("Не найдена родительская папка")?
            .to_path_buf()
    };
    open_path(target);
    Ok(())
}

pub enum SecretResult {
    Stored,
    Read {
        value: Zeroizing<String>,
        for_n8n_profile: Option<i64>,
    },
    Deleted,
}

pub fn store_secret_async(
    token: String,
    secret: Zeroizing<String>,
    ctx: egui::Context,
) -> mpsc::Receiver<Result<SecretResult>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let res = store_secret_blocking(&token, &secret).map(|()| SecretResult::Stored);
        let _ = tx.send(res);
        ctx.request_repaint();
    });
    rx
}

pub fn read_secret_async(
    token: String,
    for_n8n_profile: Option<i64>,
    ctx: egui::Context,
) -> mpsc::Receiver<Result<SecretResult>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let res = read_secret_blocking(&token).map(|value| SecretResult::Read {
            value,
            for_n8n_profile,
        });
        let _ = tx.send(res);
        ctx.request_repaint();
    });
    rx
}

pub fn delete_secrets_async(
    tokens: Vec<String>,
    ctx: egui::Context,
) -> mpsc::Receiver<Result<SecretResult>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for token in &tokens {
            let _ = delete_secret_blocking(token);
        }
        let _ = tx.send(Ok(SecretResult::Deleted));
        ctx.request_repaint();
    });
    rx
}

fn secret_attrs(token: &str) -> [(&'static str, &str); 2] {
    [("application", "workstash"), ("entry", token)]
}

fn store_secret_blocking(token: &str, secret: &str) -> Result<()> {
    ensure!(!secret.is_empty(), "Введите секрет");
    pollster::block_on(async {
        let keyring = oo7::Keyring::new()
            .await
            .map_err(|e| anyhow!("Хранилище Secret Service недоступно: {e}"))?;
        let attrs = secret_attrs(token);
        keyring
            .create_item("WorkStash", &attrs.as_slice(), secret.as_bytes(), true)
            .await
            .map_err(|e| anyhow!("Не удалось сохранить секрет в системном хранилище: {e}"))?;
        Ok(())
    })
}

fn read_secret_blocking(token: &str) -> Result<Zeroizing<String>> {
    pollster::block_on(async {
        let keyring = oo7::Keyring::new()
            .await
            .map_err(|e| anyhow!("Хранилище Secret Service недоступно: {e}"))?;
        let attrs = secret_attrs(token);
        let items = keyring
            .search_items(&attrs.as_slice())
            .await
            .map_err(|e| anyhow!("Ошибка чтения системного хранилища: {e}"))?;
        let item = items
            .first()
            .context("Секрет не найден или хранилище заблокировано")?;
        let raw = item
            .secret()
            .await
            .map_err(|e| anyhow!("Не удалось расшифровать секрет: {e}"))?;
        let mut text =
            String::from_utf8(raw.as_bytes().to_vec()).context("Секрет повреждён (не UTF-8)")?;
        if text.ends_with('\n') {
            text.pop();
        }
        Ok(Zeroizing::new(text))
    })
}

fn delete_secret_blocking(token: &str) -> Result<()> {
    pollster::block_on(async {
        let keyring = oo7::Keyring::new().await?;
        let attrs = secret_attrs(token);
        keyring.delete(&attrs.as_slice()).await?;
        Ok(())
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
pub fn clear_secret_clipboard(expected_hash: [u8; 32], ctx: &egui::Context) {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        use std::io::Read;
        use wl_clipboard_rs::{
            copy::{clear, ClipboardType, Seat},
            paste::{get_contents, ClipboardType as PasteClipboard, MimeType, Seat as PasteSeat},
        };
        if let Ok((mut pipe, _)) = get_contents(
            PasteClipboard::Regular,
            PasteSeat::Unspecified,
            MimeType::Text,
        ) {
            let mut buf = Vec::new();
            if pipe.read_to_end(&mut buf).is_ok() && sha256_bytes(&buf) == expected_hash {
                let _ = clear(ClipboardType::Regular, Seat::All);
            }
            return;
        }
    }
    ctx.copy_text(String::new());
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}
