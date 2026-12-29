//! Pestaña *Archivos* (igual que la página de la GUI): explorador del
//! almacenamiento interno del teléfono, si el teléfono lo activó.
//! Enter abre una carpeta o marca un archivo, Retroceso sube, `d`
//! descarga lo marcado (o el archivo de la fila), `u` sube un archivo a la
//! carpeta abierta y `n` crea una carpeta.

use crate::app::{App, Ev, InputKind, err_text};
use crossterm::event::KeyCode;
use kushare_dbus::FsRow;
use kushare_i18n::{t, tf};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Default)]
pub struct PhoneFiles {
    /// Carpeta abierta ("" = la raíz).
    pub path: String,
    pub entries: Vec<FsRow>,
    pub error: Option<String>,
    pub marked: BTreeSet<String>,
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

fn parent(dir: &str) -> String {
    dir.rsplit_once('/')
        .map(|(p, _)| p.to_string())
        .unwrap_or_default()
}

fn fmt_bytes(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{} KB", n >> 10),
        n => format!("{n} B"),
    }
}

impl App {
    pub fn load_phone_files(&self, path: String) {
        let Some(peer) = self.phone().map(|p| p.0.clone()) else {
            return;
        };
        self.spawn(move |d| async move {
            let r = d.phone_files(&peer, &path).await.map_err(err_text);
            Ev::PhoneFiles(path, r)
        });
    }

    pub fn on_phone_files(&mut self, path: String, result: Result<Vec<FsRow>, String>) {
        let f = &mut self.files;
        match result {
            Ok(entries) => {
                if f.path != path {
                    f.marked.clear();
                    self.selected.insert("files", 0);
                }
                f.path = path;
                f.marked
                    .retain(|n| entries.iter().any(|e| &e.0 == n && !e.1));
                f.entries = entries;
                f.error = None;
            }
            Err(e) => f.error = Some(e),
        }
    }

    fn files_job<F, Fut>(&self, ok: String, reload: bool, job: F)
    where
        F: FnOnce(kushare_dbus::DaemonProxy<'static>, String) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = zbus::Result<()>> + Send,
    {
        let Some(peer) = self.phone().map(|p| p.0.clone()) else {
            return;
        };
        self.spawn(move |d| async move {
            let r = job(d.clone(), peer).await;
            Ev::FilesDone(r.map(|()| ok).map_err(err_text), reload)
        });
    }

    pub fn on_files_key(&mut self, code: KeyCode) {
        let row = self.files.entries.get(self.sel("files")).cloned();
        match (code, row) {
            (KeyCode::Enter, Some((name, true, ..))) => {
                self.load_phone_files(join(&self.files.path, &name));
            }
            (KeyCode::Enter | KeyCode::Char(' '), Some((name, false, ..))) => {
                if !self.files.marked.remove(&name) {
                    self.files.marked.insert(name);
                }
            }
            (KeyCode::Backspace, _) if !self.files.path.is_empty() => {
                self.load_phone_files(parent(&self.files.path));
            }
            (KeyCode::Char('r'), _) => self.load_phone_files(self.files.path.clone()),
            (KeyCode::Char('d'), row) => {
                let dir = self.files.path.clone();
                let mut paths: Vec<String> =
                    self.files.marked.iter().map(|n| join(&dir, n)).collect();
                if paths.is_empty()
                    && let Some((name, false, ..)) = row
                {
                    paths.push(join(&dir, &name));
                }
                if paths.is_empty() {
                    return;
                }
                let ok = tf("gui.files.downloading", &[("n", &paths.len())]);
                self.files.marked.clear();
                self.files_job(ok, false, move |d, peer| async move {
                    d.phone_files_get(&peer, paths).await
                });
            }
            (KeyCode::Char('u'), _) if self.files.error.is_none() => {
                self.start_input(InputKind::PhoneUpload);
            }
            (KeyCode::Char('n'), _) if self.files.error.is_none() => {
                self.start_input(InputKind::PhoneMkdir);
            }
            _ => {}
        }
    }

    pub fn submit_phone_upload(&mut self, text: &str) {
        let path = std::path::PathBuf::from(crate::app::shellexpand_home(text));
        let Ok(path) = std::path::absolute(&path) else {
            return;
        };
        let path = path.to_string_lossy().into_owned();
        let dest = match self.files.path.as_str() {
            "" => "/".to_string(),
            p => p.to_string(),
        };
        let ok = tf("gui.files.uploading", &[("n", &1)]);
        self.files_job(ok, false, move |d, peer| async move {
            d.phone_files_put(&peer, vec![path], &dest).await
        });
    }

    pub fn submit_phone_mkdir(&mut self, name: &str) {
        let path = join(&self.files.path, name);
        self.files_job(String::new(), true, move |d, peer| async move {
            d.phone_files_mkdir(&peer, &path).await
        });
    }
}

// --- Dibujo ------------------------------------------------------------------

use crate::ui::{ACCENT, DIM, block};
use ratatui::prelude::*;
use ratatui::widgets::{List, ListItem, ListState, Paragraph, Wrap};

pub fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let f = &app.files;
    let here = if f.path.is_empty() {
        t("gui.files.root").to_string()
    } else {
        format!("{} / {}", t("gui.files.root"), f.path.replace('/', " / "))
    };
    let title = format!("{} · {here} · {}", t("gui.nav.files"), t("tui.keys_files"));
    if let Some(err) = &f.error {
        let p = Paragraph::new(Line::from(err.clone()))
            .block(block(&title))
            .wrap(Wrap { trim: false });
        frame.render_widget(p, area);
        return;
    }
    let mut items: Vec<ListItem> = Vec::new();
    for (name, dir, size, modified) in &f.entries {
        let mark = if f.marked.contains(name) { "✓" } else { " " };
        let line = if *dir {
            Line::from(vec![
                Span::raw(format!(" {mark} ")),
                Span::raw(format!("{name}/")).fg(ACCENT).bold(),
            ])
        } else {
            Line::from(vec![
                Span::raw(format!(" {mark} {name} ")),
                Span::raw(format!(
                    "· {} · {}",
                    fmt_bytes(*size),
                    crate::ui::fmt_time(*modified)
                ))
                .fg(DIM),
            ])
        };
        items.push(ListItem::new(line));
    }
    if items.is_empty() {
        items.push(ListItem::new(
            Line::from(format!("  {}", t("gui.files.empty"))).fg(DIM),
        ));
    }
    let mut state = ListState::default();
    if !f.entries.is_empty() {
        state.select(Some(app.sel("files")));
    }
    frame.render_stateful_widget(
        List::new(items)
            .block(block(&title))
            .highlight_style(Style::default().bg(Color::Rgb(0x3A, 0x22, 0x4A))),
        area,
        &mut state,
    );
}
