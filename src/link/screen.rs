//! Ver y controlar la pantalla de este PC desde otro PC emparejado.
//!
//! Lado controlado: cada conexión VNC que llega por un canal (servicio
//! `vnc`, ver [`super::streams`]) arranca su propio `wayvnc` en un socket Unix
//! privado y se le conecta; al cerrarse el canal, `wayvnc` se cierra. Antes se
//! pide permiso con una notificación (Permitir / Permitir siempre /
//! Rechazar) y, mientras dura, otra fija avisa y deja cortar.
//!
//! Las pantallas se listan por Wayland (`wl_output`), sin depender del
//! compositor (Hyprland, niri, sway…).

use anyhow::Context;
use kushare_i18n::{t, tf};
use kushare_tray::notify::{MirrorNotification, Notifier, NotifierEvent};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use tokio::sync::{OnceCell, oneshot};

const ALLOW: &str = "kushare-screen-allow";
const ALWAYS: &str = "kushare-screen-always";
const DENY: &str = "kushare-screen-deny";
const CUT: &str = "kushare-screen-cut";

/// Tras una sesión permitida, reabrir antes de esto no vuelve a preguntar.
const GRACE: std::time::Duration = std::time::Duration::from_secs(20);

/// Tiempo para contestar al aviso de permiso.
pub const ASK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Una pantalla de este PC.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Output {
    pub name: String,
    pub description: String,
    pub width: i32,
    pub height: i32,
    /// Posición en el escritorio (para dibujarlas como están colocadas).
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
}

/// `screen.toml`: PCs a los que se dio «Permitir siempre».
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct ScreenConfig {
    #[serde(default)]
    always: Vec<String>,
    /// Teléfonos con «Permitir siempre» para controlar este PC (touchpad,
    /// teclado y segunda pantalla).
    #[serde(default)]
    remote: Vec<String>,
    /// Perfil elegido para ver cada PC (en el PC que controla).
    #[serde(default)]
    profiles: std::collections::BTreeMap<String, Profile>,
}

/// Perfil de rendimiento: calidad de imagen frente a fluidez y ancho de banda.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    /// Imagen sin pérdidas (ZRLE, color completo), hasta 60 fps. Para red rápida.
    #[value(name = "calidad", alias = "quality")]
    #[serde(alias = "quality")]
    Calidad,
    /// Se ajusta solo a la red (el visor elige), 30 fps.
    #[default]
    #[value(name = "equilibrado", alias = "balanced")]
    #[serde(alias = "balanced")]
    Equilibrado,
    /// Lo más fluido con poco ancho de banda: JPEG de baja calidad y más
    /// compresión, 20 fps. (H.264 de wayvnc `--gpu` se probó y no sirve:
    /// con NVIDIA wayvnc se cae y neatvnc acaba mandando la imagen en crudo.)
    #[value(name = "velocidad", alias = "speed")]
    #[serde(alias = "speed")]
    Velocidad,
}

impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Profile::Calidad => "calidad",
            Profile::Equilibrado => "equilibrado",
            Profile::Velocidad => "velocidad",
        }
    }

    /// Lo que se pide al PC controlado (argumentos del canal `vnc`).
    pub fn server_args(self) -> Vec<String> {
        match self {
            Profile::Calidad => vec!["fps=60".into()],
            Profile::Equilibrado => vec!["fps=30".into()],
            Profile::Velocidad => vec!["fps=20".into()],
        }
    }

    /// Parámetros de TigerVNC (`vncviewer`) para este perfil.
    pub fn tigervnc_args(self) -> &'static [&'static str] {
        match self {
            Profile::Calidad => &[
                "-AutoSelect=0",
                "-PreferredEncoding=ZRLE",
                "-FullColor=1",
                "-NoJPEG=1",
            ],
            Profile::Equilibrado => &["-AutoSelect=1"],
            Profile::Velocidad => &[
                "-AutoSelect=0",
                "-PreferredEncoding=Tight",
                "-QualityLevel=2",
                "-CompressLevel=6",
            ],
        }
    }
}

/// Perfil guardado para ver `peer` (Equilibrado si no hay).
pub fn saved_profile(peer: &str) -> Profile {
    load_config()
        .profiles
        .get(peer)
        .copied()
        .unwrap_or_default()
}

pub fn save_profile(peer: &str, profile: Profile) -> anyhow::Result<()> {
    let mut cfg = load_config();
    cfg.profiles.insert(peer.to_string(), profile);
    save_config(&cfg)
}

/// Ajustes que el PC controlado acepta en el canal `vnc`: [salida, "view",
/// "fps=N"]. Lo que no se entiende se ignora; los fps se acotan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VncRequest {
    pub output: String,
    pub view_only: bool,
    pub fps: u32,
}

impl VncRequest {
    pub fn parse(args: &[String]) -> Self {
        let mut req = Self {
            output: args.first().cloned().unwrap_or_default(),
            view_only: false,
            fps: 30,
        };
        for a in args.iter().skip(1) {
            match a.as_str() {
                "view" => req.view_only = true,
                other => {
                    if let Some(n) = other
                        .strip_prefix("fps=")
                        .and_then(|n| n.parse::<u32>().ok())
                    {
                        req.fps = n.clamp(5, 60);
                    }
                }
            }
        }
        req
    }
}

fn config_path() -> PathBuf {
    directories::ProjectDirs::from("", "", "kushare")
        .map(|d| d.config_dir().join("screen.toml"))
        .unwrap_or_else(|| PathBuf::from("screen.toml"))
}

fn load_config() -> ScreenConfig {
    std::fs::read_to_string(config_path())
        .ok()
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_config(cfg: &ScreenConfig) -> anyhow::Result<()> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, toml::to_string(cfg)?)?;
    Ok(())
}

/// ¿Tiene `peer` permiso permanente?
pub fn always_allowed(peer: &str) -> bool {
    load_config().always.iter().any(|p| p == peer)
}

/// Quita (o da) el permiso permanente a `peer`.
pub fn set_always(peer: &str, on: bool) -> anyhow::Result<()> {
    let mut cfg = load_config();
    cfg.always.retain(|p| p != peer);
    if on {
        cfg.always.push(peer.to_string());
    }
    save_config(&cfg)
}

/// ¿Tiene `peer` permiso permanente para controlar este PC desde el teléfono?
pub fn remote_always_allowed(peer: &str) -> bool {
    load_config().remote.iter().any(|p| p == peer)
}

/// Quita (o da) el permiso permanente de control remoto a `peer`.
pub fn set_remote_always(peer: &str, on: bool) -> anyhow::Result<()> {
    let mut cfg = load_config();
    cfg.remote.retain(|p| p != peer);
    if on {
        cfg.remote.push(peer.to_string());
    }
    save_config(&cfg)
}

/// A qué se refiere un «Permitir siempre».
#[derive(Clone, Copy)]
pub enum Scope {
    /// Ver o controlar la pantalla (otro PC, por VNC).
    Screen,
    /// Controlar este PC desde el teléfono.
    Remote,
}

/// Lo que espera una notificación de kushare-screen.
enum Pending {
    /// Pregunta de permiso: (respuesta, id del dispositivo para «siempre», alcance).
    Ask(oneshot::Sender<bool>, String, Scope),
    /// Sesión en curso: «Cortar».
    Session(oneshot::Sender<()>),
}

/// Avisos de pantalla (conexión propia con el servidor de notificaciones).
pub struct Screens {
    notifier: OnceCell<Option<Notifier<'static>>>,
    /// Último permiso dado a cada PC: reabrir (cambiar de perfil, de
    /// pantallas…) poco después no vuelve a preguntar.
    /// (cuándo, si incluía control: un permiso de «solo ver» no vale para controlar)
    granted: Mutex<HashMap<String, (std::time::Instant, bool)>>,
    pending: std::sync::Arc<Mutex<HashMap<u32, Pending>>>,
}

impl Default for Screens {
    fn default() -> Self {
        Self::new()
    }
}

impl Screens {
    pub fn new() -> Self {
        Self {
            notifier: OnceCell::new(),
            granted: Mutex::new(HashMap::new()),
            pending: Default::default(),
        }
    }

    async fn notifier(&self) -> Option<&Notifier<'static>> {
        self.notifier
            .get_or_init(|| async {
                let notifier = Notifier::connect().await.ok()?;
                let mut events = notifier.events().await.ok()?;
                let pending = self.pending.clone();
                tokio::spawn(async move {
                    while let Some(event) = events.recv().await {
                        let (id, action) = match event {
                            NotifierEvent::ActionInvoked { id, action } => (id, action),
                            NotifierEvent::Closed { id, .. } => (id, String::new()),
                            NotifierEvent::Replied { .. } => continue,
                        };
                        let Some(p) = pending.lock().expect("mutex envenenado").remove(&id) else {
                            continue;
                        };
                        match p {
                            Pending::Ask(answer, peer, scope) => {
                                if action == ALWAYS
                                    && let Err(err) = match scope {
                                        Scope::Screen => set_always(&peer, true),
                                        Scope::Remote => set_remote_always(&peer, true),
                                    }
                                {
                                    tracing::warn!(?err, "no se pudo guardar screen.toml");
                                }
                                let _ = answer.send(action == ALLOW || action == ALWAYS);
                            }
                            // Cerrar el aviso a mano no corta: solo el botón.
                            Pending::Session(cut) if action == CUT => {
                                let _ = cut.send(());
                            }
                            Pending::Session(_) => {}
                        }
                    }
                });
                Some(notifier)
            })
            .await
            .as_ref()
    }

    /// Pide permiso para ver (o controlar) la pantalla. Sin servidor de
    /// notificaciones o sin respuesta a tiempo, no.
    pub async fn ask(&self, peer: &str, name: &str, output: &str, view_only: bool) -> bool {
        if always_allowed(peer) || self.recently_granted(peer, view_only) {
            self.touch(peer, view_only);
            return true;
        }
        let allowed = self.ask_now(peer, name, output, view_only).await;
        if allowed {
            self.touch(peer, view_only);
        }
        allowed
    }

    /// Mantiene vivo el permiso mientras haya sesión (se llama al terminar).
    pub fn touch(&self, peer: &str, view_only: bool) {
        let mut granted = self.granted.lock().expect("mutex envenenado");
        // No rebaja un permiso de control a uno de «solo ver».
        let control = !view_only
            || granted
                .get(peer)
                .is_some_and(|(t, c)| *c && t.elapsed() < GRACE);
        granted.insert(peer.to_string(), (std::time::Instant::now(), control));
    }

    fn recently_granted(&self, peer: &str, view_only: bool) -> bool {
        self.granted
            .lock()
            .expect("mutex envenenado")
            .get(peer)
            .is_some_and(|(t, control)| t.elapsed() < GRACE && (view_only || *control))
    }

    /// Olvida el permiso reciente (al pulsar «Cortar»).
    pub fn revoke(&self, peer: &str) {
        self.granted.lock().expect("mutex envenenado").remove(peer);
    }

    async fn ask_now(&self, peer: &str, name: &str, output: &str, view_only: bool) -> bool {
        let summary = if view_only {
            tf("daemon.screen_ask_view", &[("name", &name)])
        } else {
            tf("daemon.screen_ask_control", &[("name", &name)])
        };
        self.ask_with(peer, summary, output_label(output), Scope::Screen)
            .await
    }

    /// Pregunta Permitir / Permitir siempre / Rechazar con un texto dado.
    /// Sin servidor de notificaciones o sin respuesta a tiempo, no.
    pub async fn ask_with(&self, peer: &str, summary: String, body: String, scope: Scope) -> bool {
        let Some(notifier) = self.notifier().await else {
            tracing::info!(%peer, "sin servidor de notificaciones: permiso denegado");
            return false;
        };
        let (tx, rx) = oneshot::channel();
        let id = match notifier
            .notify_full(&MirrorNotification {
                app_name: "kushare".into(),
                summary,
                body,
                actions: vec![
                    (ALLOW.into(), t("daemon.screen_allow").into()),
                    (ALWAYS.into(), t("daemon.screen_always").into()),
                    (DENY.into(), t("daemon.screen_deny").into()),
                ],
                persistent: true,
                ..Default::default()
            })
            .await
        {
            Ok(id) => id,
            Err(err) => {
                tracing::info!(?err, "no se pudo preguntar por la pantalla");
                return false;
            }
        };
        self.pending
            .lock()
            .expect("mutex envenenado")
            .insert(id, Pending::Ask(tx, peer.to_string(), scope));
        let answer = tokio::time::timeout(ASK_TIMEOUT, rx).await;
        self.pending.lock().expect("mutex envenenado").remove(&id);
        // Cerrarla siempre: algunos servidores (mako) no la quitan al pulsar un botón.
        let _ = notifier.close(id).await;
        matches!(answer, Ok(Ok(true)))
    }

    /// Aviso fijo mientras dura la sesión; el receptor salta con «Cortar».
    /// Devuelve el id para cerrarlo al terminar.
    pub async fn session_notice(
        &self,
        name: &str,
        output: &str,
        view_only: bool,
    ) -> (Option<u32>, oneshot::Receiver<()>) {
        let (tx, rx) = oneshot::channel();
        let Some(notifier) = self.notifier().await else {
            return (None, rx);
        };
        let summary = if view_only {
            tf("daemon.screen_viewing", &[("name", &name)])
        } else {
            tf("daemon.screen_controlling", &[("name", &name)])
        };
        match notifier
            .notify_full(&MirrorNotification {
                app_name: "kushare".into(),
                summary,
                body: output_label(output),
                actions: vec![(CUT.into(), t("daemon.screen_cut").into())],
                persistent: true,
                ..Default::default()
            })
            .await
        {
            Ok(id) => {
                self.pending
                    .lock()
                    .expect("mutex envenenado")
                    .insert(id, Pending::Session(tx));
                (Some(id), rx)
            }
            Err(_) => (None, rx),
        }
    }

    /// Cambia el texto del aviso de la sesión (tras cambiar de pantalla).
    pub async fn update_notice(&self, id: u32, name: &str, output: &str, view_only: bool) {
        let Some(notifier) = self.notifier().await else {
            return;
        };
        let summary = if view_only {
            tf("daemon.screen_viewing", &[("name", &name)])
        } else {
            tf("daemon.screen_controlling", &[("name", &name)])
        };
        let _ = notifier
            .notify_full(&MirrorNotification {
                replaces_id: id,
                app_name: "kushare".into(),
                summary,
                body: output_label(output),
                actions: vec![(CUT.into(), t("daemon.screen_cut").into())],
                persistent: true,
                ..Default::default()
            })
            .await;
    }

    pub async fn end_notice(&self, id: Option<u32>) {
        let Some(id) = id else { return };
        self.pending.lock().expect("mutex envenenado").remove(&id);
        if let Some(n) = self.notifier().await {
            let _ = n.close(id).await;
        }
    }
}

fn output_label(output: &str) -> String {
    if output.is_empty() {
        t("daemon.screen_main").to_string()
    } else {
        tf("daemon.screen_output", &[("output", &output)])
    }
}

/// `wayvnc` de una sesión: se cierra (y borra sus sockets) al soltarlo.
pub struct Wayvnc {
    child: tokio::process::Child,
    socket: PathBuf,
    ctl: PathBuf,
}

impl Wayvnc {
    /// Arranca `wayvnc` en un socket Unix propio y espera a que escuche.
    pub async fn start(req: &VncRequest) -> anyhow::Result<(Self, super::local_socket::Stream)> {
        let (output, view_only) = (req.output.as_str(), req.view_only);
        let dir = super::streams::Streams::socket_path()
            .parent()
            .map(|d| d.to_path_buf())
            .context("sin carpeta de sockets")?;
        std::fs::create_dir_all(&dir)?;
        let mut n = [0u8; 4];
        let _ = getrandom::fill(&mut n);
        let tag = u32::from_le_bytes(n);
        let socket = dir.join(format!("vnc-{tag:08x}.sock"));
        let ctl = dir.join(format!("vnc-{tag:08x}.ctl"));
        let mut cmd = tokio::process::Command::new("wayvnc");
        // -u: escuchar en un socket Unix; -r: dibujar el cursor; -S: socket
        // de control propio (no choca con un wayvnc del usuario).
        cmd.arg("-u").arg("-r").arg("-S").arg(&ctl);
        cmd.arg(format!("--max-fps={}", req.fps));
        if !output.is_empty() {
            cmd.arg(format!("--output={output}"));
        }
        if view_only {
            cmd.arg("--disable-input");
        }
        cmd.arg(&socket)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .context("no se pudo arrancar wayvnc (¿está instalado?)")?;
        let started = tokio::time::Instant::now();
        loop {
            if let Ok(stream) = super::local_socket::connect(&socket).await {
                return Ok((Self { child, socket, ctl }, stream));
            }
            if let Ok(Some(status)) = child.try_wait() {
                let mut err = String::new();
                if let Some(mut e) = child.stderr.take() {
                    use tokio::io::AsyncReadExt;
                    let _ = e.read_to_string(&mut err).await;
                }
                let line = err
                    .lines()
                    .rev()
                    .find(|l| l.contains("ERROR"))
                    .or_else(|| err.lines().last())
                    .unwrap_or_default()
                    .to_string();
                anyhow::bail!("wayvnc terminó ({status}): {}", line.trim());
            }
            if started.elapsed() > std::time::Duration::from_secs(5) {
                anyhow::bail!("wayvnc no arrancó a tiempo");
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}

impl Wayvnc {
    /// Cambia en caliente la pantalla que se comparte (`next` = la siguiente).
    /// El visor recibe el nuevo tamaño sin reconectar. Devuelve la pantalla
    /// que queda.
    pub async fn switch(ctl: &std::path::Path, output: &str) -> anyhow::Result<String> {
        let mut cmd = tokio::process::Command::new("wayvncctl");
        cmd.arg("-S").arg(ctl);
        if output == "next" {
            cmd.arg("output-cycle");
        } else {
            cmd.arg("output-set").arg(output);
        }
        let out = cmd.output().await.context("falta wayvncctl")?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            anyhow::bail!(
                "no se pudo cambiar de pantalla: {}",
                err.lines().last().unwrap_or_default().trim()
            );
        }
        // «* HDMI-A-1: "…" (1920x1080)» marca la que se comparte.
        let list = tokio::process::Command::new("wayvncctl")
            .arg("-S")
            .arg(ctl)
            .arg("output-list")
            .output()
            .await?;
        Ok(String::from_utf8_lossy(&list.stdout)
            .lines()
            .find_map(|l| l.trim_start().strip_prefix("* "))
            .and_then(|l| l.split(':').next())
            .unwrap_or(output)
            .to_string())
    }

    pub fn ctl(&self) -> PathBuf {
        self.ctl.clone()
    }
}

impl Drop for Wayvnc {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::remove_file(&self.ctl);
    }
}

/// Pantallas de este PC (por `wl_output`; fuera de Linux, ninguna).
pub fn outputs() -> anyhow::Result<Vec<Output>> {
    #[cfg(target_os = "linux")]
    {
        wayland_outputs()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Vec::new())
    }
}

#[cfg(target_os = "linux")]
fn wayland_outputs() -> anyhow::Result<Vec<Output>> {
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_output, wl_registry};
    use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

    #[derive(Default)]
    struct State {
        outputs: Vec<Output>,
    }
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    impl Dispatch<wl_output::WlOutput, usize> for State {
        fn event(
            state: &mut Self,
            _: &wl_output::WlOutput,
            event: wl_output::Event,
            index: &usize,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let Some(o) = state.outputs.get_mut(*index) else {
                return;
            };
            match event {
                wl_output::Event::Name { name } => o.name = name,
                wl_output::Event::Description { description } => o.description = description,
                wl_output::Event::Geometry { x, y, .. } => {
                    o.x = x;
                    o.y = y;
                }
                wl_output::Event::Mode {
                    flags: WEnum::Value(flags),
                    width,
                    height,
                    ..
                } if flags.contains(wl_output::Mode::Current) => {
                    o.width = width;
                    o.height = height;
                }
                _ => {}
            }
        }
    }

    let conn = Connection::connect_to_env().context("sin sesión Wayland")?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
    let qh = queue.handle();
    let mut state = State::default();
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" && global.version >= 4 {
            let index = state.outputs.len();
            state.outputs.push(Output::default());
            let _: wl_output::WlOutput =
                globals
                    .registry()
                    .bind(global.name, global.version.min(4), &qh, index);
        }
    }
    queue.roundtrip(&mut state)?;
    let mut list: Vec<Output> = state
        .outputs
        .into_iter()
        .filter(|o| !o.name.is_empty())
        .collect();
    // De izquierda a derecha y de arriba abajo, como están colocadas.
    list.sort_by_key(|o| (o.x, o.y));
    Ok(list)
}

/// Visores VNC conocidos y cómo pasarles `127.0.0.1:<puerto>`.
const VIEWERS: [(&str, &[&str]); 4] = [
    ("vncviewer", &["127.0.0.1::{port}"]),
    ("remmina", &["-c", "vnc://127.0.0.1:{port}"]),
    ("krdc", &["vnc://127.0.0.1:{port}"]),
    ("gvncviewer", &["127.0.0.1::{port}"]),
];

/// Orden para abrir un visor contra `port`. `KUSHARE_VNC_VIEWER` (con
/// `{port}`) manda sobre los conocidos.
pub fn viewer_command(port: u16, profile: Profile) -> anyhow::Result<std::process::Command> {
    let fill = |s: &str| s.replace("{port}", &port.to_string());
    if let Ok(custom) = std::env::var("KUSHARE_VNC_VIEWER") {
        let mut words = custom.split_whitespace().map(fill);
        let program = words.next().context("KUSHARE_VNC_VIEWER vacío")?;
        let mut cmd = std::process::Command::new(program);
        cmd.args(words);
        return Ok(cmd);
    }
    for (program, args) in VIEWERS {
        if crate::doctor::which(program) {
            let mut cmd = std::process::Command::new(program);
            // Calidad y compresión: solo TigerVNC las acepta por línea de órdenes.
            if program == "vncviewer" {
                cmd.args(profile.tigervnc_args());
            }
            cmd.args(args.iter().map(|a| fill(a)));
            return Ok(cmd);
        }
    }
    anyhow::bail!("no hay visor VNC instalado (instala tigervnc, remmina o krdc)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_override_fills_port() {
        // SAFETY: test de un solo hilo para esta variable.
        unsafe { std::env::set_var("KUSHARE_VNC_VIEWER", "visor --host 127.0.0.1:{port}") };
        let cmd = viewer_command(5901, Profile::Velocidad).unwrap();
        unsafe { std::env::remove_var("KUSHARE_VNC_VIEWER") };
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(cmd.get_program(), "visor");
        assert_eq!(args, ["--host", "127.0.0.1:5901"]);
    }

    #[test]
    fn vnc_request_parses_and_clamps() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let r = VncRequest::parse(&args(&["DP-1", "view", "fps=500", "gpu", "rm -rf"]));
        assert_eq!(
            r,
            VncRequest {
                output: "DP-1".into(),
                view_only: true,
                fps: 60,
            }
        );
        let r = VncRequest::parse(&args(&[""]));
        assert_eq!((r.fps, r.view_only), (30, false));
    }

    #[test]
    fn profile_names_round_trip() {
        use clap::ValueEnum;
        for p in Profile::value_variants() {
            assert_eq!(Profile::from_str(p.name(), true).ok(), Some(*p));
        }
        assert_eq!(
            Profile::from_str("speed", true).ok(),
            Some(Profile::Velocidad)
        );
    }
}
