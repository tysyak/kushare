//! Fila «Pantallas» de la tarjeta de otro PC (página Dispositivos): sus
//! monitores dibujados como están colocados, con su tamaño relativo. Un clic
//! abre ese monitor (`kushare screen`, que lanza el visor VNC); con la
//! ventana ya abierta, un clic en otro la cambia en caliente.

use super::*;
use iced::widget::column;
use kushare_dbus::ScreenRow;
use std::collections::{HashMap, HashSet};

/// Alto del monitor más alto, en píxeles de la GUI.
const TILE_HEIGHT: f32 = 92.0;

#[path = "../../link/screen_profiles.rs"]
mod screen_profiles;
use screen_profiles::PROFILES;

use screen_profiles::{load_profiles, save_profile};

/// Ventana abierta: qué pantalla muestra y el proceso `kushare screen`.
#[derive(Debug, Clone)]
pub struct Session {
    pub output: String,
    pub pid: u32,
}

#[derive(Debug, Clone, Default)]
pub struct ScreenState {
    /// Pantallas de cada PC (se piden al conectarse).
    pub outputs: HashMap<String, Result<Vec<ScreenRow>, String>>,
    /// PCs con «Solo ver» marcado.
    pub view_only: HashSet<String>,
    /// Ventana abierta por PC.
    pub sessions: HashMap<String, Session>,
    /// Perfil por PC (de `screen.toml`; se lee la primera vez).
    pub profiles: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Load(String),
    Loaded(String, Result<Vec<ScreenRow>, String>),
    ViewOnly(String, bool),
    /// Clic en una pantalla (o `all`): abrir o cambiar la ventana abierta.
    Pick(String, String),
    Switched(String, String, Result<(), String>),
    /// Se cerró el visor del proceso `pid` (con el error, si lo hubo).
    Closed(String, u32, Result<(), String>),
    /// Perfil elegido; con la ventana abierta, se reabre con él.
    Profile(String, &'static str),
}

/// Ruta de `kushare` (junto a este binario si está, si no la del PATH).
fn kushare_exe() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("kushare")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| "kushare".into())
}

fn dbus_text(e: zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(_, Some(m), _) => m,
        other => other.to_string(),
    }
}

impl App {
    /// Pide las pantallas de los PCs conectados que aún no se tienen.
    pub(crate) fn screens_to_load(&mut self) -> Vec<Task<Message>> {
        let ids: Vec<String> = self
            .snapshot
            .peers
            .iter()
            .filter(|p| p.kind == "desktop" && p.connected)
            .filter(|p| !self.remote_screen.outputs.contains_key(&p.id))
            .map(|p| p.id.clone())
            .collect();
        ids.into_iter()
            .map(|id| Task::done(Message::RemoteScreen(Msg::Load(id))))
            .collect()
    }

    pub(crate) fn screen_update(&mut self, msg: Msg) -> Task<Message> {
        let rs = Message::RemoteScreen;
        match msg {
            Msg::Load(peer) => {
                let Some(d) = self.daemon.clone() else {
                    return Task::none();
                };
                // Marca «cargando» para no repetir la petición.
                self.remote_screen
                    .outputs
                    .insert(peer.clone(), Ok(Vec::new()));
                Task::perform(
                    {
                        let peer = peer.clone();
                        async move { d.screen_outputs(&peer).await.map_err(dbus_text) }
                    },
                    move |r| rs(Msg::Loaded(peer.clone(), r)),
                )
            }
            Msg::Loaded(peer, r) => {
                self.remote_screen.outputs.insert(peer, r);
                Task::none()
            }
            Msg::ViewOnly(peer, on) => {
                if on {
                    self.remote_screen.view_only.insert(peer);
                } else {
                    self.remote_screen.view_only.remove(&peer);
                }
                Task::none()
            }
            Msg::Pick(peer, output) => {
                let open = self
                    .remote_screen
                    .sessions
                    .get(&peer)
                    .map(|s| s.output.clone());
                match open {
                    // Ya hay una ventana de una sola pantalla: cambiarla.
                    Some(current) if current != "all" && output != "all" => {
                        if current == output {
                            return Task::none();
                        }
                        let Some(d) = self.daemon.clone() else {
                            return Task::none();
                        };
                        Task::perform(
                            {
                                let (peer, output) = (peer.clone(), output.clone());
                                async move { d.screen_switch(&peer, &output).await.map_err(dbus_text) }
                            },
                            move |r| rs(Msg::Switched(peer.clone(), output.clone(), r)),
                        )
                    }
                    Some(_) => {
                        self.toast = Some(t("gui.screen.close_first").into());
                        Task::none()
                    }
                    None => self.open_screen(peer, output),
                }
            }
            Msg::Switched(peer, output, Ok(())) => {
                if let Some(s) = self.remote_screen.sessions.get_mut(&peer) {
                    s.output = output;
                }
                Task::none()
            }
            Msg::Switched(_, _, Err(e)) => Task::done(Message::Done(Err(e))),
            Msg::Closed(peer, pid, r) => {
                // Si ya se reabrió (cambio de perfil), es el proceso viejo.
                if self.remote_screen.sessions.get(&peer).map(|s| s.pid) != Some(pid) {
                    return Task::none();
                }
                self.remote_screen.sessions.remove(&peer);
                match r {
                    Ok(()) => Task::none(),
                    Err(e) => Task::done(Message::Done(Err(e))),
                }
            }
            Msg::Profile(peer, profile) => {
                save_profile(&peer, profile);
                self.remote_screen
                    .profiles
                    .get_or_insert_with(load_profiles)
                    .insert(peer.clone(), profile.to_string());
                match self.remote_screen.sessions.remove(&peer) {
                    Some(session) => {
                        // Reabrir con el perfil nuevo (el otro PC no vuelve a
                        // preguntar si acaba de dar permiso).
                        // SAFETY: señal a un proceso hijo nuestro.
                        unsafe { libc::kill(session.pid as i32, libc::SIGTERM) };
                        self.open_screen(peer, session.output)
                    }
                    None => Task::none(),
                }
            }
        }
    }

    /// Perfil elegido para `peer`.
    pub(crate) fn screen_profile(&self, peer: &str) -> String {
        self.remote_screen
            .profiles
            .clone()
            .unwrap_or_else(load_profiles)
            .get(peer)
            .cloned()
            .unwrap_or_else(|| "equilibrado".into())
    }

    fn open_screen(&mut self, peer: String, output: String) -> Task<Message> {
        if self.remote_screen.profiles.is_none() {
            self.remote_screen.profiles = Some(load_profiles());
        }
        let mut cmd = std::process::Command::new(kushare_exe());
        cmd.arg("screen")
            .arg(&peer)
            .arg("--profile")
            .arg(self.screen_profile(&peer));
        if !output.is_empty() {
            cmd.arg("--output").arg(&output);
        }
        if self.remote_screen.view_only.contains(&peer) {
            cmd.arg("--view-only");
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        let child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => return Task::done(Message::Done(Err(e.to_string()))),
        };
        let pid = child.id();
        self.remote_screen
            .sessions
            .insert(peer.clone(), Session { output, pid });
        self.toast = Some(t("gui.screen.opening").into());
        // Vive mientras el visor esté abierto; los errores (sin permiso,
        // sin visor…) salen en el aviso.
        Task::perform(
            async move {
                let out = tokio::task::spawn_blocking(move || child.wait_with_output())
                    .await
                    .map_err(|e| e.to_string())?;
                match out {
                    Ok(o) if o.status.success() => Ok(()),
                    // Cerrado por nosotros (cambio de perfil): sin aviso.
                    Ok(o) if o.status.code().is_none() => Ok(()),
                    Ok(o) => Err(String::from_utf8_lossy(&o.stderr)
                        .trim()
                        .trim_start_matches("Error: ")
                        .to_string()),
                    Err(e) => Err(e.to_string()),
                }
            },
            move |r| Message::RemoteScreen(Msg::Closed(peer.clone(), pid, r)),
        )
    }

    /// Fila de la tarjeta de un PC conectado.
    pub(crate) fn screen_row<'a>(&self, c: Colors, peer: &Peer) -> Element<'a, Message> {
        let id = peer.id.clone();
        let st = &self.remote_screen;
        let session = st.sessions.get(&id).map(|s| s.output.clone());
        let outputs = match st.outputs.get(&id) {
            Some(Ok(list)) => list.clone(),
            _ => Vec::new(),
        };
        let max_h = outputs.iter().map(|o| o.3).max().unwrap_or(1).max(1) as f32;
        let mut tiles = row![].spacing(10).align_y(Alignment::End);
        for (name, description, w, h, _, _) in &outputs {
            let scale = TILE_HEIGHT / max_h;
            let (tw, th) = ((*w as f32 * scale).max(84.0), (*h as f32 * scale).max(48.0));
            let showing = session.as_deref() == Some(name.as_str());
            let (bg, fg) = if showing {
                (c.primary, c.on_primary)
            } else {
                (c.secondary_container, c.on_secondary_container)
            };
            let tile = button(
                container(
                    column![
                        text(name.clone()).size(14).font(BOLD).color(fg),
                        text(format!("{w}×{h}")).size(12).color(fg),
                    ]
                    .spacing(2)
                    .align_x(Alignment::Center),
                )
                .center(Length::Fill),
            )
            .width(Length::Fixed(tw))
            .height(Length::Fixed(th))
            .padding(4)
            .style(move |_: &Theme, status| {
                let hover = matches!(status, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: Some(
                        if hover && !showing {
                            Color { a: 0.85, ..bg }
                        } else {
                            bg
                        }
                        .into(),
                    ),
                    text_color: fg,
                    border: iced::Border {
                        color: if showing { c.on_surface } else { fg },
                        width: if showing { 3.0 } else { 1.5 },
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                }
            })
            .on_press(Message::RemoteScreen(Msg::Pick(id.clone(), name.clone())));
            tiles = tiles.push(iced::widget::tooltip(
                tile,
                container(text(description.clone()).size(12))
                    .padding(6)
                    .style(style::card(c.container_highest, c.on_surface, Shape::List)),
                iced::widget::tooltip::Position::Bottom,
            ));
        }
        let hint: String = match (&session, st.outputs.get(&id)) {
            (Some(s), _) if s == "all" => t("gui.screen.showing_all").into(),
            (Some(s), _) => tf("gui.screen.showing", &[("output", s)]),
            (None, Some(Err(e))) => e.clone(),
            (None, Some(Ok(l))) if l.is_empty() => t("gui.screen.detecting").into(),
            _ => t("gui.screen.click").into(),
        };
        let tonal = |icon: Icon, label: &'static str| {
            button(labeled(icon, label, c.on_secondary_container))
                .padding(Padding::from([8, 16]))
                .style(style::button(c, ButtonKind::Tonal))
        };
        let mut controls = row![].spacing(10).align_y(Alignment::Center);
        if outputs.len() > 1 {
            controls = controls.push(
                tonal(Icon::Apps, t("gui.screen.all"))
                    .on_press(Message::RemoteScreen(Msg::Pick(id.clone(), "all".into()))),
            );
        }
        if outputs.is_empty() {
            // Sin lista (aún, o falló): al menos la principal.
            controls = controls.push(
                tonal(Icon::Laptop, t("gui.screen.main"))
                    .on_press(Message::RemoteScreen(Msg::Pick(id.clone(), String::new()))),
            );
        }
        let current = self.screen_profile(&id);
        let mut seg = row![].spacing(2);
        for (i, profile) in PROFILES.iter().enumerate() {
            let selected = current == *profile;
            let label = match *profile {
                "calidad" => t("gui.screen.quality"),
                "velocidad" => t("gui.screen.speed"),
                _ => t("gui.screen.balanced"),
            };
            seg = seg.push(iced::widget::tooltip(
                button(text(label).size(13).font(SEMIBOLD).color(if selected {
                    c.on_primary
                } else {
                    c.on_surface
                }))
                .padding(Padding::from([7, 14]))
                .style(style::button(
                    c,
                    ButtonKind::Segment {
                        selected,
                        first: i == 0,
                        last: i == PROFILES.len() - 1,
                    },
                ))
                .on_press(Message::RemoteScreen(Msg::Profile(id.clone(), profile))),
                container(
                    text(match *profile {
                        "calidad" => t("gui.screen.quality_detail"),
                        "velocidad" => t("gui.screen.speed_detail"),
                        _ => t("gui.screen.balanced_detail"),
                    })
                    .size(12),
                )
                .padding(6)
                .style(style::card(c.container_highest, c.on_surface, Shape::List)),
                iced::widget::tooltip::Position::Bottom,
            ));
        }
        controls = controls
            .push(seg)
            .push(
                button(Icon::Refresh.view(18.0, c.on_surface_variant))
                    .padding(8)
                    .style(style::button(c, ButtonKind::Text))
                    .on_press(Message::RemoteScreen(Msg::Load(id.clone()))),
            )
            .push(space().width(Length::Fill))
            .push(text(t("gui.screen.view_only")).size(14))
            .push(
                toggler(st.view_only.contains(&id))
                    .on_toggle(move |on| Message::RemoteScreen(Msg::ViewOnly(id.clone(), on)))
                    .size(24)
                    .style(style::toggler(c)),
            );
        column![
            row![
                text(t("gui.screen.title")).font(SEMIBOLD),
                text(hint).size(13),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            tiles,
            controls,
        ]
        .spacing(10)
        .into()
    }
}
