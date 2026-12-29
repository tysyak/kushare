//! Página *Archivos*: explorador del almacenamiento interno del teléfono
//! (si el teléfono lo activó en *Ajustes → Explorar archivos desde el PC*).
//! Carpetas con un clic; archivos se marcan y se descargan a Descargas;
//! *Subir aquí* manda archivos del PC a la carpeta abierta.

use super::*;
use iced::widget::{column, text_input};
use kushare_dbus::FsRow;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Default)]
pub struct FilesState {
    pub peer: String,
    /// Carpeta abierta, relativa a la raíz ("" = la raíz).
    pub path: String,
    pub entries: Vec<FsRow>,
    pub loading: bool,
    pub error: Option<String>,
    /// Archivos marcados (por nombre, en la carpeta abierta).
    pub selected: BTreeSet<String>,
    /// Nombre de la carpeta nueva mientras se escribe.
    pub new_folder: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Load,
    Loaded(String, String, Result<Vec<FsRow>, String>),
    Open(String),
    /// Ir a la carpeta de la ruta de migas (número de partes).
    Crumb(usize),
    Toggle(String),
    Download,
    Upload,
    Picked(Option<Vec<PathBuf>>),
    NewFolder,
    NewFolderText(String),
    CreateFolder,
    CancelFolder,
    /// Resultado de una orden (texto del aviso o error).
    Done(Result<String, String>, bool),
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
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
    pub(crate) fn files_update(&mut self, msg: Msg) -> Task<Message> {
        let Some(d) = self.daemon.clone() else {
            return Task::none();
        };
        let phone = self.phone_peers().first().map(|p| p.id.clone());
        let s = &mut self.files;
        if let Some(peer) = &phone
            && s.peer != *peer
        {
            *s = FilesState {
                peer: peer.clone(),
                ..Default::default()
            };
        }
        let peer = s.peer.clone();
        let load = |path: String| {
            let (d, peer) = (d.clone(), peer.clone());
            Task::perform(
                async move {
                    let r = d.phone_files(&peer, &path).await.map_err(err_text);
                    (peer, path, r)
                },
                |(p, path, r)| Message::Files(Msg::Loaded(p, path, r)),
            )
        };
        match msg {
            Msg::Load => {
                if phone.is_none() {
                    return Task::none();
                }
                s.loading = true;
                load(s.path.clone())
            }
            Msg::Loaded(p, path, result) => {
                if p != s.peer {
                    return Task::none();
                }
                s.loading = false;
                match result {
                    Ok(entries) => {
                        if path != s.path {
                            s.selected.clear();
                        }
                        s.path = path;
                        s.selected
                            .retain(|n| entries.iter().any(|e| &e.0 == n && !e.1));
                        s.entries = entries;
                        s.error = None;
                    }
                    Err(e) => s.error = Some(e),
                }
                Task::none()
            }
            Msg::Open(name) => {
                s.loading = true;
                load(join(&s.path, &name))
            }
            Msg::Crumb(n) => {
                let path = s.path.split('/').take(n).collect::<Vec<_>>().join("/");
                s.loading = true;
                load(path)
            }
            Msg::Toggle(name) => {
                if !s.selected.remove(&name) {
                    s.selected.insert(name);
                }
                Task::none()
            }
            Msg::Download => {
                let paths: Vec<String> = s.selected.iter().map(|n| join(&s.path, n)).collect();
                let n = paths.len();
                s.selected.clear();
                Task::perform(
                    async move { d.phone_files_get(&peer, paths).await.map_err(err_text) },
                    move |r| {
                        Message::Files(Msg::Done(
                            r.map(|()| tf("gui.files.downloading", &[("n", &n)])),
                            false,
                        ))
                    },
                )
            }
            Msg::Upload => Task::perform(
                async {
                    rfd::AsyncFileDialog::new()
                        .pick_files()
                        .await
                        .map(|v| v.iter().map(|f| f.path().to_path_buf()).collect())
                },
                |p| Message::Files(Msg::Picked(p)),
            ),
            Msg::Picked(None) => Task::none(),
            Msg::Picked(Some(paths)) => {
                let n = paths.len();
                let dest = if s.path.is_empty() {
                    "/".to_string()
                } else {
                    s.path.clone()
                };
                let paths: Vec<String> = paths
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                Task::perform(
                    async move {
                        d.phone_files_put(&peer, paths, &dest)
                            .await
                            .map_err(err_text)
                    },
                    move |r| {
                        Message::Files(Msg::Done(
                            r.map(|()| tf("gui.files.uploading", &[("n", &n)])),
                            false,
                        ))
                    },
                )
            }
            Msg::NewFolder => {
                s.new_folder = Some(String::new());
                Task::none()
            }
            Msg::NewFolderText(v) => {
                s.new_folder = Some(v);
                Task::none()
            }
            Msg::CancelFolder => {
                s.new_folder = None;
                Task::none()
            }
            Msg::CreateFolder => {
                let Some(name) = s.new_folder.take().filter(|n| !n.trim().is_empty()) else {
                    return Task::none();
                };
                let path = join(&s.path, name.trim());
                Task::perform(
                    async move { d.phone_files_mkdir(&peer, &path).await.map_err(err_text) },
                    |r| Message::Files(Msg::Done(r.map(|()| String::new()), true)),
                )
            }
            Msg::Done(result, reload) => {
                match result {
                    Ok(msg) if !msg.is_empty() => self.toast = Some(msg),
                    Ok(_) => {}
                    Err(e) => self.toast = Some(e),
                }
                if reload {
                    return Task::done(Message::Files(Msg::Load));
                }
                Task::none()
            }
        }
    }

    pub(crate) fn files_view(&self, c: Colors) -> Element<'_, Message> {
        let s = &self.files;
        let f = Message::Files;
        let col =
            column![self.title(c, t("gui.nav.files"), t("gui.files.subtitle").into())].spacing(14);
        if self.phone_peers().is_empty() {
            return col
                .push(self.empty_phone(c, t("gui.files.none_detail")))
                .into();
        }
        // Migas: Almacenamiento › DCIM › Camera
        let mut crumbs = row![].spacing(2).align_y(Alignment::Center);
        let parts: Vec<&str> = s.path.split('/').filter(|p| !p.is_empty()).collect();
        // La carpeta actual va como texto (no como botón desactivado, que se ve gris).
        let crumb = |label: String, n: usize, last: bool| -> Element<'_, Message> {
            if last {
                container(text(label).size(14).font(SEMIBOLD).color(c.on_surface))
                    .padding(Padding::from([6, 10]))
                    .into()
            } else {
                button(text(label).size(14))
                    .padding(Padding::from([6, 10]))
                    .style(style::button(c, ButtonKind::Text))
                    .on_press(f(Msg::Crumb(n)))
                    .into()
            }
        };
        crumbs = crumbs.push(crumb(t("gui.files.root").to_string(), 0, parts.is_empty()));
        for (i, part) in parts.iter().enumerate() {
            crumbs = crumbs.push(Icon::ChevronRight.view(16.0, c.on_surface_variant));
            crumbs = crumbs.push(crumb(part.to_string(), i + 1, i + 1 == parts.len()));
        }
        let n_sel = s.selected.len();
        let toolbar = row![
            button(labeled(
                Icon::Download,
                if n_sel == 0 {
                    t("gui.files.download")
                } else {
                    t("gui.files.download_selected")
                },
                c.on_primary
            ))
            .padding(Padding::from([9, 18]))
            .style(style::button(c, ButtonKind::Filled))
            .on_press_maybe((n_sel > 0).then_some(f(Msg::Download))),
            button(labeled(
                Icon::Send,
                t("gui.files.upload"),
                c.on_secondary_container
            ))
            .padding(Padding::from([9, 18]))
            .style(style::button(c, ButtonKind::Tonal))
            .on_press_maybe(s.error.is_none().then_some(f(Msg::Upload))),
            button(labeled(Icon::Add, t("gui.files.new_folder"), c.primary))
                .padding(Padding::from([9, 18]))
                .style(style::button(c, ButtonKind::Outlined))
                .on_press_maybe(s.error.is_none().then_some(f(Msg::NewFolder))),
            space().width(Length::Fill),
            self.icon_button(
                c,
                Icon::Refresh,
                ButtonKind::Text,
                (!s.loading).then_some(f(Msg::Load))
            ),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let mut col = col.push(crumbs).push(toolbar);
        if n_sel > 0 {
            col = col.push(
                text(tf("gui.files.selected", &[("n", &n_sel)]))
                    .size(13)
                    .color(c.on_surface_variant),
            );
        }
        if let Some(name) = &s.new_folder {
            col = col.push(
                row![
                    text_input(t("gui.files.folder_name"), name)
                        .on_input(|v| Message::Files(Msg::NewFolderText(v)))
                        .on_submit(f(Msg::CreateFolder))
                        .padding(10)
                        .width(Length::Fill),
                    button(text(t("gui.files.create")))
                        .padding(Padding::from([9, 18]))
                        .style(style::button(c, ButtonKind::Filled))
                        .on_press_maybe((!name.trim().is_empty()).then_some(f(Msg::CreateFolder))),
                    button(text(t("gui.common.cancel")))
                        .padding(Padding::from([9, 18]))
                        .style(style::button(c, ButtonKind::Text))
                        .on_press(f(Msg::CancelFolder)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
        if let Some(err) = &s.error {
            return col
                .push(
                    container(text(err).color(c.on_surface))
                        .padding(20)
                        .width(Length::Fill)
                        .style(style::card(c.container, c.on_surface, Shape::List)),
                )
                .into();
        }
        let mut list = column![].spacing(2);
        if s.entries.is_empty() {
            list = list.push(
                text(if s.loading {
                    t("gui.common.loading")
                } else {
                    t("gui.files.empty")
                })
                .color(c.on_surface_variant),
            );
        }
        for (name, dir, size, modified) in &s.entries {
            let selected = s.selected.contains(name);
            let icon = if *dir {
                Icon::Folder
            } else if selected {
                Icon::Check
            } else {
                Icon::Attach
            };
            let detail = if *dir {
                fmt_time(*modified)
            } else {
                format!("{} · {}", fmt_bytes(*size), fmt_time(*modified))
            };
            let content = row![
                icon.view(
                    22.0,
                    if selected || *dir {
                        c.primary
                    } else {
                        c.on_surface_variant
                    }
                ),
                column![
                    text(name.clone()).size(15),
                    text(detail).size(12).color(c.on_surface_variant)
                ]
                .spacing(2)
                .width(Length::Fill),
            ]
            .spacing(14)
            .align_y(Alignment::Center);
            let msg = if *dir {
                Msg::Open(name.clone())
            } else {
                Msg::Toggle(name.clone())
            };
            list = list.push(
                button(content)
                    .padding(Padding::from([10, 14]))
                    .width(Length::Fill)
                    .style(style::button(
                        c,
                        if selected {
                            ButtonKind::Tonal
                        } else {
                            ButtonKind::Text
                        },
                    ))
                    .on_press(f(msg)),
            );
        }
        col.push(
            scrollable(container(list).padding(Padding::default().right(14.0)))
                .height(Length::Fill),
        )
        .height(Length::Fill)
        .into()
    }
}
