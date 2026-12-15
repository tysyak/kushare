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
//! | GNOME | Mutter `RecordVirtual` | PipeWire | Mutter RemoteDesktop |
//! | KDE Plasma 6 | portal ScreenCast «virtual» | PipeWire | portal RemoteDesktop |
//! | niri y otros | espejo de una pantalla real | wlr-screencopy | wlr-virtual-pointer |

mod desktop;
mod gnome;
mod h264;
mod portal;
mod wlr;

pub use h264::AccessUnits;

use kushare_link::LinkManager;
use kushare_link::pb::{self, feature::Kind as F};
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

/// Comandos hacia el hilo del ratón.
pub enum PointerCmd {
    Input(pb::PointerInput),
}

/// Lo que hay que deshacer al terminar (quitar el monitor virtual…).
pub trait Teardown: Send {
    fn teardown(&mut self);
}

struct Session {
    peer: String,
    stop: Arc<AtomicBool>,
    in_flight: Arc<AtomicU32>,
    pointer: Option<std::sync::mpsc::Sender<PointerCmd>>,
}

pub struct SecondScreen {
    manager: LinkManager,
    session: Mutex<Option<Session>>,
}

impl SecondScreen {
    pub fn new(manager: LinkManager) -> Arc<Self> {
        Arc::new(Self {
            manager,
            session: Mutex::new(None),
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
                    let _ = s
                        .in_flight
                        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                            Some(n.saturating_sub(1))
                        });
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

    pub fn peer_gone(&self, peer: &str) {
        self.stop(Some(peer));
    }

    /// Desde el PC: pide al teléfono que se abra como segunda pantalla
    /// (`output` = reflejar esa pantalla en vez de crear una).
    pub fn offer(&self, peer: &str, output: &str) -> anyhow::Result<()> {
        if !self.manager.is_connected(peer) {
            anyhow::bail!("el teléfono no está conectado");
        }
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
        desktop::describe()
    }

    async fn start(
        self: Arc<Self>,
        peer: String,
        req: Request,
        features: Arc<super::features::Features>,
    ) {
        self.stop(None);
        features.ensure_bulk(&peer).await;
        if !self.manager.has_bulk(&peer) {
            let msg = kushare_i18n::t("daemon.phone_screen_needs_wifi");
            self.state(&peer, false, msg, (0, 0), "");
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let in_flight = Arc::new(AtomicU32::new(0));
        let (ptx, prx) = std::sync::mpsc::channel();
        *self.session.lock().expect("mutex envenenado") = Some(Session {
            peer: peer.clone(),
            stop: stop.clone(),
            in_flight: in_flight.clone(),
            pointer: Some(ptx),
        });
        // Los chunks de vídeo salen por un canal hacia la tarea que los manda.
        let (vtx, mut vrx) = mpsc::channel::<(Vec<u8>, bool, u32, u32)>(8);
        let thread_stop = stop.clone();
        let flight = in_flight.clone();
        let this = self.clone();
        let tpeer = peer.clone();
        std::thread::Builder::new()
            .name("kushare-second".into())
            .spawn(move || {
                let result = run(
                    &req,
                    &thread_stop,
                    &flight,
                    prx,
                    |data, key, w, h| vtx.blocking_send((data, key, w, h)).is_ok(),
                    |backend, size| this.state(&tpeer, true, "", size, backend),
                );
                match result {
                    Ok(()) => this.state(&tpeer, false, "", (0, 0), ""),
                    Err(err) => {
                        tracing::warn!(%err, "segunda pantalla");
                        this.state(&tpeer, false, &err.to_string(), (0, 0), "");
                    }
                }
                this.stop(Some(&tpeer));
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
                    en_vuelo = in_flight.load(Ordering::Relaxed),
                    "segunda pantalla"
                );
                (count, bytes, since) = (0, 0, std::time::Instant::now());
            }
            in_flight.fetch_add(1, Ordering::Relaxed);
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

/// Fuente, qué deshacer al acabar, ratón y nombre del método.
type Prepared = (
    Source,
    Option<Box<dyn Teardown>>,
    Box<dyn FnMut(&pb::PointerInput) + Send>,
    String,
);

/// Prepara monitor, captura, codificador y ratón, y manda hasta que se pare.
fn run(
    req: &Request,
    stop: &Arc<AtomicBool>,
    in_flight: &Arc<AtomicU32>,
    pointer_rx: std::sync::mpsc::Receiver<PointerCmd>,
    mut send: impl FnMut(Vec<u8>, bool, u32, u32) -> bool + Send,
    started: impl FnOnce(&str, (u32, u32)),
) -> anyhow::Result<()> {
    let (w, h, scale) = virtual_size(req.width, req.height, req.max_size);
    let kind = desktop::detect();
    tracing::info!(?kind, w, h, scale, "segunda pantalla: preparando");
    // Monitor virtual o espejo, y cómo mover el ratón en él.
    let (source, mut teardown, pointer, label): Prepared = match (&kind, req.output.is_empty()) {
        (desktop::Kind::Gnome, true) => {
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
        (desktop::Kind::Kde, true) => {
            let s = portal::VirtualMonitor::start()?;
            let (node, fd) = (s.node, s.take_fd());
            let mut ptr = s.pointer();
            (
                Source::PipeWire {
                    node,
                    fd,
                    size: None,
                },
                Some(Box::new(s)),
                Box::new(move |p| ptr(p)),
                "kde".into(),
            )
        }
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
    let result = stream(
        req,
        source,
        (w, h),
        stop,
        in_flight,
        &mut send,
        started,
        &label,
    );
    if let Some(t) = teardown.as_mut() {
        t.teardown();
    }
    stop.store(true, Ordering::Relaxed);
    result
}

#[allow(clippy::too_many_arguments)]
fn stream(
    req: &Request,
    source: Source,
    (w, h): (u32, u32),
    stop: &Arc<AtomicBool>,
    in_flight: &Arc<AtomicU32>,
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
            let mut child = h264::spawn(&pipeline, None)?;
            let mut stdin = child.stdin.take().expect("entrada del codificador");
            let stdout = child.stdout.take().expect("salida del codificador");
            let reader = reader_thread(stdout, ow, oh, stop.clone());
            started(label, (ow, oh));
            let frame_time = std::time::Duration::from_secs_f64(1.0 / fps as f64);
            let mut next = std::time::Instant::now();
            let result = (|| -> anyhow::Result<()> {
                while !stop.load(Ordering::Relaxed) {
                    // Sin capturar si el teléfono va atrasado: el vídeo no se rompe.
                    if in_flight.load(Ordering::Relaxed) < MAX_IN_FLIGHT {
                        let frame = cap.grab()?;
                        if (frame.width, frame.height) != (cw, ch) {
                            anyhow::bail!("la pantalla cambió de tamaño");
                        }
                        stdin.write_all(frame.data)?;
                    }
                    pump(&reader, send, (ow, oh))?;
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
                            if in_flight.load(Ordering::Relaxed) >= MAX_IN_FLIGHT * 2 {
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
fn fit(w: u32, h: u32, max: u32) -> (u32, u32) {
    let long = w.max(h);
    let (w, h) = if long > max {
        (w * max / long, h * max / long)
    } else {
        (w, h)
    };
    (w / 2 * 2, h / 2 * 2)
}

type Chunk = anyhow::Result<(Vec<u8>, bool)>;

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

/// Manda lo que ya haya codificado (sin esperar).
fn pump(
    reader: &std::sync::mpsc::Receiver<Chunk>,
    send: &mut (impl FnMut(Vec<u8>, bool, u32, u32) -> bool + Send),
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

#[cfg(test)]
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
            fps: 30,
            output: std::env::var("KUSHARE_TEST_MIRROR").unwrap_or_default(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let flight = Arc::new(AtomicU32::new(0));
        let (_ptx, prx) = std::sync::mpsc::channel();
        let s2 = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            s2.store(true, Ordering::Relaxed);
        });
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
            |backend, size| eprintln!("backend {backend} tamaño {size:?}"),
        )
        .expect("segunda pantalla");
        eprintln!("{frames} fotogramas, {keys} clave, {} bytes", out.len());
        if let Ok(p) = std::env::var("KUSHARE_TEST_H264") {
            std::fs::write(p, &out).unwrap();
        }
        assert!(frames > 30 && keys >= 1);
    }
}
