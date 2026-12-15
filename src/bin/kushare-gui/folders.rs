//! Página *Carpetas*: lo que este PC comparte con otros PCs, montar el otro
//! PC en el gestor de archivos y las carpetas sincronizadas con rsync. Solo
//! sale en el menú si hay algún PC emparejado.

use super::*;
use iced::widget::{column, pick_list};
use kushare_dbus::SyncRow;
use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct FoldersState {
    /// (nombre, ruta, escritura)
    pub shares: Vec<(String, String, bool)>,
    pub syncs: Vec<SyncRow>,
    /// (id del PC, carpeta)
    pub mounts: Vec<(String, String)>,
    /// PC que se está montando ahora.
    pub mounting: Option<String>,
    /// Compartir las nuevas carpetas con escritura.
    pub share_rw: bool,
    pub form: SyncForm,
}

/// Formulario «Nueva sincronización».
#[derive(Debug, Clone, Default)]
pub struct SyncForm {
    pub peer: Option<PeerChoice>,
    pub local: Option<PathBuf>,
    /// Carpetas que comparte el PC elegido (`None` = cargando).
    pub remotes: Option<Result<Vec<String>, String>>,
    pub remote: Option<String>,
    pub pull: bool,
    pub delete: bool,
}

/// PC de la lista desplegable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerChoice {
    pub id: String,
    pub name: String,
}

impl std::fmt::Display for PeerChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(short_name(&self.name))
    }
}

fn short_name(name: &str) -> &str {
    name.strip_prefix("kushare @ ").unwrap_or(name)
}

type Lists = (
    Vec<(String, String, bool)>,
    Vec<SyncRow>,
    Vec<(String, String)>,
);

#[derive(Debug, Clone)]
pub enum Msg {
    Load,
    Loaded(Lists),
    ShareRw(bool),
    PickShare,
    SharePicked(Option<PathBuf>),
    Unshare(String),
    Mount(String),
    Mounted(Result<String, String>),
    Unmount(String),
    Open(String),
    FormPeer(PeerChoice),
    Remotes(String, Result<Vec<String>, String>),
    FormRemote(String),
    PickLocal,
    LocalPicked(Option<PathBuf>),
    FormPull(bool),
    FormDelete(bool),
    AddSync,
    RunSync(u32),
    RemoveSync(u32),
}

fn pick_folder() -> Task<Option<PathBuf>> {
    Task::perform(
        async {
            rfd::AsyncFileDialog::new()
                .pick_folder()
                .await
                .map(|f| f.path().to_path_buf())
        },
        |p| p,
    )
}

impl App {
    /// PCs emparejados (conectados o no).
    pub(crate) fn pc_peers(&self) -> Vec<&Peer> {
        self.snapshot
            .peers
            .iter()
            .filter(|p| p.kind == "desktop")
            .collect()
    }

    pub(crate) fn folders_update(&mut self, msg: Msg) -> Task<Message> {
        let f = Message::Folders;
        match msg {
            Msg::Load => {
                let Some(d) = self.daemon.clone() else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        (
                            d.shares().await.unwrap_or_default(),
                            d.syncs().await.unwrap_or_default(),
                            d.mounts().await.unwrap_or_default(),
                        )
                    },
                    move |l| f(Msg::Loaded(l)),
                )
            }
            Msg::Loaded((shares, syncs, mounts)) => {
                self.folders.shares = shares;
                self.folders.syncs = syncs;
                self.folders.mounts = mounts;
                Task::none()
            }
            Msg::ShareRw(on) => {
                self.folders.share_rw = on;
                Task::none()
            }
            Msg::PickShare => pick_folder().map(move |p| f(Msg::SharePicked(p))),
            Msg::SharePicked(None) => Task::none(),
            Msg::SharePicked(Some(path)) => {
                let rw = self.folders.share_rw;
                let path = path.to_string_lossy().into_owned();
                self.call_value(
                    move |d| async move { d.share_add(&path, "", rw).await },
                    |name| tf("gui.folders.shared", &[("name", &name)]),
                )
                .chain(Task::done(f(Msg::Load)))
            }
            Msg::Unshare(name) => self
                .call(
                    tf("gui.folders.unshared", &[("name", &name)]),
                    move |d| async move { d.share_remove(&name).await },
                )
                .chain(Task::done(f(Msg::Load))),
            Msg::Mount(peer) => {
                let Some(d) = self.daemon.clone() else {
                    return Task::none();
                };
                self.folders.mounting = Some(peer.clone());
                Task::perform(
                    async move { d.mount(&peer, "").await.map_err(|e| dbus_error(&e)) },
                    move |r| f(Msg::Mounted(r)),
                )
            }
            Msg::Mounted(result) => {
                self.folders.mounting = None;
                match result {
                    Ok(dir) => {
                        Task::batch([Task::done(f(Msg::Open(dir))), Task::done(f(Msg::Load))])
                    }
                    Err(e) => Task::done(Message::Done(Err(e))),
                }
            }
            Msg::Unmount(peer) => self
                .call(t("gui.folders.unmounted"), move |d| async move {
                    d.unmount(&peer).await.map(|_| ())
                })
                .chain(Task::done(f(Msg::Load))),
            Msg::Open(dir) => {
                let _ = std::process::Command::new("xdg-open")
                    .arg(&dir)
                    .stdin(std::process::Stdio::null())
                    .spawn();
                Task::none()
            }
            Msg::FormPeer(peer) => {
                let form = &mut self.folders.form;
                form.remotes = None;
                form.remote = None;
                form.peer = Some(peer.clone());
                let Some(d) = self.daemon.clone() else {
                    return Task::none();
                };
                let id = peer.id.clone();
                Task::perform(
                    async move { d.remote_shares(&id).await.map_err(|e| dbus_error(&e)) },
                    move |r| f(Msg::Remotes(peer.id.clone(), r)),
                )
            }
            Msg::Remotes(peer, result) => {
                let form = &mut self.folders.form;
                if form.peer.as_ref().is_some_and(|p| p.id == peer) {
                    if let Ok(list) = &result
                        && list.len() == 1
                    {
                        form.remote = Some(list[0].clone());
                    }
                    form.remotes = Some(result);
                }
                Task::none()
            }
            Msg::FormRemote(r) => {
                self.folders.form.remote = Some(r);
                Task::none()
            }
            Msg::PickLocal => pick_folder().map(move |p| f(Msg::LocalPicked(p))),
            Msg::LocalPicked(p) => {
                if p.is_some() {
                    self.folders.form.local = p;
                }
                Task::none()
            }
            Msg::FormPull(on) => {
                self.folders.form.pull = on;
                Task::none()
            }
            Msg::FormDelete(on) => {
                self.folders.form.delete = on;
                Task::none()
            }
            Msg::AddSync => {
                let form = std::mem::take(&mut self.folders.form);
                let (Some(peer), Some(local), Some(remote)) = (form.peer, form.local, form.remote)
                else {
                    return Task::none();
                };
                let local = local.to_string_lossy().into_owned();
                self.call_value(
                    move |d| async move {
                        d.sync_add(&peer.id, &local, &remote, form.pull, form.delete)
                            .await
                    },
                    |n| tf("gui.folders.sync_added", &[("n", &n)]),
                )
                .chain(Task::done(f(Msg::Load)))
            }
            Msg::RunSync(n) => self.call(t("gui.folders.sync_started"), move |d| async move {
                d.sync_run(n).await
            }),
            Msg::RemoveSync(n) => self
                .call(
                    String::new(),
                    move |d| async move { d.sync_remove(n).await },
                )
                .chain(Task::done(f(Msg::Load))),
        }
    }

    /// Como [`App::call`], pero el aviso se arma con lo que devuelve el daemon.
    fn call_value<T, F, Fut>(
        &self,
        f: F,
        ok: impl FnOnce(T) -> String + Send + 'static,
    ) -> Task<Message>
    where
        T: Send + 'static,
        F: FnOnce(DaemonProxy<'static>) -> Fut,
        Fut: std::future::Future<Output = zbus::Result<T>> + Send + 'static,
    {
        let Some(d) = self.daemon.clone() else {
            return Task::done(Message::Done(Err(t("gui.error.no_daemon").into())));
        };
        let fut = f(d);
        Task::perform(
            async move { fut.await.map(ok).map_err(|e| dbus_error(&e)) },
            Message::Done,
        )
    }

    pub(crate) fn folders_view(&self, c: Colors) -> Element<'_, Message> {
        let f = Message::Folders;
        let st = &self.folders;
        let card = |content: Element<'static, Message>| -> Element<'static, Message> {
            container(content)
                .padding(20)
                .width(Length::Fill)
                .style(style::card(c.container, c.on_surface, Shape::List))
                .into()
        };
        let sub = |s: String| text(s).size(13).color(c.on_surface_variant);
        let tonal = |icon: Icon, label: &'static str| {
            button(labeled(icon, label, c.on_secondary_container))
                .padding(Padding::from([9, 18]))
                .style(style::button(c, ButtonKind::Tonal))
        };
        let mut col =
            column![self.title(c, t("gui.nav.folders"), t("gui.folders.subtitle").into())]
                .spacing(14);

        // --- Otros PCs: montar ---------------------------------------------
        col = col.push(self.section(c, t("gui.folders.other_pcs")));
        for p in self.pc_peers() {
            let mounted = st.mounts.iter().find(|(id, _)| id == &p.id);
            let busy = st.mounting.as_deref() == Some(p.id.as_str());
            let status = match (mounted, busy, p.connected) {
                (Some((_, dir)), _, _) => tf("gui.folders.mounted_at", &[("dir", dir)]),
                (None, true, _) => t("gui.folders.mounting").to_string(),
                (None, false, true) => t("gui.folders.not_mounted").to_string(),
                (None, false, false) => t("gui.devices.disconnected").to_string(),
            };
            let mut actions = row![].spacing(8);
            if let Some((_, dir)) = mounted {
                actions = actions
                    .push(
                        tonal(Icon::OpenInNew, t("gui.folders.open"))
                            .on_press(f(Msg::Open(dir.clone()))),
                    )
                    .push(
                        tonal(Icon::LinkOff, t("gui.folders.unmount"))
                            .on_press(f(Msg::Unmount(p.id.clone()))),
                    );
            } else {
                actions =
                    actions.push(tonal(Icon::Folder, t("gui.folders.mount")).on_press_maybe(
                        (p.connected && !busy).then(|| f(Msg::Mount(p.id.clone()))),
                    ));
            }
            col = col.push(card(
                row![
                    shape_icon(
                        Icon::Laptop,
                        Blob::Cookie9,
                        c.secondary_container,
                        c.on_secondary_container,
                        48.0,
                        0.0
                    ),
                    column![
                        text(short_name(&p.name).to_string()).size(18).font(BOLD),
                        sub(status),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    actions,
                ]
                .spacing(16)
                .align_y(Alignment::Center)
                .into(),
            ));
        }

        // --- Lo que comparte este PC ---------------------------------------
        col = col.push(self.section(c, t("gui.folders.shared_here")));
        let mut shares = column![].spacing(10);
        if st.shares.is_empty() {
            shares = shares.push(sub(t("gui.folders.no_shares").into()));
        }
        for (name, path, rw) in &st.shares {
            shares = shares.push(
                row![
                    column![
                        text(name.clone()).size(16).font(SEMIBOLD),
                        sub(format!(
                            "{path} · {}",
                            if *rw {
                                t("gui.folders.read_write")
                            } else {
                                t("gui.folders.read_only")
                            }
                        )),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(Icon::Delete.view(18.0, c.on_surface_variant))
                        .padding(8)
                        .style(style::button(c, ButtonKind::Text))
                        .on_press(f(Msg::Unshare(name.clone()))),
                ]
                .align_y(Alignment::Center),
            );
        }
        shares = shares.push(
            row![
                tonal(Icon::Add, t("gui.folders.share")).on_press(f(Msg::PickShare)),
                space().width(Length::Fill),
                text(t("gui.folders.allow_write")).size(14),
                toggler(st.share_rw)
                    .on_toggle(move |on| f(Msg::ShareRw(on)))
                    .size(24)
                    .style(style::toggler(c)),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
        col = col.push(card(shares.into()));

        // --- Carpetas sincronizadas ----------------------------------------
        col = col.push(self.section(c, t("gui.folders.syncs")));
        let mut syncs = column![].spacing(10);
        if st.syncs.is_empty() {
            syncs = syncs.push(sub(t("gui.folders.no_syncs").into()));
        }
        for (i, (_, peer_name, local, remote, pull, delete)) in st.syncs.iter().enumerate() {
            let n = i as u32 + 1;
            let arrow = if *pull { "←" } else { "→" };
            let mut detail = if *pull {
                t("gui.folders.pull").to_string()
            } else {
                t("gui.folders.push").to_string()
            };
            if *delete {
                detail = format!("{detail} · {}", t("gui.folders.mirror"));
            }
            syncs = syncs.push(
                row![
                    column![
                        text(format!(
                            "{local}  {arrow}  {}:{remote}",
                            short_name(peer_name)
                        ))
                        .size(15)
                        .font(SEMIBOLD),
                        sub(detail),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    tonal(Icon::Refresh, t("gui.folders.sync_now")).on_press(f(Msg::RunSync(n))),
                    button(Icon::Delete.view(18.0, c.on_surface_variant))
                        .padding(8)
                        .style(style::button(c, ButtonKind::Text))
                        .on_press(f(Msg::RemoveSync(n))),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
        col = col.push(card(syncs.into()));

        // Nueva sincronización.
        let form = &st.form;
        let peers: Vec<PeerChoice> = self
            .pc_peers()
            .into_iter()
            .map(|p| PeerChoice {
                id: p.id.clone(),
                name: p.name.clone(),
            })
            .collect();
        let remote: Element<'_, Message> = match &form.remotes {
            _ if form.peer.is_none() => space().into(),
            None => sub(t("gui.folders.loading").into()).into(),
            Some(Err(e)) => text(e.clone()).size(13).color(c.error).into(),
            Some(Ok(list)) if list.is_empty() => sub(t("gui.folders.peer_no_shares").into()).into(),
            Some(Ok(list)) => pick_list(list.clone(), form.remote.clone(), move |r| {
                f(Msg::FormRemote(r))
            })
            .placeholder(t("gui.folders.remote_folder"))
            .padding(8)
            .text_size(14)
            .into(),
        };
        let local_label = form
            .local
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| t("gui.folders.local_folder").to_string());
        let ready = form.peer.is_some() && form.local.is_some() && form.remote.is_some();
        col = col.push(card(
            column![
                text(t("gui.folders.new_sync")).size(16).font(SEMIBOLD),
                row![
                    pick_list(peers, form.peer.clone(), move |p| f(Msg::FormPeer(p)))
                        .placeholder(t("gui.folders.pick_pc"))
                        .padding(8)
                        .text_size(14),
                    remote,
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                row![
                    tonal(Icon::Folder, t("gui.folders.choose")).on_press(f(Msg::PickLocal)),
                    text(local_label).size(14).width(Length::Fill),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                self.switch_row(
                    c,
                    t("gui.folders.pull_switch"),
                    Some(t("gui.folders.pull_detail")),
                    form.pull,
                    move |on| f(Msg::FormPull(on)),
                ),
                self.switch_row(
                    c,
                    t("gui.folders.mirror_switch"),
                    Some(t("gui.folders.mirror_detail")),
                    form.delete,
                    move |on| f(Msg::FormDelete(on)),
                ),
                button(labeled(Icon::Add, t("gui.folders.add_sync"), c.on_primary))
                    .padding(Padding::from([10, 22]))
                    .style(style::button(c, ButtonKind::Filled))
                    .on_press_maybe(ready.then(|| f(Msg::AddSync))),
            ]
            .spacing(12)
            .into(),
        ));
        col.into()
    }
}

/// Mensaje de un error D-Bus sin el prefijo `org.freedesktop.DBus.Error.Failed: `.
fn dbus_error(e: &zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(_, Some(msg), _) => msg.clone(),
        other => other.to_string(),
    }
}
