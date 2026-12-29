//! Estado de la TUI: lo que se sabe del daemon, la pestaña abierta, las
//! listas y su selección. Las llamadas a D-Bus van en tareas aparte y
//! vuelven como [`Ev`] por el canal, para no bloquear el dibujo.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use futures_util::StreamExt;
use kushare_dbus::{
    CallLogRow, CameraRow, ClipRow, DaemonProxy, HotspotAclRow, HotspotClientRow, HotspotRow,
    MicRow, PeerRow, PeerStateReply, PhoneNotificationRow, QrRow, SmsRow, SmsThreadRow, UsbNetRow,
    WebcamRow,
};
use kushare_i18n::{t, tf};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Home,
    Phone,
    Messages,
    Calls,
    Notifications,
    Clipboard,
    Devices,
    Send,
    Camera,
    Qr,
    /// Solo sale si hay plugins instalados.
    Plugins,
    /// Solo sale con algún PC emparejado.
    Folders,
    /// Explorador de archivos del teléfono (con un teléfono emparejado).
    Files,
}

impl Tab {
    pub const ALL: [Tab; 10] = [
        Tab::Home,
        Tab::Phone,
        Tab::Messages,
        Tab::Calls,
        Tab::Notifications,
        Tab::Clipboard,
        Tab::Devices,
        Tab::Send,
        Tab::Camera,
        Tab::Qr,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Home => t("gui.nav.home"),
            Tab::Phone => t("gui.nav.phone"),
            Tab::Messages => t("gui.nav.messages"),
            Tab::Calls => t("gui.nav.calls"),
            Tab::Notifications => t("gui.nav.notifications"),
            Tab::Clipboard => t("gui.nav.clipboard"),
            Tab::Devices => t("gui.nav.devices"),
            Tab::Send => t("gui.nav.send"),
            Tab::Camera => t("gui.nav.camera"),
            Tab::Qr => t("gui.camera.qr_title"),
            Tab::Plugins => t("gui.nav.plugins"),
            Tab::Folders => t("gui.nav.folders"),
            Tab::Files => t("gui.nav.files"),
        }
    }

    fn from_name(name: &str) -> Option<Tab> {
        Some(match name {
            "home" => Tab::Home,
            "phone" => Tab::Phone,
            "messages" => Tab::Messages,
            "calls" => Tab::Calls,
            "notifications" => Tab::Notifications,
            "clipboard" => Tab::Clipboard,
            "devices" => Tab::Devices,
            "send" => Tab::Send,
            "camera" => Tab::Camera,
            "qr" => Tab::Qr,
            "plugins" => Tab::Plugins,
            "folders" => Tab::Folders,
            "files" => Tab::Files,
            _ => return None,
        })
    }
}

/// Fila seleccionable de la pestaña *Plugins*: el plugin (Enter lo activa o
/// desactiva) o uno de sus botones (Enter lo pulsa).
#[derive(Debug, Clone, PartialEq)]
pub enum PluginRow {
    Plugin(String, bool),
    Button {
        plugin: String,
        card: String,
        action: String,
    },
}

/// Qué se está escribiendo en la línea de entrada.
#[derive(Debug, Clone, PartialEq)]
pub enum InputKind {
    /// Respuesta a la conversación abierta.
    Sms,
    /// Número a marcar.
    Dial,
    /// Respuesta rápida a una notificación: (key, acción).
    Reply(String, String),
    /// Ruta del archivo a mandar.
    SendPath,
    /// Ruta del archivo a mandar a otro PC por el enlace: (id, nombre).
    SendPathPc(String, String),
    /// Carpeta a compartir (con escritura o no).
    SharePath(bool),
    /// Archivo a subir a la carpeta abierta del teléfono.
    PhoneUpload,
    /// Nombre de la carpeta nueva en el teléfono.
    PhoneMkdir,
    /// Nueva sincronización con el PC (id, nombre).
    NewSync(String, String),
    /// Nombre de la red de «Compartir internet».
    HotspotSsid,
    /// Clave de esa red.
    HotspotPassword,
    /// Número de la lista o MAC a bloquear / permitir / quitar.
    HotspotBlock,
    HotspotAllow,
    HotspotUnlist,
}

#[derive(Debug, Clone)]
pub struct Input {
    pub kind: InputKind,
    pub text: String,
}

/// Lo que llega a la TUI desde las tareas de fondo.
pub enum Ev {
    Connected(DaemonProxy<'static>),
    Disconnected,
    /// Cambió algo del daemon: volver a leer el estado.
    Changed,
    NotificationsChanged,
    SmsChanged(String),
    ClipboardChanged,
    QrChanged,
    HotspotChanged,
    /// Estado del punto de acceso y texto de su QR.
    Hotspot(HotspotRow, String, Vec<HotspotClientRow>, HotspotAclRow),
    /// Estado del internet por USB.
    Usb(UsbNetRow),
    Cameras(Result<Vec<CameraRow>, String>),
    Webcam(WebcamRow, MicRow),
    Qr(Vec<QrRow>),
    PluginsChanged,
    Plugins(Vec<kushare_plugin::PluginInfo>),
    Folders(crate::folders::Folders),
    /// Resultado de una orden de la pestaña *Carpetas* (se vuelve a leer).
    FoldersDone(Result<String, String>),
    /// Carpeta del teléfono leída: (ruta, entradas).
    PhoneFiles(String, Result<Vec<kushare_dbus::FsRow>, String>),
    /// Resultado de una orden de la pestaña *Archivos* (y si volver a leer).
    FilesDone(Result<String, String>, bool),
    Snapshot {
        name: String,
        peers: Vec<PeerRow>,
        states: HashMap<String, PeerStateReply>,
    },
    Notifications(Result<Vec<PhoneNotificationRow>, String>),
    Threads(Result<Vec<SmsThreadRow>, String>),
    Messages(String, Result<Vec<SmsRow>, String>),
    Calls(Result<Vec<CallLogRow>, String>),
    Clipboard(Result<Vec<ClipRow>, String>),
    /// Resultado de una orden: texto para el aviso de abajo.
    Done(Result<String, String>),
}

pub struct App {
    tx: mpsc::UnboundedSender<Ev>,
    pub daemon: Option<DaemonProxy<'static>>,
    pub connected: bool,
    pub device_name: String,
    pub peers: Vec<PeerRow>,
    pub states: HashMap<String, PeerStateReply>,
    pub tab: Tab,
    pub notifs: Vec<PhoneNotificationRow>,
    pub threads: Vec<SmsThreadRow>,
    /// Conversación abierta: (id, mensajes, más reciente primero).
    pub conversation: Option<(String, Vec<SmsRow>)>,
    pub calls: Vec<CallLogRow>,
    pub clipboard: Vec<ClipRow>,
    pub cameras: Vec<CameraRow>,
    pub webcam: WebcamRow,
    /// Motor de la webcam: "auto", "v4l2" o "pipewire" (tecla p).
    pub backend: &'static str,
    pub mic: MicRow,
    /// Micrófono como entrada predeterminada (tecla d).
    pub mic_default: bool,
    /// Tonos DTMF mandados en la llamada en curso.
    pub tones: String,
    /// Desde cuándo hay una llamada activa (contador de la barra).
    pub call_since: Option<Instant>,
    pub qr: Vec<QrRow>,
    pub plugins: Vec<kushare_plugin::PluginInfo>,
    pub folders: crate::folders::Folders,
    pub files: crate::phone_files::PhoneFiles,
    /// «Compartir internet»: estado y QR ya dibujado (líneas Unicode).
    pub hotspot: HotspotRow,
    pub hotspot_qr: Vec<String>,
    /// Dispositivos conectados y filtro por MAC.
    pub hotspot_clients: Vec<HotspotClientRow>,
    pub hotspot_acl: HotspotAclRow,
    pub usb: UsbNetRow,
    /// Selección de cada lista (por pestaña).
    pub selected: HashMap<&'static str, usize>,
    pub input: Option<Input>,
    pub send_path: Option<PathBuf>,
    pub toast: Option<(String, Instant)>,
    /// Segunda pantalla pedida desde aquí.
    second_screen: bool,
    pub loading: bool,
    pub quit: bool,
}

/// Cuánto se ve un aviso abajo.
const TOAST: Duration = Duration::from_secs(5);

impl App {
    pub fn new(
        tx: mpsc::UnboundedSender<Ev>,
        send_path: Option<PathBuf>,
        screen: Option<&str>,
    ) -> Self {
        let tab = if send_path.is_some() {
            Tab::Send
        } else {
            screen.and_then(Tab::from_name).unwrap_or(Tab::Home)
        };
        Self {
            tx,
            daemon: None,
            connected: false,
            device_name: String::new(),
            peers: Vec::new(),
            states: HashMap::new(),
            tab,
            notifs: Vec::new(),
            threads: Vec::new(),
            conversation: None,
            calls: Vec::new(),
            clipboard: Vec::new(),
            cameras: Vec::new(),
            webcam: Default::default(),
            backend: "auto",
            mic: Default::default(),
            mic_default: false,
            tones: String::new(),
            call_since: None,
            qr: Vec::new(),
            plugins: Vec::new(),
            folders: Default::default(),
            files: Default::default(),
            hotspot: Default::default(),
            hotspot_qr: Vec::new(),
            hotspot_clients: Vec::new(),
            hotspot_acl: Default::default(),
            usb: Default::default(),
            selected: HashMap::new(),
            input: None,
            send_path,
            toast: None,
            second_screen: false,
            loading: false,
            quit: false,
        }
    }

    /// El teléfono conectado (el primero).
    pub fn phone(&self) -> Option<&PeerRow> {
        self.peers.iter().find(|p| p.3 && p.2 == "android")
    }

    pub fn phone_state(&self) -> Option<&PeerStateReply> {
        self.phone().and_then(|p| self.states.get(&p.0))
    }

    pub fn sel(&self, list: &'static str) -> usize {
        self.selected.get(list).copied().unwrap_or(0)
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }

    // --- Tareas -------------------------------------------------------------

    /// Ejecuta `job` con el daemon en otra tarea; su resultado vuelve como evento.
    pub fn spawn<F, Fut>(&self, job: F)
    where
        F: FnOnce(DaemonProxy<'static>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Ev> + Send,
    {
        if let Some(d) = self.daemon.clone() {
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let _ = tx.send(job(d).await);
            });
        }
    }

    /// Una orden al teléfono: avisa con `ok` si sale bien.
    fn command<F, Fut>(&self, ok: String, job: F)
    where
        F: FnOnce(DaemonProxy<'static>, String) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = zbus::Result<()>> + Send,
    {
        let Some(peer) = self.phone().map(|p| p.0.clone()) else {
            return;
        };
        self.spawn(
            move |d| async move { Ev::Done(job(d, peer).await.map(|_| ok).map_err(err_text)) },
        );
    }

    fn refresh(&self) {
        self.spawn(|d| async move {
            let name = d.device_name().await.unwrap_or_default();
            let peers = d.peers().await.unwrap_or_default();
            let mut states = HashMap::new();
            for p in peers.iter().filter(|p| p.3) {
                if let Ok(st) = d.peer_state(&p.0).await {
                    states.insert(p.0.clone(), st);
                }
            }
            Ev::Snapshot {
                name,
                peers,
                states,
            }
        });
    }

    fn load_notifications(&self) {
        let Some(peer) = self.phone().map(|p| p.0.clone()) else {
            return;
        };
        self.spawn(move |d| async move {
            Ev::Notifications(d.phone_notifications(&peer).await.map_err(err_text))
        });
    }

    fn load_hotspot(&self) {
        self.spawn(|d| async move { Ev::Usb(d.usbnet_status().await.unwrap_or_default()) });
        self.spawn(|d| async move {
            Ev::Hotspot(
                d.hotspot_status().await.unwrap_or_default(),
                d.hotspot_qr().await.unwrap_or_default(),
                d.hotspot_clients().await.unwrap_or_default(),
                d.hotspot_acl().await.unwrap_or_default(),
            )
        });
    }

    /// Carga lo que necesita la pestaña abierta.
    fn load_tab(&mut self) {
        if self.tab == Tab::Devices {
            self.load_hotspot();
        }
        if self.tab == Tab::Folders {
            self.load_folders();
        }
        if self.tab == Tab::Files {
            self.load_phone_files(self.files.path.clone());
        }
        let Some(peer) = self.phone().map(|p| p.0.clone()) else {
            return;
        };
        self.loading = true;
        match self.tab {
            Tab::Messages => self.spawn(move |d| async move {
                Ev::Threads(
                    d.sms_threads(&peer, 0, 60)
                        .await
                        .map(|(_, list)| list)
                        .map_err(err_text),
                )
            }),
            Tab::Calls => self.spawn(move |d| async move {
                Ev::Calls(d.call_log(&peer, 100).await.map_err(err_text))
            }),
            Tab::Clipboard => self.spawn(|d| async move {
                Ev::Clipboard(d.clipboard_history().await.map_err(err_text))
            }),
            Tab::Notifications => self.load_notifications(),
            Tab::Camera => {
                self.spawn(move |d| async move {
                    Ev::Cameras(d.cameras(&peer).await.map_err(err_text))
                });
                self.load_webcam();
            }
            Tab::Qr => self.load_qr(),
            _ => self.loading = false,
        }
    }

    fn load_webcam(&self) {
        self.spawn(|d| async move {
            Ev::Webcam(
                d.webcam_status().await.unwrap_or_default(),
                d.mic_status().await.unwrap_or_default(),
            )
        });
    }

    /// ¿Hay una llamada en curso en el teléfono? (sus teclas son tonos DTMF)
    pub fn in_call(&self) -> bool {
        self.phone_state()
            .is_some_and(|st| matches!(st.2.0.as_str(), "active" | "dialing" | "offhook"))
    }

    fn load_plugins(&self) {
        self.spawn(|d| async move {
            Ev::Plugins(
                d.plugins()
                    .await
                    .ok()
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .unwrap_or_default(),
            )
        });
    }

    /// Pestañas visibles (*Plugins* solo con alguno instalado).
    pub fn tabs(&self) -> Vec<Tab> {
        let mut tabs = Tab::ALL.to_vec();
        if self.local_plugins().next().is_some() {
            tabs.push(Tab::Plugins);
        }
        if self.pc_peers().next().is_some() {
            tabs.push(Tab::Folders);
        }
        if self.phone().is_some() {
            tabs.push(Tab::Files);
        }
        tabs
    }

    /// Plugins de este PC (los del teléfono salen en su pestaña).
    pub fn local_plugins(&self) -> impl Iterator<Item = &kushare_plugin::PluginInfo> {
        self.plugins.iter().filter(|p| p.device.is_empty())
    }

    /// Filas seleccionables de la pestaña *Plugins*, en el orden en que se dibujan.
    pub fn plugin_rows(&self) -> Vec<PluginRow> {
        let mut rows = Vec::new();
        for p in self.local_plugins() {
            rows.push(PluginRow::Plugin(p.id.clone(), p.enabled));
            for card in &p.cards {
                for w in &card.widgets {
                    if let kushare_plugin::Widget::Button { id, .. } = w {
                        rows.push(PluginRow::Button {
                            plugin: p.id.clone(),
                            card: card.id.clone(),
                            action: id.clone(),
                        });
                    }
                }
            }
        }
        rows
    }

    fn load_qr(&self) {
        self.spawn(|d| async move { Ev::Qr(d.qr_history().await.unwrap_or_default()) });
    }

    fn open_thread(&mut self, thread: String) {
        let Some(peer) = self.phone().map(|p| p.0.clone()) else {
            return;
        };
        self.conversation = Some((thread.clone(), Vec::new()));
        self.spawn(move |d| async move {
            let r = d
                .sms_messages(&peer, &thread, 50, 0)
                .await
                .map_err(err_text);
            Ev::Messages(thread, r)
        });
    }

    // --- Eventos ------------------------------------------------------------

    pub fn on_tick(&mut self) {
        if self
            .toast
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() > TOAST)
        {
            self.toast = None;
        }
        if !self.tones.is_empty() && !self.in_call() {
            self.tones.clear();
        }
        let active = self.phone_state().is_some_and(|st| st.2.0 == "active");
        match (active, self.call_since) {
            (true, None) => self.call_since = Some(Instant::now()),
            (false, Some(_)) => self.call_since = None,
            _ => {}
        }
        // fps de la webcam mientras se ve su pestaña o está en marcha.
        if self.connected
            && (self.tab == Tab::Camera || !self.webcam.1.is_empty() || !self.mic.1.is_empty())
        {
            self.load_webcam();
        }
    }

    pub fn on_event(&mut self, ev: Ev) {
        match ev {
            Ev::Connected(d) => {
                self.daemon = Some(d);
                self.connected = true;
                self.refresh();
                self.load_hotspot();
                self.load_plugins();
                self.load_folders();
            }
            Ev::Disconnected => {
                self.connected = false;
                self.daemon = None;
                self.peers.clear();
                self.states.clear();
            }
            Ev::Changed => {
                self.refresh();
                if self.tab == Tab::Folders {
                    // Montajes que empiezan o terminan, PCs que se conectan.
                    self.load_folders();
                }
                // Los datos del internet por USB no llegan con señal.
                if self.usb.0 {
                    self.load_hotspot();
                }
            }
            Ev::NotificationsChanged => self.load_notifications(),
            Ev::SmsChanged(thread) => {
                if self.tab == Tab::Messages {
                    self.load_tab();
                    if let Some((open, _)) = &self.conversation
                        && (thread.is_empty() || *open == thread)
                    {
                        let open = open.clone();
                        self.open_thread(open);
                    }
                }
            }
            Ev::QrChanged => self.load_qr(),
            Ev::PluginsChanged => self.load_plugins(),
            Ev::Plugins(list) => {
                self.plugins = list;
                if self.plugins.is_empty() && self.tab == Tab::Plugins {
                    self.tab = Tab::Home;
                }
            }
            Ev::HotspotChanged => self.load_hotspot(),
            Ev::Usb(row) => {
                if self.usb.1 && !row.1 && !row.0 && !row.4.is_empty() {
                    self.toast(row.4.clone());
                }
                self.usb = row;
            }
            Ev::Hotspot(row, qr, clients, acl) => {
                self.hotspot_clients = clients;
                self.hotspot_acl = acl;
                self.hotspot_qr = if row.0 {
                    crate::qr_text::qr_lines(&qr)
                } else {
                    Vec::new()
                };
                if self.hotspot.1 && !row.1 && !row.0 && !row.6.is_empty() {
                    self.toast(row.6.clone());
                }
                self.hotspot = row;
            }
            Ev::Cameras(r) => {
                self.loading = false;
                match r {
                    Ok(list) => self.cameras = list,
                    Err(e) => self.toast(e),
                }
            }
            Ev::Webcam(st, mic) => {
                self.webcam = st;
                self.mic = mic;
            }
            Ev::Qr(list) => {
                self.loading = false;
                self.qr = list;
            }
            Ev::ClipboardChanged => {
                if self.tab == Tab::Clipboard {
                    self.load_tab();
                }
            }
            Ev::Snapshot {
                name,
                peers,
                states,
            } => {
                let had_phone = self.phone().is_some();
                self.device_name = name;
                self.peers = peers;
                self.states = states;
                // Al aparecer el teléfono: sus notificaciones (panel) y la pestaña.
                if !had_phone && self.phone().is_some() {
                    self.load_notifications();
                    self.load_tab();
                }
            }
            Ev::Notifications(r) => {
                self.loading = false;
                match r {
                    Ok(mut list) => {
                        list.sort_by_key(|n| std::cmp::Reverse(n.5));
                        self.notifs = list;
                    }
                    Err(e) => self.toast(e),
                }
            }
            Ev::Threads(r) => {
                self.loading = false;
                match r {
                    Ok(list) => self.threads = list,
                    Err(e) => self.toast(e),
                }
            }
            Ev::Messages(thread, r) => match r {
                Ok(list) => {
                    if self
                        .conversation
                        .as_ref()
                        .is_some_and(|(t, _)| *t == thread)
                    {
                        self.conversation = Some((thread, list));
                    }
                }
                Err(e) => self.toast(e),
            },
            Ev::Calls(r) => {
                self.loading = false;
                match r {
                    Ok(list) => self.calls = list,
                    Err(e) => self.toast(e),
                }
            }
            Ev::Clipboard(r) => {
                self.loading = false;
                match r {
                    Ok(list) => self.clipboard = list,
                    Err(e) => self.toast(e),
                }
            }
            Ev::Done(Ok(text)) => {
                if !text.is_empty() {
                    self.toast(text);
                }
                self.refresh();
            }
            Ev::Done(Err(e)) => self.toast(e),
            Ev::Folders(f) => self.folders = f,
            Ev::PhoneFiles(path, r) => self.on_phone_files(path, r),
            Ev::FilesDone(r, reload) => {
                match r {
                    Ok(text) if !text.is_empty() => self.toast(text),
                    Ok(_) => {}
                    Err(e) => self.toast(e),
                }
                if reload {
                    self.load_phone_files(self.files.path.clone());
                }
            }
            Ev::FoldersDone(r) => {
                match r {
                    Ok(text) if !text.is_empty() => self.toast(text),
                    Ok(_) => {}
                    Err(e) => self.toast(e),
                }
                self.load_folders();
            }
        }
    }

    // --- Teclado ------------------------------------------------------------

    pub fn on_key(&mut self, key: KeyEvent) {
        if self.input.is_some() {
            self.on_input_key(key);
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        // En Llamadas y con una llamada en curso, las cifras son tonos DTMF.
        if self.tab == Tab::Calls
            && self.in_call()
            && let KeyCode::Char(c @ ('0'..='9' | '*' | '#')) = key.code
        {
            self.tones.push(c);
            let digit = c.to_string();
            self.command(String::new(), move |d, peer| async move {
                d.dtmf(&peer, &digit).await.map(|_| ())
            });
            return;
        }
        // Con una llamada, desde cualquier pestaña: H colgar/rechazar,
        // A contestar, M silenciar el micro (la barra de arriba lo recuerda).
        if let Some(phase) = self.phone_state().map(|st| st.2.0.clone())
            && !phase.is_empty()
            && phase != "idle"
        {
            match key.code {
                KeyCode::Char('H') => {
                    self.call_cmd(if phase == "ringing" {
                        "reject"
                    } else {
                        "hangup"
                    });
                    return;
                }
                KeyCode::Char('A') if phase == "ringing" => {
                    self.call_cmd("answer");
                    return;
                }
                KeyCode::Char('M') => {
                    let muted = self.phone_state().is_some_and(|st| st.2.3);
                    self.call_cmd(if muted { "unmute" } else { "mute" });
                    return;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Tab | KeyCode::Right if self.conversation.is_none() => self.switch(1),
            KeyCode::BackTab | KeyCode::Left if self.conversation.is_none() => self.switch(-1),
            KeyCode::Char(c @ '1'..='9') => {
                let i = c as usize - '1' as usize;
                self.go(Tab::ALL[i]);
            }
            KeyCode::Char('0') => self.go(Tab::Qr),
            KeyCode::Up | KeyCode::Char('k') => self.move_sel(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_sel(1),
            KeyCode::Char('r') => {
                self.refresh();
                self.load_tab();
            }
            // Globales del teléfono.
            KeyCode::Char('f') => {
                let ring = !self.phone_state().is_some_and(|st| st.6);
                self.command(
                    if ring {
                        t("gui.panel.find_started").to_string()
                    } else {
                        String::new()
                    },
                    move |d, peer| async move { d.find_phone(&peer, ring).await },
                );
            }
            KeyCode::Char('L') => self
                .command(t("gui.phone.locked").to_string(), |d, peer| async move {
                    d.lock_device(&peer).await
                }),
            KeyCode::Char('W') => {
                if let Some(peer) = self.phone().map(|p| p.0.clone()) {
                    let gui = std::env::current_exe()
                        .ok()
                        .and_then(|p| p.parent().map(|d| d.join("kushare-gui")))
                        .filter(|p| p.exists())
                        .unwrap_or_else(|| "kushare-gui".into());
                    self.toast = match std::process::Command::new(gui)
                        .args(["--phone-screen", &peer, "equilibrado"])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                    {
                        Ok(_) => Some((t("gui.phone_screen.opening").to_string(), Instant::now())),
                        Err(e) => Some((e.to_string(), Instant::now())),
                    };
                }
            }
            KeyCode::Char('Y') => {
                self.second_screen = !self.second_screen;
                let open = self.second_screen;
                self.command(
                    if open {
                        t("gui.phone.second_screen_started").to_string()
                    } else {
                        String::new()
                    },
                    move |d, peer| async move {
                        if open {
                            d.second_screen(&peer, "").await
                        } else {
                            d.second_screen_stop(&peer).await
                        }
                    },
                );
            }
            KeyCode::Char(' ') => self.media("play-pause"),
            KeyCode::Char('>') | KeyCode::Char('.') => self.media("next"),
            KeyCode::Char('<') | KeyCode::Char(',') => self.media("previous"),
            KeyCode::Esc => self.conversation = None,
            _ => self.on_tab_key(key),
        }
    }

    fn switch(&mut self, step: isize) {
        let tabs = self.tabs();
        let i = tabs.iter().position(|t| *t == self.tab).unwrap_or(0) as isize;
        let n = tabs.len() as isize;
        self.go(tabs[((i + step).rem_euclid(n)) as usize]);
    }

    fn go(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.conversation = None;
            self.load_tab();
        }
    }

    /// Lista de la pestaña abierta: (nombre, largo).
    fn current_list(&self) -> Option<(&'static str, usize)> {
        Some(match self.tab {
            Tab::Messages if self.conversation.is_none() => ("threads", self.threads.len()),
            Tab::Calls => ("calls", self.calls.len()),
            Tab::Notifications => ("notifs", self.notifs.len()),
            Tab::Clipboard => ("clipboard", self.clipboard.len()),
            Tab::Devices => ("devices", self.peers.len()),
            Tab::Camera => ("cameras", self.cameras.len()),
            Tab::Qr => ("qr", self.qr.len()),
            Tab::Plugins => ("plugins", self.plugin_rows().len()),
            Tab::Folders => ("folders", self.folder_rows().len()),
            Tab::Files => ("files", self.files.entries.len()),
            _ => return None,
        })
    }

    fn move_sel(&mut self, step: isize) {
        let Some((list, len)) = self.current_list() else {
            return;
        };
        if len == 0 {
            return;
        }
        let i = (self.sel(list) as isize + step).clamp(0, len as isize - 1) as usize;
        self.selected.insert(list, i);
    }

    fn media(&self, action: &'static str) {
        let player = self
            .phone_state()
            .and_then(|st| {
                st.3.iter()
                    .find(|p| p.5 == "playing")
                    .or_else(|| st.3.first())
            })
            .map(|p| p.0.clone())
            .unwrap_or_default();
        self.command(String::new(), move |d, peer| async move {
            d.media_command(&peer, &player, action).await
        });
    }

    fn on_tab_key(&mut self, key: KeyEvent) {
        let code = key.code;
        match self.tab {
            Tab::Folders => self.on_folders_key(code),
            Tab::Files => self.on_files_key(code),
            Tab::Plugins if code == KeyCode::Enter => {
                let Some(row) = self.plugin_rows().get(self.sel("plugins")).cloned() else {
                    return;
                };
                match row {
                    PluginRow::Plugin(id, enabled) => self.spawn(move |d| async move {
                        Ev::Done(
                            d.plugin_set_enabled(&id, !enabled)
                                .await
                                .map(|_| String::new())
                                .map_err(err_text),
                        )
                    }),
                    PluginRow::Button {
                        plugin,
                        card,
                        action,
                    } => self.spawn(move |d| async move {
                        Ev::Done(
                            d.plugin_action(&plugin, &card, &action)
                                .await
                                .map(|_| String::new())
                                .map_err(err_text),
                        )
                    }),
                }
            }
            Tab::Phone => match code {
                KeyCode::Char('n') => self.ringer("normal"),
                KeyCode::Char('v') => self.ringer("vibrate"),
                KeyCode::Char('s') => self.ringer("silent"),
                KeyCode::Char('a') => self.call_cmd("answer"),
                KeyCode::Char('h') => {
                    let ringing = self.phone_state().is_some_and(|st| st.2.0 == "ringing");
                    self.call_cmd(if ringing { "reject" } else { "hangup" });
                }
                KeyCode::Char('m') => {
                    let muted = self.phone_state().is_some_and(|st| st.2.3);
                    self.call_cmd(if muted { "unmute" } else { "mute" });
                }
                _ => {}
            },
            Tab::Messages => match code {
                KeyCode::Enter if self.conversation.is_none() => {
                    if let Some(th) = self.threads.get(self.sel("threads")) {
                        let id = th.0.clone();
                        self.open_thread(id);
                    }
                }
                KeyCode::Char('w') if self.conversation.is_some() => {
                    self.start_input(InputKind::Sms)
                }
                _ => {}
            },
            Tab::Calls => match code {
                KeyCode::Enter => {
                    if let Some(c) = self.calls.get(self.sel("calls")) {
                        self.dial(c.0.clone());
                    }
                }
                KeyCode::Char('d') => self.start_input(InputKind::Dial),
                _ => {}
            },
            Tab::Notifications => match code {
                KeyCode::Char('x') | KeyCode::Delete => {
                    if let Some(n) = self.notifs.get(self.sel("notifs")) {
                        let key = n.0.clone();
                        self.notifs.retain(|m| m.0 != key);
                        self.command(String::new(), move |d, peer| async move {
                            d.dismiss_phone_notification(&peer, &key).await
                        });
                    }
                }
                KeyCode::Char('X') => {
                    let keys: Vec<String> = self.notifs.drain(..).map(|n| n.0).collect();
                    self.command(
                        t("gui.notifs.dismissed_all").into(),
                        move |d, peer| async move {
                            for key in keys {
                                d.dismiss_phone_notification(&peer, &key).await?;
                            }
                            Ok(())
                        },
                    );
                }
                KeyCode::Enter => {
                    // Primera acción que no es responder.
                    if let Some(n) = self.notifs.get(self.sel("notifs"))
                        && let Some(action) = n.7.iter().find(|a| !a.2)
                    {
                        let (key, id) = (n.0.clone(), action.0.clone());
                        self.command(t("gui.notifs.done").into(), move |d, peer| async move {
                            d.phone_notification_action(&peer, &key, &id).await
                        });
                    }
                }
                KeyCode::Char('w') => {
                    if let Some(n) = self.notifs.get(self.sel("notifs"))
                        && let Some(action) = n.7.iter().find(|a| a.2)
                    {
                        let kind = InputKind::Reply(n.0.clone(), action.0.clone());
                        self.start_input(kind);
                    }
                }
                _ => {}
            },
            Tab::Clipboard => {
                if code == KeyCode::Enter
                    && let Some(c) = self.clipboard.get(self.sel("clipboard"))
                {
                    let text = c.0.clone();
                    self.spawn(move |d| async move {
                        Ev::Done(
                            d.clipboard_copy(&text)
                                .await
                                .map(|_| t("tui.copied").to_string())
                                .map_err(err_text),
                        )
                    });
                }
            }
            Tab::Devices => match code {
                KeyCode::Char('s') => self.spawn(|d| async move {
                    Ev::Done(d.scan(10).await.map(|_| String::new()).map_err(err_text))
                }),
                // Archivo a otro PC (el seleccionado) por el enlace.
                KeyCode::Char(k @ ('v' | 'V')) => {
                    match self.peers.get(self.sel("devices")).cloned() {
                        Some(p) if p.2 == "desktop" => {
                            self.toast(t("gui.screen.opening"));
                            let all = k == 'V';
                            self.spawn(
                                move |_| async move { Ev::Done(open_screen(&p.0, all).await) },
                            );
                        }
                        _ => self.toast(t("tui.not_a_pc")),
                    }
                }
                // Perfil de pantalla de ese PC (calidad → equilibrado → velocidad).
                KeyCode::Char('p') => match self.peers.get(self.sel("devices")).cloned() {
                    Some(p) if p.2 == "desktop" => {
                        use crate::screen_profiles::{PROFILES, load_profiles, save_profile};
                        let now = load_profiles()
                            .get(&p.0)
                            .cloned()
                            .unwrap_or_else(|| "equilibrado".into());
                        let i = PROFILES.iter().position(|x| *x == now).unwrap_or(1);
                        let next = PROFILES[(i + 1) % PROFILES.len()];
                        save_profile(&p.0, next);
                        let label = match next {
                            "calidad" => t("gui.screen.quality"),
                            "velocidad" => t("gui.screen.speed"),
                            _ => t("gui.screen.balanced"),
                        };
                        self.toast(tf("tui.screen_profile", &[("profile", &label)]));
                    }
                    _ => self.toast(t("tui.not_a_pc")),
                },
                // La ventana abierta de ese PC pasa a su siguiente pantalla.
                KeyCode::Char('o') => match self.peers.get(self.sel("devices")).cloned() {
                    Some(p) if p.2 == "desktop" => self.spawn(move |d| async move {
                        Ev::Done(
                            d.screen_switch(&p.0, "next")
                                .await
                                .map(|_| String::new())
                                .map_err(err_text),
                        )
                    }),
                    _ => self.toast(t("tui.not_a_pc")),
                },
                KeyCode::Char('e') => match self.peers.get(self.sel("devices")).cloned() {
                    Some(p) if p.2 == "desktop" => {
                        self.start_input(InputKind::SendPathPc(p.0, p.1))
                    }
                    _ => self.toast(t("tui.not_a_pc")),
                },
                // «Compartir internet».
                KeyCode::Char('i') => {
                    let on = !(self.hotspot.0 || self.hotspot.1);
                    if on {
                        self.hotspot.1 = true;
                        self.toast(t("gui.hotspot.starting"));
                    }
                    self.spawn(move |d| async move {
                        let r = if on {
                            d.hotspot_start().await
                        } else {
                            d.hotspot_stop().await
                        };
                        Ev::Done(r.map(|_| String::new()).map_err(err_text))
                    });
                }
                KeyCode::Char('N') if !self.hotspot.0 => self.start_input(InputKind::HotspotSsid),
                KeyCode::Char('P') if !self.hotspot.0 => {
                    self.start_input(InputKind::HotspotPassword)
                }
                KeyCode::Char('G') if !self.hotspot.0 => {
                    let ssid = self.hotspot.2.clone();
                    self.spawn(move |d| async move {
                        let r = async {
                            let pass = d.hotspot_random_password().await?;
                            d.hotspot_set_config(&ssid, &pass).await
                        }
                        .await;
                        Ev::Done(
                            r.map(|_| t("gui.hotspot.saved").to_string())
                                .map_err(err_text),
                        )
                    });
                }
                KeyCode::Char('A') if !self.hotspot.0 && !self.hotspot.7.is_empty() => {
                    self.hotspot.1 = true;
                    self.toast(t("gui.hotspot.switching"));
                    self.spawn(|d| async move {
                        Ev::Done(
                            d.hotspot_switch_antenna()
                                .await
                                .map(|_| String::new())
                                .map_err(err_text),
                        )
                    });
                }
                // Internet por cable USB.
                KeyCode::Char('u') => {
                    let on = !(self.usb.0 || self.usb.1);
                    if on {
                        self.usb.1 = true;
                        self.toast(t("gui.hotspot.usb_wait"));
                        self.command(String::new(), |d, peer| async move {
                            d.usbnet_start(&peer).await
                        });
                    } else {
                        self.spawn(|d| async move {
                            Ev::Done(
                                d.usbnet_stop()
                                    .await
                                    .map(|_| String::new())
                                    .map_err(err_text),
                            )
                        });
                    }
                }
                KeyCode::Char('E') => self
                    .command(t("gui.hotspot.sent").into(), |d, peer| async move {
                        d.hotspot_send(&peer).await
                    }),
                // Filtro por MAC: modo siguiente (sin filtro → negra → blanca).
                KeyCode::Char('F') => {
                    let next = match self.hotspot_acl.0.as_str() {
                        "deny" => "allow",
                        "allow" => "off",
                        _ => "deny",
                    };
                    // Al momento: otra F antes de recargar sigue el ciclo.
                    self.hotspot_acl.0 = next.to_string();
                    self.spawn(move |d| async move {
                        Ev::Done(
                            d.hotspot_set_filter(next)
                                .await
                                .map(|_| t("gui.hotspot.filter_set").to_string())
                                .map_err(err_text),
                        )
                    });
                }
                KeyCode::Char('B') => self.start_input(InputKind::HotspotBlock),
                KeyCode::Char('K') => self.start_input(InputKind::HotspotAllow),
                KeyCode::Char('X') => self.start_input(InputKind::HotspotUnlist),
                _ => {}
            },
            Tab::Send => match code {
                KeyCode::Char('e') => self.start_input(InputKind::SendPath),
                KeyCode::Enter => self.send_file(),
                _ => {}
            },
            Tab::Camera => {
                match code {
                    KeyCode::Char('p') if self.webcam.1.is_empty() => {
                        self.backend = match self.backend {
                            "auto" => "v4l2",
                            "v4l2" => "pipewire",
                            _ => "auto",
                        };
                    }
                    KeyCode::Char('d') if self.mic.1.is_empty() => {
                        self.mic_default = !self.mic_default
                    }
                    KeyCode::Char('m') => {
                        if self.mic.1.is_empty() {
                            let Some(peer) = self.phone().map(|p| p.0.clone()) else {
                                return;
                            };
                            let default = self.mic_default;
                            self.spawn(move |d| async move {
                                Ev::Done(
                                    d.mic_start(&peer, default)
                                        .await
                                        .map(|codec| {
                                            tf("gui.camera.mic_started", &[("codec", &codec)])
                                        })
                                        .map_err(err_text),
                                )
                            });
                        } else {
                            self.spawn(|d| async move {
                                Ev::Done(
                                    d.mic_stop()
                                        .await
                                        .map(|_| t("gui.camera.mic_stopped").to_string())
                                        .map_err(err_text),
                                )
                            });
                        }
                        return;
                    }
                    _ => {}
                }
                if code == KeyCode::Enter {
                    if self.webcam.1.is_empty() {
                        let camera = self
                            .cameras
                            .get(self.sel("cameras"))
                            .map(|c| c.0.clone())
                            .unwrap_or_default();
                        let Some(peer) = self.phone().map(|p| p.0.clone()) else {
                            return;
                        };
                        let backend = self.backend;
                        self.spawn(move |d| async move {
                            Ev::Done(
                                d.webcam_start(&peer, &camera, backend)
                                    .await
                                    .map(|dev| tf("gui.camera.started", &[("device", &dev)]))
                                    .map_err(err_text),
                            )
                        });
                    } else {
                        self.spawn(|d| async move {
                            Ev::Done(
                                d.webcam_stop()
                                    .await
                                    .map(|_| t("gui.camera.stopped").to_string())
                                    .map_err(err_text),
                            )
                        });
                    }
                }
            }
            Tab::Qr => {
                let i = self.sel("qr") as u32;
                match code {
                    KeyCode::Char('s') => self
                        .command(t("gui.camera.scan_opened").into(), |d, peer| async move {
                            d.qr_scan(&peer).await
                        }),
                    KeyCode::Enter if self.qr.get(i as usize).is_some_and(|q| q.3 == "url") => {
                        self.spawn(move |d| async move {
                            Ev::Done(d.qr_open(i).await.map(|_| String::new()).map_err(err_text))
                        });
                    }
                    KeyCode::Enter | KeyCode::Char('c') if !self.qr.is_empty() => {
                        self.spawn(move |d| async move {
                            Ev::Done(
                                d.qr_copy(i)
                                    .await
                                    .map(|_| t("tui.copied").to_string())
                                    .map_err(err_text),
                            )
                        });
                    }
                    KeyCode::Char('g') if !self.qr.is_empty() => {
                        self.spawn(move |d| async move {
                            Ev::Done(
                                d.qr_save(i)
                                    .await
                                    .map(|p| tf("gui.camera.qr_saved", &[("path", &p)]))
                                    .map_err(err_text),
                            )
                        });
                    }
                    KeyCode::Char('x') if !self.qr.is_empty() => {
                        self.qr.remove(i as usize);
                        self.spawn(move |d| async move {
                            Ev::Done(
                                d.qr_forget(i as i32)
                                    .await
                                    .map(|_| String::new())
                                    .map_err(err_text),
                            )
                        });
                    }
                    _ => {}
                }
            }
            Tab::Home | Tab::Plugins => {}
        }
    }

    fn ringer(&self, mode: &'static str) {
        self.command(String::new(), move |d, peer| async move {
            d.set_ringer(&peer, mode).await
        });
    }

    fn call_cmd(&self, action: &'static str) {
        self.command(String::new(), move |d, peer| async move {
            d.call_command(&peer, action).await
        });
    }

    fn dial(&self, number: String) {
        let msg = tf("gui.calls.calling", &[("number", &number)]);
        self.command(
            msg,
            move |d, peer| async move { d.dial(&peer, &number).await },
        );
    }

    fn send_file(&mut self) {
        let Some(path) = self.send_path.clone() else {
            self.start_input(InputKind::SendPath);
            return;
        };
        let Some(bt) = self.phone().map(|p| p.7.clone()).filter(|a| !a.is_empty()) else {
            self.toast(t("tui.no_phone"));
            return;
        };
        let label = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = self.phone().map(|p| p.1.clone()).unwrap_or_default();
        let msg = tf("gui.toast.sending", &[("file", &label), ("name", &name)]);
        self.spawn(move |d| async move {
            Ev::Done(
                d.send_file_bt(&path.to_string_lossy(), &bt)
                    .await
                    .map(|_| msg)
                    .map_err(err_text),
            )
        });
    }

    // --- Línea de entrada ---------------------------------------------------

    pub fn start_input(&mut self, kind: InputKind) {
        let text = match &kind {
            InputKind::HotspotSsid => self.hotspot.2.clone(),
            InputKind::HotspotPassword => self.hotspot.3.clone(),
            InputKind::SendPath => self
                .send_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            _ => String::new(),
        };
        self.input = Some(Input { kind, text });
    }

    fn on_input_key(&mut self, key: KeyEvent) {
        let Some(input) = self.input.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Esc => self.input = None,
            KeyCode::Backspace => {
                input.text.pop();
            }
            KeyCode::Char(c) => input.text.push(c),
            KeyCode::Enter => {
                let Input { kind, text } = self.input.take().expect("hay entrada");
                let text = text.trim().to_string();
                if text.is_empty() {
                    return;
                }
                self.submit(kind, text);
            }
            _ => {}
        }
    }

    /// Lo que se ve numerado en «Compartir internet»: los conectados y
    /// luego los de la lista del filtro que no lo están. (MAC, nombre).
    pub fn hotspot_items(&self) -> Vec<(String, String)> {
        let mut items: Vec<(String, String)> = self
            .hotspot_clients
            .iter()
            .map(|c| (c.0.clone(), c.2.clone()))
            .collect();
        let list = match self.hotspot_acl.0.as_str() {
            "deny" => &self.hotspot_acl.1,
            "allow" => &self.hotspot_acl.2,
            _ => return items,
        };
        for (mac, label) in list {
            if !items.iter().any(|i| &i.0 == mac) {
                items.push((mac.clone(), label.clone()));
            }
        }
        items
    }

    fn submit(&mut self, kind: InputKind, text: String) {
        match kind {
            InputKind::Dial => self.dial(text),
            InputKind::HotspotBlock | InputKind::HotspotAllow | InputKind::HotspotUnlist => {
                // Un número de la lista o una MAC.
                let mac = match text.trim().parse::<usize>() {
                    Ok(n) if n >= 1 => match self.hotspot_items().get(n - 1) {
                        Some(item) => item.0.clone(),
                        None => return self.toast(t("tui.hotspot_no_item")),
                    },
                    _ => text.trim().to_string(),
                };
                self.spawn(move |d| async move {
                    let r = match kind {
                        InputKind::HotspotBlock => d
                            .hotspot_block(&mac, "")
                            .await
                            .map(|_| t("gui.hotspot.blocked")),
                        InputKind::HotspotAllow => d
                            .hotspot_allow(&mac, "")
                            .await
                            .map(|_| t("gui.hotspot.allowed")),
                        _ => d
                            .hotspot_unlist(&mac)
                            .await
                            .map(|_| t("gui.hotspot.unlisted")),
                    };
                    Ev::Done(r.map(str::to_string).map_err(err_text))
                });
            }
            InputKind::HotspotSsid | InputKind::HotspotPassword => {
                let (ssid, pass) = if kind == InputKind::HotspotSsid {
                    (text, self.hotspot.3.clone())
                } else {
                    (self.hotspot.2.clone(), text)
                };
                self.spawn(move |d| async move {
                    Ev::Done(
                        d.hotspot_set_config(&ssid, &pass)
                            .await
                            .map(|_| t("gui.hotspot.saved").to_string())
                            .map_err(err_text),
                    )
                });
            }
            InputKind::Sms => {
                let Some(address) = self
                    .conversation
                    .as_ref()
                    .and_then(|(id, _)| self.threads.iter().find(|th| th.0 == *id))
                    .map(|th| th.1.clone())
                else {
                    return;
                };
                self.command(t("tui.sent").into(), move |d, peer| async move {
                    d.send_sms(&peer, &address, &text).await
                });
            }
            InputKind::Reply(key, action) => {
                self.command(t("gui.notifs.replied").into(), move |d, peer| async move {
                    d.phone_notification_reply(&peer, &key, &action, &text)
                        .await
                });
            }
            InputKind::SharePath(rw) => self.submit_share(&text, rw),
            InputKind::PhoneUpload => self.submit_phone_upload(&text),
            InputKind::PhoneMkdir => self.submit_phone_mkdir(&text),
            InputKind::NewSync(peer, _) => self.submit_sync(peer, &text),
            InputKind::SendPathPc(peer, name) => {
                let path = PathBuf::from(shellexpand_home(&text));
                let Ok(path) = std::path::absolute(&path) else {
                    return;
                };
                if !path.is_file() {
                    self.toast(tf("tui.not_a_file", &[("path", &text)]));
                    return;
                }
                let label = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.toast(tf(
                    "gui.toast.sending",
                    &[("file", &label), ("name", &name)],
                ));
                let paths = vec![path.to_string_lossy().into_owned()];
                self.spawn(move |d| async move {
                    Ev::Done(
                        d.send_files(&peer, paths)
                            .await
                            .map(|_| String::new())
                            .map_err(err_text),
                    )
                });
            }
            InputKind::SendPath => {
                let path = PathBuf::from(shellexpand_home(&text));
                if path.is_file() {
                    self.send_path = Some(path);
                    self.send_file();
                } else {
                    self.toast(tf("tui.not_a_file", &[("path", &text)]));
                }
            }
        }
    }
}

/// `~/archivo` → `$HOME/archivo`.
pub fn shellexpand_home(path: &str) -> String {
    match (path.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => path.to_string(),
    }
}

/// `kushare screen` (visor VNC del otro PC); vuelve al cerrarse el visor.
async fn open_screen(peer: &str, all: bool) -> Result<String, String> {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("kushare")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| "kushare".into());
    let mut cmd = tokio::process::Command::new(exe);
    cmd.arg("screen").arg(peer);
    if all {
        cmd.args(["--output", "all"]);
    }
    let out = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::new())
    } else {
        Err(String::from_utf8_lossy(&out.stderr)
            .trim()
            .trim_start_matches("Error: ")
            .to_string())
    }
}

pub fn err_text(err: zbus::Error) -> String {
    match err {
        zbus::Error::MethodError(_, Some(msg), _) => msg,
        other => other.to_string(),
    }
}

/// Conecta con el daemon (reintentando) y reenvía sus señales.
pub async fn daemon_events(tx: mpsc::UnboundedSender<Ev>) {
    loop {
        let Ok(daemon) = kushare_dbus::connect().await else {
            let _ = tx.send(Ev::Disconnected);
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue;
        };
        let (
            Ok(mut peers),
            Ok(mut state),
            Ok(mut sms),
            Ok(mut notifs),
            Ok(mut clip),
            Ok(mut qr),
            Ok(mut hotspot),
            Ok(mut usbnet),
            Ok(mut plugins),
            Ok(mut owner),
        ) = (
            daemon.receive_peers_changed().await,
            daemon.receive_peer_state_changed().await,
            daemon.receive_sms_changed().await,
            daemon.receive_phone_notifications_changed().await,
            daemon.receive_clipboard_changed().await,
            daemon.receive_qr_changed().await,
            daemon.receive_hotspot_changed().await,
            daemon.receive_usbnet_changed().await,
            daemon.receive_plugins_changed().await,
            daemon.inner().receive_owner_changed().await,
        )
        else {
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue;
        };
        // ¿Corre de verdad? (el proxy existe aunque el daemon no esté).
        if daemon.device_id().await.is_err() {
            let _ = tx.send(Ev::Disconnected);
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue;
        }
        if tx.send(Ev::Connected(daemon.clone())).is_err() {
            return;
        }
        // Respaldo por si se pierde alguna señal.
        let mut every = tokio::time::interval(Duration::from_secs(10));
        loop {
            let ev = tokio::select! {
                Some(_) = peers.next() => Ev::Changed,
                Some(_) = state.next() => Ev::Changed,
                _ = every.tick() => Ev::Changed,
                Some(sig) = sms.next() => match sig.args() {
                    Ok(a) => Ev::SmsChanged(a.thread_id),
                    Err(_) => continue,
                },
                Some(_) = notifs.next() => Ev::NotificationsChanged,
                Some(_) = clip.next() => Ev::ClipboardChanged,
                Some(_) = qr.next() => Ev::QrChanged,
                Some(_) = hotspot.next() => Ev::HotspotChanged,
                Some(_) = usbnet.next() => Ev::HotspotChanged,
                Some(_) = plugins.next() => Ev::PluginsChanged,
                Some(new_owner) = owner.next() => {
                    if new_owner.is_none() {
                        break;
                    }
                    continue;
                }
                else => break,
            };
            if tx.send(ev).is_err() {
                return;
            }
        }
        let _ = tx.send(Ev::Disconnected);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
