//! Ventana con la pantalla del teléfono (`kushare-gui --phone-screen <id>
//! [perfil]`), como scrcpy: el daemon pasa el vídeo H.264 por su socket
//! local, `gst-launch-1.0` lo decodifica a RGBA y la ventana lo muestra. Los
//! clics, la rueda y el teclado vuelven al teléfono (necesita el servicio de
//! accesibilidad de kushare activado allí).
//!
//! Ratón: clic = tocar, mantener = pulsación larga, arrastrar = deslizar,
//! clic derecho = atrás, rueda = desplazar. Teclado: escribe en el campo con
//! el foco; Esc = atrás.

use super::*;
use iced::keyboard::{Key, key::Named};
use iced::widget::{button, column, container, image, mouse_area, responsive, row, text};
use iced::{Length, Point, Size};
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
// Sin sockets Unix (Windows): el visor aún no está disponible; el tipo solo
// sirve para que compile.
#[cfg(not(unix))]
type UnixStream = std::net::TcpStream;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, OnceLock};

const PROFILES: [&str; 3] = ["calidad", "equilibrado", "velocidad"];

/// Lo que llega del hilo del vídeo.
#[derive(Debug, Clone)]
pub enum VideoEvent {
    Frame(image::Handle, u32, u32),
    Ended(String),
}

/// Canal único hilo(s) del vídeo → ventana (sobrevive a los cambios de perfil).
static SENDER: OnceLock<std_mpsc::Sender<VideoEvent>> = OnceLock::new();
static RECEIVER: Mutex<Option<std_mpsc::Receiver<VideoEvent>>> = Mutex::new(None);

pub fn run(peer: String, profile: String) -> iced::Result {
    let config = GuiConfig::load();
    let colors = crate::window_colors(&config);
    let (tx, rx) = std_mpsc::channel();
    let _ = SENDER.set(tx);
    *RECEIVER.lock().expect("mutex envenenado") = Some(rx);
    let profile = if PROFILES.contains(&profile.as_str()) {
        profile
    } else {
        "equilibrado".into()
    };
    iced::application(
        move || {
            let mut v = Viewer {
                peer: peer.clone(),
                profile: profile.clone(),
                colors,
                frame: None,
                status: t("gui.phone_screen.connecting").into(),
                input: Arc::new(Mutex::new(None)),
                pointer: Point::ORIGIN,
                area: Size::ZERO,
                pressed: None,
                stop: None,
            };
            v.connect();
            v
        },
        Viewer::update,
        Viewer::view,
    )
    .title(|v: &Viewer| tf("gui.phone_screen.title", &[("device", &v.peer)]))
    .theme(|v: &Viewer| Some(style::iced_theme(v.colors)))
    .subscription(|_| {
        Subscription::batch([
            Subscription::run(video_events).map(ViewerMsg::Video),
            iced::keyboard::listen().filter_map(|event| match event {
                iced::keyboard::Event::KeyPressed { key, text, .. } => match key.as_ref() {
                    Key::Named(Named::Escape) => Some(ViewerMsg::Key("back".into())),
                    Key::Named(Named::Enter) => Some(ViewerMsg::Key("enter".into())),
                    Key::Named(Named::Backspace) => Some(ViewerMsg::Key("backspace".into())),
                    Key::Named(Named::Delete) => Some(ViewerMsg::Key("delete".into())),
                    Key::Named(Named::Home) => Some(ViewerMsg::Key("home-screen".into())),
                    _ => text
                        .filter(|s| !s.chars().any(char::is_control))
                        .map(|s| ViewerMsg::Text(s.to_string())),
                },
                _ => None,
            }),
        ])
    })
    .window(iced::window::Settings {
        size: Size::new(460.0, 900.0),
        min_size: Some(Size::new(240.0, 320.0)),
        // app_id de Wayland (solo existe en Linux).
        #[cfg(target_os = "linux")]
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: "org.kushare.phone-screen".into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .run()
}

/// Stream de eventos del hilo del vídeo (para la suscripción).
fn video_events() -> impl iced::futures::Stream<Item = VideoEvent> {
    iced::stream::channel(4, async move |mut output| {
        let rx = RECEIVER.lock().expect("mutex envenenado").take();
        let Some(rx) = rx else { return };
        let (tx, mut arx) = tokio::sync::mpsc::channel(2);
        std::thread::spawn(move || {
            while let Ok(ev) = rx.recv() {
                if tx.blocking_send(ev).is_err() {
                    break;
                }
            }
        });
        use iced::futures::SinkExt;
        while let Some(ev) = arx.recv().await {
            if output.send(ev).await.is_err() {
                break;
            }
        }
    })
}

struct Viewer {
    peer: String,
    profile: String,
    colors: Colors,
    frame: Option<(image::Handle, u32, u32)>,
    status: String,
    /// Mitad de escritura del socket (para mandar toques y teclas).
    input: Arc<Mutex<Option<UnixStream>>>,
    /// Último punto del ratón, relativo a la zona del vídeo.
    pointer: Point,
    area: Size,
    /// Dónde y cuándo se pulsó, y si ya se está arrastrando.
    pressed: Option<(Point, std::time::Instant, bool)>,
    /// Para cortar el hilo del vídeo al cambiar de perfil.
    stop: Option<Arc<std::sync::atomic::AtomicBool>>,
}

#[derive(Debug, Clone)]
enum ViewerMsg {
    Video(VideoEvent),
    Move(Point, Size),
    Press,
    Release,
    Back,
    Scroll(iced::mouse::ScrollDelta),
    Key(String),
    Text(String),
    Profile(&'static str),
}

impl Viewer {
    /// Conecta con el daemon y arranca el hilo que recibe y decodifica.
    fn connect(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(sock) = self.input.lock().expect("mutex envenenado").take() {
            let _ = sock.shutdown(std::net::Shutdown::Both);
        }
        let Some(tx) = SENDER.get().cloned() else {
            return;
        };
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.stop = Some(stop.clone());
        let (peer, profile, input) = (self.peer.clone(), self.profile.clone(), self.input.clone());
        std::thread::spawn(move || {
            let reason = match video_thread(&peer, &profile, &input, &tx, &stop) {
                Ok(reason) => reason,
                Err(e) => e.to_string(),
            };
            if !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = tx.send(VideoEvent::Ended(reason));
            }
        });
    }

    fn send(&self, value: serde_json::Value) {
        if let Some(sock) = self.input.lock().expect("mutex envenenado").as_mut() {
            let _ = sock.write_all(format!("{value}\n").as_bytes());
        }
    }

    /// Punto de la ventana → 0..1 del vídeo (con las bandas del ajuste).
    fn normalized(&self, p: Point) -> Option<(f32, f32)> {
        let (_, w, h) = self.frame.as_ref()?;
        let (w, h) = (*w as f32, *h as f32);
        let scale = (self.area.width / w).min(self.area.height / h);
        let (dw, dh) = (w * scale, h * scale);
        let (ox, oy) = ((self.area.width - dw) / 2.0, (self.area.height - dh) / 2.0);
        let x = (p.x - ox) / dw;
        let y = (p.y - oy) / dh;
        ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some((x, y))
    }

    fn touch(&self, action: &str, p: Point) {
        if let Some((x, y)) = self.normalized(p) {
            self.send(serde_json::json!({"touch": {"action": action, "x": x, "y": y}}));
        }
    }

    fn update(&mut self, msg: ViewerMsg) -> Task<ViewerMsg> {
        match msg {
            ViewerMsg::Video(VideoEvent::Frame(handle, w, h)) => {
                self.frame = Some((handle, w, h));
                self.status.clear();
            }
            ViewerMsg::Video(VideoEvent::Ended(reason)) => {
                self.status = if reason.is_empty() {
                    t("gui.phone_screen.ended").into()
                } else {
                    reason
                };
            }
            ViewerMsg::Move(p, size) => {
                self.area = size;
                self.pointer = p;
                if let Some((start, _, dragging)) = self.pressed.as_mut() {
                    let far = (p.x - start.x).hypot(p.y - start.y) > 6.0;
                    if !*dragging && far {
                        *dragging = true;
                        let start = *start;
                        self.touch("down", start);
                    }
                    if self.pressed.is_some_and(|(_, _, d)| d) {
                        self.touch("move", p);
                    }
                }
            }
            ViewerMsg::Press => {
                self.pressed = Some((self.pointer, std::time::Instant::now(), false))
            }
            ViewerMsg::Release => {
                if let Some((start, at, dragging)) = self.pressed.take() {
                    if dragging {
                        self.touch("up", self.pointer);
                    } else if at.elapsed() > std::time::Duration::from_millis(500) {
                        self.touch("long-press", start);
                    } else {
                        self.touch("tap", start);
                    }
                }
            }
            ViewerMsg::Back => self.send(serde_json::json!({"key": {"key": "back"}})),
            ViewerMsg::Scroll(delta) => {
                let (dx, dy) = match delta {
                    iced::mouse::ScrollDelta::Lines { x, y } => (x * 0.12, y * 0.12),
                    iced::mouse::ScrollDelta::Pixels { x, y } => (x / 800.0, y / 800.0),
                };
                if let Some((x, y)) = self.normalized(self.pointer) {
                    // Rueda hacia abajo = el contenido sube (deslizar hacia arriba).
                    self.send(serde_json::json!({"touch": {"action": "scroll", "x": x, "y": y, "dx": dx, "dy": dy}}));
                }
            }
            ViewerMsg::Key(key) => self.send(serde_json::json!({"key": {"key": key}})),
            ViewerMsg::Text(text) => self.send(serde_json::json!({"key": {"text": text}})),
            ViewerMsg::Profile(p) => {
                if p != self.profile {
                    self.profile = p.into();
                    self.status = t("gui.phone_screen.connecting").into();
                    self.connect();
                }
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, ViewerMsg> {
        let c = self.colors;
        let nav = |label: String, key: &'static str| {
            button(text(label).size(13))
                .padding([6, 12])
                .style(style::button(c, ButtonKind::Tonal))
                .on_press(ViewerMsg::Key(key.into()))
        };
        let mut profiles = row![].spacing(2);
        for (i, p) in PROFILES.iter().enumerate() {
            let label = match *p {
                "calidad" => t("gui.screen.quality"),
                "velocidad" => t("gui.screen.speed"),
                _ => t("gui.screen.balanced"),
            };
            let selected = self.profile == *p;
            profiles = profiles.push(
                button(text(label).size(12).color(if selected {
                    c.on_primary
                } else {
                    c.on_surface
                }))
                .padding([5, 10])
                .style(style::button(
                    c,
                    ButtonKind::Segment {
                        selected,
                        first: i == 0,
                        last: i == PROFILES.len() - 1,
                    },
                ))
                .on_press(ViewerMsg::Profile(p)),
            );
        }
        let toolbar = row![
            nav(t("gui.phone_screen.back").into(), "back"),
            nav(t("gui.phone_screen.home").into(), "home-screen"),
            nav(t("gui.phone_screen.recents").into(), "recents"),
            nav(t("gui.phone_screen.lock").into(), "lock-screen"),
            iced::widget::Space::new().width(Length::Fill),
            profiles,
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center)
        .padding(8);
        let area = responsive(move |size| {
            mouse_area(video_view(&self.frame, &self.status, c))
                .on_move(move |p| ViewerMsg::Move(p, size))
                .on_press(ViewerMsg::Press)
                .on_release(ViewerMsg::Release)
                .on_right_press(ViewerMsg::Back)
                .on_scroll(ViewerMsg::Scroll)
                .into()
        });
        let mut body = column![toolbar, area].spacing(0);
        if self.frame.is_some() && !self.status.is_empty() {
            body = body.push(container(text(self.status.clone()).size(13)).padding(8));
        }
        container(body)
            .style(move |_| container::Style::default().background(c.surface))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn video_view<'a>(
    frame: &Option<(image::Handle, u32, u32)>,
    status: &str,
    c: style::Colors,
) -> Element<'a, ViewerMsg> {
    match frame {
        Some((handle, _, _)) => image(handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(iced::ContentFit::Contain)
            .into(),
        None => container(
            text(status.to_string())
                .size(15)
                .color(c.on_surface_variant),
        )
        .center(Length::Fill)
        .into(),
    }
}

/// Decodificador disponible (software primero: menos latencia de arranque).
fn decoder() -> &'static str {
    for (element, pipeline) in [
        ("avdec_h264", "avdec_h264 max-threads=2"),
        ("openh264dec", "openh264dec"),
        ("vah264dec", "vah264dec"),
        ("nvh264dec", "nvh264dec"),
    ] {
        let ok = std::process::Command::new("gst-inspect-1.0")
            .arg(element)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return pipeline;
        }
    }
    "decodebin"
}

/// `gst-launch-1.0`: H.264 por la entrada, RGBA del tamaño dado por la salida.
fn spawn_decoder(dec: &str) -> std::io::Result<std::process::Child> {
    let pipeline = format!(
        "fdsrc fd=0 ! h264parse ! {dec} ! \
         videoconvert ! video/x-raw,format=RGBA ! fdsink fd=1 sync=false"
    );
    let mut cmd = std::process::Command::new("gst-launch-1.0");
    cmd.arg("-q")
        .args(pipeline.split_whitespace())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit());
    // Que muera con la ventana.
    // SAFETY: prctl es seguro entre fork y exec.
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    cmd.spawn()
}

/// Recibe del daemon, decodifica y manda los fotogramas a la ventana.
/// Devuelve por qué terminó.
#[cfg_attr(not(unix), allow(unreachable_code, unused_variables))]
fn video_thread(
    peer: &str,
    profile: &str,
    input: &Arc<Mutex<Option<UnixStream>>>,
    tx: &std_mpsc::Sender<VideoEvent>,
    stop: &Arc<std::sync::atomic::AtomicBool>,
) -> anyhow::Result<String> {
    let path = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("kushare")
        .join("phone-screen.sock");
    #[cfg(unix)]
    let mut sock = UnixStream::connect(&path)
        .map_err(|e| anyhow::anyhow!("{}: {e}", t("gui.phone_screen.no_daemon")))?;
    #[cfg(not(unix))]
    let mut sock: UnixStream = {
        let _ = (path, peer, profile, input, tx, stop);
        anyhow::bail!("{}", t("gui.phone_screen.no_daemon"));
    };
    let request = serde_json::json!({"peer": peer, "profile": profile});
    sock.write_all(format!("{request}\n").as_bytes())?;
    *input.lock().expect("mutex envenenado") = Some(sock.try_clone()?);
    let mut reader = BufReader::new(sock);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if let Some(err) = line.trim_end().strip_prefix("ERR ") {
        anyhow::bail!("{err}");
    }
    if line.trim_end() != "OK" {
        anyhow::bail!("respuesta inesperada del daemon");
    }
    let dec = decoder();
    // Decodificador actual: (proceso, ancho, alto).
    let mut current: Option<(std::process::Child, u32, u32)> = None;
    loop {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(String::new());
        }
        let mut head = [0u8; 5];
        reader.read_exact(&mut head)?;
        let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        let mut data = vec![0u8; len];
        reader.read_exact(&mut data)?;
        if head[0] == 1 {
            return Ok(String::from_utf8_lossy(&data).into_owned());
        }
        if data.len() < 9 {
            continue;
        }
        let w = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        let h = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
        let key = data[8] != 0;
        let h264 = &data[9..];
        // Para diagnosticar: KUSHARE_PHONE_SCREEN_DUMP=<archivo> guarda el H.264.
        if let Some(path) = std::env::var_os("KUSHARE_PHONE_SCREEN_DUMP") {
            use std::io::Write as _;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = f.write_all(h264);
            }
        }
        // Tamaño nuevo (giro del teléfono): decodificador nuevo desde un clave.
        if current
            .as_ref()
            .is_none_or(|(_, cw, ch)| (*cw, *ch) != (w, h))
        {
            if !key {
                continue;
            }
            if let Some((mut old, _, _)) = current.take() {
                let _ = old.kill();
            }
            let mut child = spawn_decoder(dec)?;
            let mut out = child.stdout.take().expect("salida del decodificador");
            let tx = tx.clone();
            let frame_len = (w * h * 4) as usize;
            std::thread::spawn(move || {
                loop {
                    let mut buf = vec![0u8; frame_len];
                    if out.read_exact(&mut buf).is_err() {
                        break;
                    }
                    if tx
                        .send(VideoEvent::Frame(image::Handle::from_rgba(w, h, buf), w, h))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            current = Some((child, w, h));
        }
        if let Some((child, _, _)) = current.as_mut()
            && let Some(stdin) = child.stdin.as_mut()
            && stdin.write_all(h264).and_then(|_| stdin.flush()).is_err()
        {
            current = None;
        }
    }
}
