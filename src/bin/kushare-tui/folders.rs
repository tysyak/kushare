//! Pestaña *Carpetas* (igual que la página de la GUI): montar los otros PCs,
//! las carpetas que comparte este y las sincronizadas con rsync. Solo sale
//! con algún PC emparejado.

use crate::app::{App, Ev, InputKind, err_text};
use crossterm::event::KeyCode;
use kushare_i18n::{t, tf};
use std::path::PathBuf;

/// Lo que se lee del daemon para la pestaña.
#[derive(Debug, Clone, Default)]
pub struct Folders {
    /// (nombre, ruta, escritura)
    pub shares: Vec<(String, String, bool)>,
    pub syncs: Vec<kushare_dbus::SyncRow>,
    /// (id del PC, carpeta)
    pub mounts: Vec<(String, String)>,
}

/// Fila seleccionable, en el orden en que se dibuja.
#[derive(Debug, Clone, PartialEq)]
pub enum FolderRow {
    /// (id, nombre, conectado, carpeta donde está montado)
    Pc(String, String, bool, Option<String>),
    Share(String),
    /// Número de la sincronización (desde 1).
    Sync(u32),
}

pub fn short_name(name: &str) -> &str {
    name.strip_prefix("kushare @ ").unwrap_or(name)
}

fn open(dir: &str) {
    let _ = std::process::Command::new("xdg-open")
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

impl App {
    /// PCs emparejados (conectados o no).
    pub fn pc_peers(&self) -> impl Iterator<Item = &kushare_dbus::PeerRow> {
        self.peers.iter().filter(|p| p.2 == "desktop")
    }

    pub fn load_folders(&self) {
        self.spawn(|d| async move {
            Ev::Folders(Folders {
                shares: d.shares().await.unwrap_or_default(),
                syncs: d.syncs().await.unwrap_or_default(),
                mounts: d.mounts().await.unwrap_or_default(),
            })
        });
    }

    pub fn folder_rows(&self) -> Vec<FolderRow> {
        let mut rows: Vec<FolderRow> = self
            .pc_peers()
            .map(|p| {
                let dir = self
                    .folders
                    .mounts
                    .iter()
                    .find(|(id, _)| id == &p.0)
                    .map(|(_, d)| d.clone());
                FolderRow::Pc(p.0.clone(), p.1.clone(), p.3, dir)
            })
            .collect();
        rows.extend(
            self.folders
                .shares
                .iter()
                .map(|s| FolderRow::Share(s.0.clone())),
        );
        rows.extend((1..=self.folders.syncs.len() as u32).map(FolderRow::Sync));
        rows
    }

    /// Resultado de una orden y volver a leer la pestaña.
    fn folders_job<F, Fut>(&self, ok: String, job: F)
    where
        F: FnOnce(kushare_dbus::DaemonProxy<'static>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = zbus::Result<()>> + Send,
    {
        self.spawn(move |d| async move {
            let r = job(d.clone()).await;
            Ev::FoldersDone(r.map(|()| ok).map_err(err_text))
        });
    }

    pub fn on_folders_key(&mut self, code: KeyCode) {
        let row = self.folder_rows().get(self.sel("folders")).cloned();
        match (code, row) {
            (KeyCode::Enter, Some(FolderRow::Pc(_, _, _, Some(dir)))) => open(&dir),
            (KeyCode::Enter, Some(FolderRow::Pc(id, name, true, None))) => {
                self.toast(tf("tui.mounting", &[("name", &short_name(&name))]));
                self.spawn(move |d| async move {
                    match d.mount(&id, "").await {
                        Ok(dir) => {
                            open(&dir);
                            Ev::FoldersDone(Ok(tf("gui.folders.mounted_at", &[("dir", &dir)])))
                        }
                        Err(e) => Ev::FoldersDone(Err(err_text(e))),
                    }
                });
            }
            (KeyCode::Enter, Some(FolderRow::Pc(..))) => {
                self.toast(t("gui.devices.disconnected"));
            }
            (KeyCode::Char('u'), Some(FolderRow::Pc(id, _, _, Some(_)))) => {
                self.folders_job(t("gui.folders.unmounted").into(), move |d| async move {
                    d.unmount(&id).await.map(|_| ())
                });
            }
            (KeyCode::Enter, Some(FolderRow::Sync(n))) => {
                self.folders_job(t("gui.folders.sync_started").into(), move |d| async move {
                    d.sync_run(n).await
                });
            }
            (KeyCode::Char('x'), Some(FolderRow::Share(name))) => {
                let ok = tf("gui.folders.unshared", &[("name", &name)]);
                self.folders_job(ok, move |d| async move { d.share_remove(&name).await });
            }
            (KeyCode::Char('x'), Some(FolderRow::Sync(n))) => {
                self.folders_job(
                    String::new(),
                    move |d| async move { d.sync_remove(n).await },
                );
            }
            (KeyCode::Char('a'), _) => self.start_input(InputKind::SharePath(false)),
            (KeyCode::Char('w'), _) => self.start_input(InputKind::SharePath(true)),
            (KeyCode::Char('n'), row) => {
                // El PC de la fila elegida, o el único que haya.
                let pc = match row {
                    Some(FolderRow::Pc(id, name, ..)) => Some((id, name)),
                    _ => {
                        let pcs: Vec<_> = self.pc_peers().collect();
                        (pcs.len() == 1).then(|| (pcs[0].0.clone(), pcs[0].1.clone()))
                    }
                };
                match pc {
                    Some((id, name)) => self.start_input(InputKind::NewSync(id, name)),
                    None => self.toast(t("tui.pick_pc_row")),
                }
            }
            _ => {}
        }
    }

    pub fn submit_share(&mut self, text: &str, writable: bool) {
        let path = PathBuf::from(crate::app::shellexpand_home(text));
        let Ok(path) = std::path::absolute(&path) else {
            return;
        };
        let path = path.to_string_lossy().into_owned();
        self.spawn(move |d| async move {
            Ev::FoldersDone(
                d.share_add(&path, "", writable)
                    .await
                    .map(|name| tf("gui.folders.shared", &[("name", &name)]))
                    .map_err(err_text),
            )
        });
    }

    /// `<carpeta local> <carpeta del otro PC> [traer] [espejo]`.
    pub fn submit_sync(&mut self, peer: String, text: &str) {
        let mut words = text.split_whitespace();
        let (Some(local), Some(remote)) = (words.next(), words.next()) else {
            self.toast(t("tui.sync_usage"));
            return;
        };
        let (mut pull, mut delete) = (false, false);
        for w in words {
            match w {
                "traer" | "pull" | "--pull" => pull = true,
                "espejo" | "mirror" | "--delete" => delete = true,
                _ => {
                    self.toast(t("tui.sync_usage"));
                    return;
                }
            }
        }
        let local = PathBuf::from(crate::app::shellexpand_home(local));
        let Ok(local) = std::path::absolute(&local) else {
            return;
        };
        let local = local.to_string_lossy().into_owned();
        let remote = remote.to_string();
        self.spawn(move |d| async move {
            Ev::FoldersDone(
                d.sync_add(&peer, &local, &remote, pull, delete)
                    .await
                    .map(|n| tf("gui.folders.sync_added", &[("n", &n)]))
                    .map_err(err_text),
            )
        });
    }
}

// --- Dibujo ------------------------------------------------------------------

use crate::ui::{ACCENT, DIM, block};
use ratatui::prelude::*;
use ratatui::widgets::{List, ListItem, ListState};

pub fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let mut items: Vec<ListItem> = Vec::new();
    let heading = |s: &str| ListItem::new(Line::from(s.to_string()).fg(ACCENT).bold());
    // Las cabeceras no se eligen: se cuentan para saltarlas al marcar.
    let mut headers_before = Vec::new();
    let rows = app.folder_rows();
    let mut last_kind = 255u8;
    for row in &rows {
        let kind = match row {
            FolderRow::Pc(..) => 0,
            FolderRow::Share(_) => 1,
            FolderRow::Sync(_) => 2,
        };
        if kind != last_kind {
            last_kind = kind;
            items.push(heading(match kind {
                0 => t("gui.folders.other_pcs"),
                1 => t("gui.folders.shared_here"),
                _ => t("gui.folders.syncs"),
            }));
        }
        headers_before.push(items.len());
        let line = match row {
            FolderRow::Pc(_, name, connected, dir) => {
                let status = match (dir, connected) {
                    (Some(dir), _) => tf("gui.folders.mounted_at", &[("dir", dir)]),
                    (None, true) => t("gui.folders.not_mounted").to_string(),
                    (None, false) => t("gui.devices.disconnected").to_string(),
                };
                Line::from(vec![
                    Span::raw(format!("  {} ", short_name(name))).bold(),
                    Span::raw(format!("· {status}")).fg(DIM),
                ])
            }
            FolderRow::Share(name) => {
                let (path, rw) = app
                    .folders
                    .shares
                    .iter()
                    .find(|s| &s.0 == name)
                    .map(|s| (s.1.clone(), s.2))
                    .unwrap_or_default();
                Line::from(vec![
                    Span::raw(format!("  {name} ")).bold(),
                    Span::raw(format!(
                        "· {path} · {}",
                        if rw {
                            t("gui.folders.read_write")
                        } else {
                            t("gui.folders.read_only")
                        }
                    ))
                    .fg(DIM),
                ])
            }
            FolderRow::Sync(n) => {
                let (_, peer, local, remote, pull, delete) =
                    app.folders.syncs[*n as usize - 1].clone();
                let arrow = if pull { "←" } else { "→" };
                let mirror = if delete {
                    format!(" · {}", t("gui.folders.mirror"))
                } else {
                    String::new()
                };
                Line::from(vec![
                    Span::raw(format!(
                        "  {n}. {local} {arrow} {}:{remote}",
                        short_name(&peer)
                    )),
                    Span::raw(mirror).fg(DIM),
                ])
            }
        };
        items.push(ListItem::new(line));
    }
    if app.folders.shares.is_empty() {
        items.push(heading(t("gui.folders.shared_here")));
        items.push(ListItem::new(
            Line::from(format!("  {}", t("gui.folders.no_shares"))).fg(DIM),
        ));
    }
    let mut state = ListState::default();
    if let Some(i) = headers_before.get(app.sel("folders")) {
        state.select(Some(*i));
    }
    let title = format!("{} · {}", t("gui.nav.folders"), t("tui.keys_folders"));
    frame.render_stateful_widget(
        List::new(items)
            .block(block(&title))
            .highlight_style(Style::default().bg(Color::Rgb(0x3A, 0x22, 0x4A))),
        area,
        &mut state,
    );
}
