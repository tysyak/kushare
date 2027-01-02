//! El teléfono como segunda pantalla del PC.
//!
//! El teléfono pide el vídeo (`ScreenVideoStart` modo «second») con su
//! tamaño; aquí se crea un monitor virtual de ese tamaño (o se refleja uno
//! real), se captura, se codifica a H.264 con `gst-launch-1.0` y se manda en
//! `ScreenVideo` por el enlace de datos Wi-Fi. Los toques vuelven como ratón
//! absoluto (`PointerInput.absolute`) sobre ese monitor.
//!
//! | Escritorio | Monitor | Captura | Ratón |
//! |---|---|---|---|
//! | Hyprland | `hyprctl output create headless` | wlr-screencopy | wlr-virtual-pointer |
//! | sway | `swaymsg create_output` | wlr-screencopy | wlr-virtual-pointer |
//! | GNOME, KDE Plasma 6 | portal ScreenCast «virtual» (GNOME: Mutter `RecordVirtual` de respaldo) | PipeWire | portal RemoteDesktop |
//! | niri y otros | espejo de una pantalla real | wlr-screencopy | wlr-virtual-pointer |

// La captura y el monitor virtual solo existen en Linux por ahora.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

#[cfg(target_os = "linux")]
mod desktop;
#[cfg(target_os = "linux")]
mod gnome;
#[cfg(target_os = "linux")]
mod h264;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
mod wlr;

#[cfg(target_os = "linux")]
pub use h264::AccessUnits;

use kushare_link::LinkManager;
use kushare_link::pb::{self, feature::Kind as F};
#[cfg(target_os = "linux")]
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

pub const MODE: &str = "second";

/// Trozos sin confirmar como mucho (más = el teléfono va atrasado).
const MAX_IN_FLIGHT: u32 = 3;

/// Lo que pidió el teléfono.
#[derive(Debug, Clone)]
pub struct Request {
    pub width: u32,
    pub height: u32,
    pub max_size: u32,
    pub bitrate: u32,
    pub fps: u32,
    pub output: String,
}

/// Tamaño del monitor virtual: el del teléfono con el lado largo ≤ `max`,
/// en múltiplos de 8, y la escala para que el texto no salga diminuto
/// (como mucho ~1280 píxeles lógicos de ancho).
pub fn virtual_size(width: u32, height: u32, max: u32) -> (u32, u32, f64) {
    let (mut w, mut h) = (width.max(height), width.min(height));
    let max = max.clamp(640, 3840);
    if w > max {
        h = h * max / w;
        w = max;
    }
    let (w, h) = ((w / 8 * 8).max(320), (h / 8 * 8).max(240));
    let scale = (w as f64 / 1280.0).clamp(1.0, 2.0);
    // Escalas que dan píxeles enteros en casi todos los compositores.
    let scale = (scale * 4.0).round() / 4.0;
    (w, h, scale)
}

/// Control de flujo con el teléfono.
#[derive(Default)]
pub struct Flow {
    /// Fotogramas mandados y aún sin confirmar.
    in_flight: AtomicU32,
    /// El teléfono pidió un fotograma clave (perdió algo o vació su cola).
    want_key: AtomicBool,
}

/// Comandos hacia el hilo del ratón.
pub enum PointerCmd {
    Input(pb::PointerInput),
}

/// Cuenta un hilo de sesión vivo mientras exista.
struct Running(Arc<AtomicU32>);

impl Running {
    fn new(count: &Arc<AtomicU32>) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count.clone())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Lo que hay que deshacer al terminar (quitar el monitor virtual…).
pub trait Teardown: Send {
    fn teardown(&mut self);
}

struct Session {
    peer: String,
    stop: Arc<AtomicBool>,
    flow: Arc<Flow>,
    pointer: Option<std::sync::mpsc::Sender<PointerCmd>>,
}

pub struct SecondScreen {
    manager: LinkManager,
    permission: Arc<super::remote_permission::RemotePermission>,
    session: Mutex<Option<Session>>,
    /// Hilos de sesión vivos (hasta que han quitado su monitor virtual).
    running: Arc<AtomicU32>,
}

impl SecondScreen {
    pub fn new(
        manager: LinkManager,
        permission: Arc<super::remote_permission::RemotePermission>,
    ) -> Arc<Self> {
        Arc::new(Self {
            manager,
            permission,
            session: Mutex::new(None),
            running: Arc::new(AtomicU32::new(0)),
        })
    }

    fn state(&self, peer: &str, active: bool, error: &str, size: (u32, u32), backend: &str) {
        self.manager.send_feature(
            peer,
            pb::Feature {
                kind: Some(F::ScreenVideoState(pb::ScreenVideoState {
                    mode: MODE.into(),
                    active,
                    error: error.into(),
                    width: size.0,
                    height: size.1,
                    backend: backend.into(),
                })),
            },
        );
    }

    /// Mensajes del teléfono del modo «second»; `false` si no son de aquí.
    pub fn on_remote(
        self: &Arc<Self>,
        peer: &str,
        kind: &F,
        features: &Arc<super::features::Features>,
    ) -> bool {
        match kind {
            F::ScreenVideoStart(s) if s.mode == MODE => {
                let req = Request {
                    width: s.width,
                    height: s.height,
                    max_size: if s.max_size == 0 { 1920 } else { s.max_size },
                    bitrate: if s.bitrate == 0 { 6_000_000 } else { s.bitrate },
                    fps: s.fps.clamp(10, 60),
                    output: s.output.clone(),
                };
                let (this, peer, features) = (self.clone(), peer.to_string(), features.clone());
                tokio::spawn(async move { this.start(peer, req, features).await });
                true
            }
            F::ScreenVideoStop(s) if s.mode == MODE => {
                self.stop(Some(peer));
                true
            }
            F::ScreenVideoAck(a) if a.mode == MODE => {
                if let Some(s) = self.session.lock().expect("mutex envenenado").as_ref()
                    && s.peer == peer
                {
                    let _ =
                        s.flow
                            .in_flight
                            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                                Some(n.saturating_sub(1))
                            });
                    if a.want_keyframe {
                        s.flow.want_key.store(true, Ordering::Relaxed);
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// Ratón absoluto del teléfono (solo con la segunda pantalla abierta).
    pub fn pointer(&self, peer: &str, input: pb::PointerInput) -> bool {
        let session = self.session.lock().expect("mutex envenenado");
        match session.as_ref().filter(|s| s.peer == peer) {
            Some(s) => {
                if let Some(tx) = &s.pointer {
                    let _ = tx.send(PointerCmd::Input(input));
                }
                true
            }
            None => false,
        }
    }

    /// Para la sesión (la de `peer`, o cualquiera).
    pub fn stop(&self, peer: Option<&str>) {
        let mut session = self.session.lock().expect("mutex envenenado");
        if session
            .as_ref()
            .is_some_and(|s| peer.is_none_or(|p| p == s.peer))
            && let Some(s) = session.take()
        {
            s.stop.store(true, Ordering::Relaxed);
        }
    }

    /// Quita la sesión si sigue siendo la de `stop`; `false` si ya la
    /// sustituyó otra.
    fn finish_if_current(&self, stop: &Arc<AtomicBool>) -> bool {
        let mut session = self.session.lock().expect("mutex envenenado");
        match session.as_ref() {
            Some(s) if Arc::ptr_eq(&s.stop, stop) => {
                session.take();
                true
            }
            Some(_) => false,
            // Ya parada desde fuera (el teléfono la cerró): avisar igualmente.
            None => true,
        }
    }

    /// Al cerrar el daemon: para la sesión y espera a que quite el monitor
    /// virtual (si no, se queda en el escritorio).
    pub async fn shutdown(&self) {
        self.stop(None);
        for _ in 0..30 {
            if self.running.load(Ordering::Relaxed) == 0 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        tracing::warn!("la segunda pantalla no terminó a tiempo");
    }

    pub fn peer_gone(&self, peer: &str) {
        self.stop(Some(peer));
    }

    /// Desde el PC: pide al teléfono que se abra como segunda pantalla
    /// (`output` = reflejar esa pantalla en vez de crear una).
    pub fn offer(&self, peer: &str, output: &str) -> anyhow::Result<()> {
        if !self.manager.is_connected(peer) {
            anyhow::bail!("el teléfono no está conectado");
        }
        self.permission.grant(peer);
        self.manager.send_feature(
            peer,
            pb::Feature {
                kind: Some(F::ScreenVideoStart(pb::ScreenVideoStart {
                    mode: MODE.into(),
                    output: output.into(),
                    ..Default::default()
                })),
            },
        );
        Ok(())
    }

    /// Para la segunda pantalla de `peer` y se lo dice al teléfono.
    pub fn close(&self, peer: &str) {
        self.stop(Some(peer));
        self.manager.send_feature(
            peer,
            pb::Feature {
                kind: Some(F::ScreenVideoStop(pb::ScreenVideoStop {
                    mode: MODE.into(),
                })),
            },
        );
    }

    /// Qué haría la segunda pantalla en este escritorio (para el doctor).
    pub fn describe() -> String {
        #[cfg(target_os = "linux")]
        {
            desktop::describe()
        }
        #[cfg(not(target_os = "linux"))]
        {
            super::unsupported_msg()
        }
    }

    async fn start(
        self: Arc<Self>,
        peer: String,
        req: Request,
        features: Arc<super::features::Features>,
    ) {
        // Ver el PC y moverle el ratón: hace falta permiso (salvo si lo
        // ofreció este PC, que lo deja dado).
        let name = self
            .manager
            .peers()
            .into_iter()
            .find(|p| p.device_id == peer)
            .map(|p| p.device_name)
            .unwrap_or_else(|| peer.clone());
        if !self.permission.ask(&peer, &name).await {
            let msg = kushare_i18n::t("daemon.remote_denied");
            self.state(&peer, false, msg, (0, 0), "");
            return;
        }
        self.stop(None);
        features.ensure_bulk(&peer).await;
        if !self.manager.has_bulk(&peer) {
            let msg = kushare_i18n::t("daemon.phone_screen_needs_wifi");
            self.state(&peer, false, msg, (0, 0), "");
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let flow = Arc::new(Flow::default());
        let (ptx, prx) = std::sync::mpsc::channel();
        *self.session.lock().expect("mutex envenenado") = Some(Session {
            peer: peer.clone(),
            stop: stop.clone(),
            flow: flow.clone(),
            pointer: Some(ptx),
        });
        // Los chunks de vídeo salen por un canal hacia la tarea que los manda.
        let (vtx, mut vrx) = mpsc::channel::<(Vec<u8>, bool, u32, u32)>(8);
        let thread_stop = stop.clone();
        let flight = flow.clone();
        let this = self.clone();
        let tpeer = peer.clone();
        // Se descuenta al acabar el hilo (con el monitor ya quitado), o al
        // soltarse el cierre si el hilo no llegó a arrancar.
        let running = Running::new(&self.running);
        std::thread::Builder::new()
            .name("kushare-second".into())
            .spawn(move || {
                let _running = running;
                let result = run(
                    &req,
                    &thread_stop,
                    &flight,
                    prx,
                    |data, key, w, h| vtx.blocking_send((data, key, w, h)).is_ok(),
                    |backend, size| this.state(&tpeer, true, "", size, backend),
                );
                // Si otra sesión ya sustituyó a esta (el teléfono volvió a
                // pedir el vídeo), no se avisa ni se para nada: cerraría la nueva.
                if !this.finish_if_current(&thread_stop) {
                    if let Err(err) = result {
                        tracing::debug!(%err, "segunda pantalla sustituida");
                    }
                    return;
                }
                match result {
                    Ok(()) => this.state(&tpeer, false, "", (0, 0), ""),
                    Err(err) => {
                        tracing::warn!(%err, "segunda pantalla");
                        this.state(&tpeer, false, &err.to_string(), (0, 0), "");
                    }
                }
            })
            .ok();
        let mut seq = 0u32;
        let (mut count, mut bytes, mut since) = (0u32, 0usize, std::time::Instant::now());
        while let Some((data, key, w, h)) = vrx.recv().await {
            seq = seq.wrapping_add(1);
            count += 1;
            bytes += data.len();
            if since.elapsed().as_secs() >= 5 {
                let secs = since.elapsed().as_secs_f64();
                tracing::debug!(
                    fps = format!("{:.1}", count as f64 / secs),
                    kib_s = (bytes as f64 / secs / 1024.0) as u64,
                    en_vuelo = flow.in_flight.load(Ordering::Relaxed),
                    "segunda pantalla"
                );
                (count, bytes, since) = (0, 0, std::time::Instant::now());
            }
            flow.in_flight.fetch_add(1, Ordering::Relaxed);
            self.manager.send_feature(
                &peer,
                pb::Feature {
                    kind: Some(F::ScreenVideo(pb::ScreenVideo {
                        mode: MODE.into(),
                        seq,
                        data,
                        keyframe: key,
                        width: w,
                        height: h,
                    })),
                },
            );
        }
        tracing::info!(%peer, "segunda pantalla: fin");
    }
}

#[cfg(target_os = "linux")]
/// Fuente de imagen ya preparada.
enum Source {
    /// Captura propia (wlroots): el nombre de la salida.
    Wlr(String),
    /// Nodo de PipeWire (GNOME/KDE), con el descriptor del portal si hace falta.
    PipeWire {
        node: u32,
        fd: Option<std::os::fd::OwnedFd>,
        /// Tamaño que se le pide al productor (Mutter crea el monitor así).
        size: Option<(u32, u32)>,
    },
}

#[cfg(target_os = "linux")]
/// Fuente, qué deshacer al acabar, ratón y nombre del método.
type Prepared = (
    Source,
    Option<Box<dyn Teardown>>,
    Box<dyn FnMut(&pb::PointerInput) + Send>,
    String,
);

#[cfg(target_os = "linux")]
/// Prepara monitor, captura, codificador y ratón, y manda hasta que se pare.
fn run(
    req: &Request,
    stop: &Arc<AtomicBool>,
    flow: &Arc<Flow>,
    pointer_rx: std::sync::mpsc::Receiver<PointerCmd>,
    mut send: impl FnMut(Vec<u8>, bool, u32, u32) -> bool + Send,
    started: impl FnOnce(&str, (u32, u32)),
) -> anyhow::Result<()> {
    let (w, h, scale) = virtual_size(req.width, req.height, req.max_size);
    let kind = desktop::detect();
    tracing::info!(?kind, w, h, scale, "segunda pantalla: preparando");
    // Monitor virtual o espejo, y cómo mover el ratón en él.
    let (source, mut teardown, pointer, label): Prepared = match (&kind, req.output.is_empty()) {
        // GNOME: el portal (lo único que Mutter permite desde GNOME 45); si
        // no hay portal o no admite monitores virtuales, Mutter directo.
        (desktop::Kind::Gnome, true) => match portal::VirtualMonitor::start() {
            Ok(s) => portal_source(s, Some((w, h)), "gnome"),
            Err(err) if portal::is_refusal(&err) => return Err(err),
            Err(err) => {
                tracing::info!(%err, "GNOME: sin portal, se prueba Mutter directamente");
                let s = gnome::VirtualMonitor::start(w, h)?;
                let node = s.node;
                let mut ptr = s.pointer();
                (
                    Source::PipeWire {
                        node,
                        fd: None,
                        size: Some((w, h)),
                    },
                    Some(Box::new(s)),
                    Box::new(move |p| ptr(p)),
                    "gnome".into(),
                )
            }
        },
        (desktop::Kind::Kde, true) => portal_source(portal::VirtualMonitor::start()?, None, "kde"),
        (k, true) if k.can_create_output() => {
            let out = desktop::VirtualOutput::create(k, w, h, scale)?;
            let name = out.name.clone();
            let mut ptr = wlr::Pointer::open(&name)?;
            (
                Source::Wlr(name.clone()),
                Some(Box::new(out)),
                Box::new(move |p| {
                    let _ = ptr.send(p.x, p.y, p.press, p.release, p.scroll_x, p.scroll_y);
                }),
                format!("{} {name}", k.label()),
            )
        }
        _ => {
            let name = if req.output.is_empty() {
                desktop::mirror_output()?
            } else {
                req.output.clone()
            };
            let mut ptr = wlr::Pointer::open(&name)?;
            (
                Source::Wlr(name.clone()),
                None,
                Box::new(move |p| {
                    let _ = ptr.send(p.x, p.y, p.press, p.release, p.scroll_x, p.scroll_y);
                }),
                format!("espejo {name}"),
            )
        }
    };
    // Ratón en su propio hilo.
    let pstop = stop.clone();
    let mut pointer = pointer;
    std::thread::spawn(move || {
        while !pstop.load(Ordering::Relaxed) {
            match pointer_rx.recv_timeout(std::time::Duration::from_millis(500)) {
                Ok(PointerCmd::Input(p)) => pointer(&p),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }
    });
    let result = stream(req, source, (w, h), stop, flow, &mut send, started, &label);
    if let Some(t) = teardown.as_mut() {
        t.teardown();
    }
    stop.store(true, Ordering::Relaxed);
    result
}

#[allow(clippy::too_many_arguments)]
#[cfg(target_os = "linux")]
fn stream(
    req: &Request,
    source: Source,
    (w, h): (u32, u32),
    stop: &Arc<AtomicBool>,
    flow: &Arc<Flow>,
    send: &mut (impl FnMut(Vec<u8>, bool, u32, u32) -> bool + Send),
    started: impl FnOnce(&str, (u32, u32)),
    label: &str,
) -> anyhow::Result<()> {
    let fps = req.fps;
    let enc = h264::encoder(req.bitrate, fps);
    match source {
        Source::Wlr(name) => {
            let mut cap = wlr::Capture::open(&name)?;
            // El primer cuadro dice tamaño y formato reales.
            let first = cap.grab()?;
            let (cw, ch, stride, fmt, flip) = (
                first.width,
                first.height,
                first.stride,
                first.gst_format,
                first.y_invert,
            );
            let (ow, oh) = fit(cw, ch, req.max_size);
            let pipeline = format!(
                "fdsrc fd=0 blocksize={} ! rawvideoparse width={cw} height={ch} format={fmt} \
                 plane-strides=<{stride}> framerate={fps}/1 ! videoconvert ! {flip}videoscale ! \
                 video/x-raw,width={ow},height={oh} ! {enc}",
                stride * ch,
                flip = if flip {
                    "videoflip method=vertical-flip ! "
                } else {
                    ""
                },
            );
            let spawn = || -> anyhow::Result<Encoder> {
                let mut child = h264::spawn(&pipeline, None)?;
                let stdin = child.stdin.take().expect("entrada del codificador");
                let stdout = child.stdout.take().expect("salida del codificador");
                let reader = reader_thread(stdout, ow, oh, stop.clone());
                Ok((child, Some(stdin), reader))
            };
            let (mut child, mut stdin, mut reader) = spawn()?;
            started(label, (ow, oh));
            let frame_time = std::time::Duration::from_secs_f64(1.0 / fps as f64);
            let mut next = std::time::Instant::now();
            let last_key = std::cell::Cell::new(std::time::Instant::now());
            let mut last_restart: Option<std::time::Instant> = None;
            let mut send_tracked = |data: Vec<u8>, key: bool, w: u32, h: u32| {
                if key {
                    last_key.set(std::time::Instant::now());
                }
                send(data, key, w, h)
            };
            let result = (|| -> anyhow::Result<()> {
                while !stop.load(Ordering::Relaxed) {
                    // El teléfono perdió algo: con `gst-launch` no se puede
                    // pedir un fotograma clave, pero el primero de un
                    // codificador nuevo lo es (y arrancarlo cuesta poco). Si
                    // el último clave acaba de salir, ya va de camino; si se
                    // reinició hace poco, la petición espera su turno.
                    if flow.want_key.load(Ordering::Relaxed)
                        && last_key.get().elapsed() <= KEY_GRACE
                    {
                        flow.want_key.store(false, Ordering::Relaxed);
                    }
                    if flow.want_key.load(Ordering::Relaxed)
                        && last_restart.is_none_or(|t| t.elapsed() > KEY_RESTART_EVERY)
                    {
                        flow.want_key.store(false, Ordering::Relaxed);
                        tracing::debug!(
                            "segunda pantalla: fotograma clave pedido, se reinicia el codificador"
                        );
                        drop(stdin.take());
                        let _ = child.kill();
                        let _ = child.wait();
                        (child, stdin, reader) = spawn()?;
                        last_restart = Some(std::time::Instant::now());
                    }
                    // Sin capturar si el teléfono va atrasado: el vídeo no se rompe.
                    if flow.in_flight.load(Ordering::Relaxed) < MAX_IN_FLIGHT {
                        let frame = cap.grab()?;
                        if (frame.width, frame.height) != (cw, ch) {
                            anyhow::bail!("la pantalla cambió de tamaño");
                        }
                        stdin
                            .as_mut()
                            .expect("codificador abierto")
                            .write_all(frame.data)?;
                    }
                    pump(&reader, &mut send_tracked, (ow, oh))?;
                    next += frame_time;
                    let now = std::time::Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    } else {
                        next = now;
                    }
                }
                Ok(())
            })();
            drop(stdin);
            drop(reader);
            let _ = child.kill();
            let _ = child.wait();
            result
        }
        Source::PipeWire { node, fd, size } => {
            let (ow, oh) = fit(w, h, req.max_size);
            let fd_arg = if fd.is_some() { "fd=3 " } else { "" };
            let caps = size
                .map(|(sw, sh)| format!("video/x-raw,width={sw},height={sh} ! "))
                .unwrap_or_default();
            let pipeline = format!(
                "pipewiresrc {fd_arg}path={node} do-timestamp=true always-copy=true keepalive-time=100 ! {caps}\
                 videorate drop-only=true max-rate={fps} ! videoconvert ! videoscale ! \
                 video/x-raw,width={ow},height={oh} ! {enc}"
            );
            let mut child = h264::spawn(&pipeline, fd)?;
            let stdout = child.stdout.take().expect("salida del codificador");
            let reader = reader_thread(stdout, ow, oh, stop.clone());
            started(label, (ow, oh));
            let mut skipping = false;
            let result = (|| -> anyhow::Result<()> {
                while !stop.load(Ordering::Relaxed) {
                    match reader.recv_timeout(std::time::Duration::from_millis(200)) {
                        Ok(Ok((data, key))) => {
                            // Aquí no se puede frenar la captura: si el teléfono se
                            // atrasa se descarta hasta el siguiente clave.
                            if flow.in_flight.load(Ordering::Relaxed) >= MAX_IN_FLIGHT * 2 {
                                skipping = true;
                            }
                            if skipping && !key {
                                continue;
                            }
                            skipping = false;
                            if !send(data, key, ow, oh) {
                                return Ok(());
                            }
                        }
                        Ok(Err(e)) => return Err(e),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(_) => anyhow::bail!("el codificador terminó"),
                    }
                }
                Ok(())
            })();
            let _ = child.kill();
            let _ = child.wait();
            result
        }
    }
}

/// Tamaño de salida con el lado largo ≤ `max` (par, para el codificador).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn fit(w: u32, h: u32, max: u32) -> (u32, u32) {
    let long = w.max(h);
    let (w, h) = if long > max {
        (w * max / long, h * max / long)
    } else {
        (w, h)
    };
    (w / 2 * 2, h / 2 * 2)
}

#[cfg(target_os = "linux")]
type Chunk = anyhow::Result<(Vec<u8>, bool)>;

#[cfg(target_os = "linux")]
/// Codificador en marcha: proceso, su entrada y el lector de su salida.
type Encoder = (
    std::process::Child,
    Option<std::process::ChildStdin>,
    std::sync::mpsc::Receiver<Chunk>,
);

#[cfg(target_os = "linux")]
/// Si el último fotograma clave salió hace menos, no se reinicia el
/// codificador al pedir otro (ya va de camino).
const KEY_GRACE: std::time::Duration = std::time::Duration::from_millis(300);
#[cfg(target_os = "linux")]
/// Como mucho un reinicio del codificador por este tiempo.
const KEY_RESTART_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

#[cfg(target_os = "linux")]
/// Lee el H.264 del codificador y lo parte en fotogramas.
fn reader_thread(
    mut out: std::process::ChildStdout,
    _w: u32,
    _h: u32,
    stop: Arc<AtomicBool>,
) -> std::sync::mpsc::Receiver<Chunk> {
    let (tx, rx) = std::sync::mpsc::sync_channel(16);
    std::thread::spawn(move || {
        let mut units = AccessUnits::default();
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let n = match out.read(&mut buf) {
                Ok(0) => {
                    let _ = tx.send(Err(anyhow::anyhow!("el codificador terminó")));
                    return;
                }
                Ok(n) => n,
                Err(e) => {
                    let _ = tx.send(Err(e.into()));
                    return;
                }
            };
            for au in units.push(&buf[..n]) {
                if tx.send(Ok(au)).is_err() {
                    return;
                }
            }
        }
    });
    rx
}

#[cfg(target_os = "linux")]
/// Manda lo que ya haya codificado (sin esperar).
fn pump(
    reader: &std::sync::mpsc::Receiver<Chunk>,
    send: &mut impl FnMut(Vec<u8>, bool, u32, u32) -> bool,
    (w, h): (u32, u32),
) -> anyhow::Result<()> {
    loop {
        match reader.try_recv() {
            Ok(Ok((data, key))) => {
                if !send(data, key, w, h) {
                    anyhow::bail!("se cerró el envío");
                }
            }
            Ok(Err(e)) => return Err(e),
            Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(()),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                anyhow::bail!("el codificador terminó")
            }
        }
    }
}

#[cfg(target_os = "linux")]
/// Monitor virtual del portal como fuente; `size` lo fija (GNOME) o lo
/// decide el escritorio (`None`, KDE).
fn portal_source(s: portal::VirtualMonitor, size: Option<(u32, u32)>, label: &str) -> Prepared {
    let (node, fd) = (s.node, s.take_fd());
    let mut ptr = s.pointer(size);
    (
        Source::PipeWire { node, fd, size },
        Some(Box::new(s)),
        Box::new(move |p| ptr(p)),
        label.into(),
    )
}

/// Fuera de Linux no hay segunda pantalla todavía.
#[cfg(not(target_os = "linux"))]
fn run(
    _req: &Request,
    _stop: &Arc<AtomicBool>,
    _flow: &Arc<Flow>,
    _pointer_rx: std::sync::mpsc::Receiver<PointerCmd>,
    _send: impl FnMut(Vec<u8>, bool, u32, u32) -> bool + Send,
    _started: impl FnOnce(&str, (u32, u32)),
) -> anyhow::Result<()> {
    anyhow::bail!("{}", super::unsupported_msg())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_size_scales_long_side() {
        // Teléfono 2400×1080 a 400 dpi.
        let (w, h, s) = virtual_size(1080, 2400, 1920);
        assert_eq!((w, h), (1920, 864));
        assert_eq!(s, 1.5);
        let (w, h, s) = virtual_size(1280, 720, 1920);
        assert_eq!((w, h, s), (1280, 720, 1.0));
    }

    #[test]
    fn fit_keeps_even() {
        assert_eq!(fit(2560, 1440, 1920), (1920, 1080));
        assert_eq!(fit(1366, 768, 1920), (1366, 768));
        assert_eq!(fit(1001, 501, 4000), (1000, 500));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod manual {
    use super::*;

    /// Dentro de un sway headless: `WAYLAND_DISPLAY=… SWAYSOCK=… cargo test
    /// second_screen::manual -- --ignored --nocapture`. Crea el monitor,
    /// captura 3 s y guarda el H.264 en `$KUSHARE_TEST_H264`.
    #[test]
    #[ignore]
    fn segunda_pantalla_en_wayland() {
        let req = Request {
            width: 1080,
            height: 2400,
            max_size: 1920,
            bitrate: 4_000_000,
            fps: std::env::var("KUSHARE_TEST_FPS")
                .ok()
                .and_then(|f| f.parse().ok())
                .unwrap_or(30),
            output: std::env::var("KUSHARE_TEST_MIRROR").unwrap_or_default(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let flight = Arc::new(Flow::default());
        let (_ptx, prx) = std::sync::mpsc::channel();
        // A mitad, el «teléfono» pide un fotograma clave: con captura propia
        // tiene que llegar otro enseguida (el codificador se reinicia).
        let own_capture = Arc::new(AtomicBool::new(false));
        let (f2, own2) = (flight.clone(), own_capture.clone());
        // Los 3 s cuentan desde que empieza el vídeo (antes puede haber un
        // diálogo del portal esperando respuesta).
        let s2 = stop.clone();
        let started = move |backend: &str, size: (u32, u32)| {
            eprintln!("backend {backend} tamaño {size:?}");
            let own = !backend.starts_with("gnome") && !backend.starts_with("kde");
            own2.store(own, Ordering::Relaxed);
            let s2 = s2.clone();
            let f2 = f2.clone();
            std::thread::spawn(move || {
                if own {
                    // Pedido a los 0,7 s y fin a los 1,8 s: con un GOP de 2 s,
                    // el segundo clave solo puede venir del reinicio.
                    std::thread::sleep(std::time::Duration::from_millis(700));
                    f2.want_key.store(true, Ordering::Relaxed);
                    std::thread::sleep(std::time::Duration::from_millis(1100));
                } else {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                }
                s2.store(true, Ordering::Relaxed);
            });
        };
        let mut out = Vec::new();
        let (mut frames, mut keys) = (0, 0);
        run(
            &req,
            &stop,
            &flight,
            prx,
            |data, key, w, h| {
                frames += 1;
                keys += key as u32;
                assert!(w > 0 && h > 0);
                out.extend_from_slice(&data);
                true
            },
            started,
        )
        .expect("segunda pantalla");
        eprintln!("{frames} fotogramas, {keys} clave, {} bytes", out.len());
        if let Ok(p) = std::env::var("KUSHARE_TEST_H264") {
            std::fs::write(p, &out).unwrap();
        }
        // GNOME con la pantalla quieta solo manda el fotograma de mantenimiento
        // (`keepalive-time` = 100 ms): ~10 fps más el arranque.
        assert!(frames >= 20 && keys >= 1);
        if own_capture.load(Ordering::Relaxed) {
            assert!(keys >= 2, "el fotograma clave pedido no llegó");
        }
    }
}
