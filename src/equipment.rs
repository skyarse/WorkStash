use crate::{
    app::App,
    i18n::{msg, tr, Lang},
    model::EntryFields,
};
use anyhow::{ensure, Result};
use eframe::egui;
use std::{
    net::{IpAddr, TcpStream, ToSocketAddrs},
    process::Command,
    sync::mpsc,
    time::Duration,
};

pub fn endpoint(fields: &EntryFields) -> Result<(&str, u16)> {
    let host = fields.host.trim();
    let port = fields.port.parse::<u16>().unwrap_or_default();
    let domain = host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        });
    ensure!(
        port > 0 && (domain || host.parse::<IpAddr>().is_ok()),
        msg("host.invalid")
    );
    Ok((host, port))
}
pub fn edit(ui: &mut egui::Ui, fields: &mut EntryFields, lang: Lang) -> bool {
    let mut changed = false;
    egui::CollapsingHeader::new(tr(lang, "desk.hosts"))
        .default_open(!fields.port.is_empty())
        .id_salt("equipment-fields")
        .show(ui, |ui| {
            for (field, key) in [
                (&mut fields.host, "host.name"),
                (&mut fields.port, "host.port"),
                (&mut fields.os, "host.os"),
                (&mut fields.purpose, "host.use"),
                (&mut fields.state, "host.state"),
            ] {
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(field)
                            .hint_text(tr(lang, key))
                            .desired_width(f32::INFINITY),
                    )
                    .changed();
            }
        });
    changed
}
#[derive(Default)]
pub struct Status {
    job: Option<mpsc::Receiver<bool>>,
    result: Option<bool>,
}
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    if !app.desk.enabled("desk.hosts") {
        return;
    }
    let lang = app.lang();
    let Some(detail) = app.selected_detail.as_ref() else {
        return;
    };
    let f = &detail.fields;
    let Ok((host, port)) = endpoint(f) else {
        return;
    };
    let state = &mut app.equipment;
    if let Some(rx) = &state.job {
        match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {}
            r => {
                state.result = Some(r.unwrap_or(false));
                state.job = None;
            }
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.strong(format!("{host} · {port}"));
        for s in [&f.os, &f.purpose, &f.state] {
            if !s.is_empty() {
                ui.label(s);
            }
        }
        if ui.button("SSH · Konsole").clicked() {
            let mut cmd = Command::new("konsole");
            cmd.args(["-e", "ssh", "-p", &port.to_string()]);
            if !f.login.is_empty() {
                if !f
                    .login
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    || f.login.starts_with('-')
                {
                    app.status = tr(lang, "host.user").into();
                    return;
                }
                cmd.args(["-l", &f.login]);
            }
            match cmd.args(["--", host]).spawn() {
                Ok(mut child) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                Err(e) => app.status = e.to_string(),
            }
        }
        if ui
            .add_enabled(
                state.job.is_none(),
                egui::Button::new(tr(lang, "host.check")),
            )
            .clicked()
        {
            let host = host.to_owned();
            let ctx = ui.ctx().clone();
            let (tx, rx) = mpsc::channel();
            state.job = Some(rx);
            state.result = None;
            std::thread::spawn(move || {
                let connected = (host.as_str(), port)
                    .to_socket_addrs()
                    .ok()
                    .and_then(|mut addrs| addrs.next())
                    .is_some_and(|addr| {
                        TcpStream::connect_timeout(&addr, Duration::from_secs(4)).is_ok()
                    });
                let _ = tx.send(connected);
                ctx.request_repaint();
            });
        }
        if let Some(ok) = state.result {
            ui.weak(tr(lang, if ok { "host.ok" } else { "host.down" }));
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_a_single_saved_endpoint() {
        let mut f = EntryFields {
            port: "22".into(),
            ..Default::default()
        };
        for good in ["localhost", "::1", "db.example.org"] {
            f.host = good.into();
            assert!(endpoint(&f).is_ok());
        }
        for bad in ["", "-x", "@", "a b", "a/b", "a,b"] {
            f.host = bad.into();
            assert!(endpoint(&f).is_err());
        }
        f.host = "localhost".into();
        f.port = "65536".into();
        assert!(endpoint(&f).is_err());
    }
}
