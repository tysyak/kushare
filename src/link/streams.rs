//! Canales de bytes por el enlace (`StreamOpen/Data/Close`) entre PCs.
//!
//! - **Servidor** (el PC al que se accede): ejecuta `sftp-server` o
//!   `rsync --server` en la jaula de [`super::shares`] y conecta su
//!   entrada/salida al canal.
//! - **Cliente**: el daemon abre el canal para un `sshfs -o passive`
//!   (montar) o para quien se conecte a su socket local
//!   (`$XDG_RUNTIME_DIR/kushare/tunnel.sock`, 0600), que es lo que usa
//!   `kushare rsh` como `rsync -e`.
//!
//! Van por la conexión de control ya cifrada: funciona aunque solo uno de
//! los dos PCs pueda conectar con el otro.

use kushare_link::LinkManager;
use kushare_link::pb::{self, feature::Kind as F};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

/// Bytes por mensaje `StreamData`.
const DATA_CHUNK: usize = 64 * 1024;
/// Mensajes de datos que pueden ir por delante en la cola de salida.
const AHEAD: usize = 16;

/// Lo que llega del otro lado para un canal.
#[derive(Debug)]
pub enum Incoming {
    Data(Vec<u8>),
    /// Cerrado por el otro lado: `error` vacío y `code` 0 = bien.
    Closed {
        error: String,
        code: i32,
    },
}

/// Sesión de pantalla en curso (para cambiarla de pantalla en caliente).
#[derive(Clone)]
struct ScreenSession {
    ctl: PathBuf,
    notice: Option<u32>,
    name: String,
    view_only: bool,
}

/// Petición del socket local (una línea JSON antes de los datos).
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct LocalRequest {
    pub peer: String,
    pub service: String,
    #[serde(default)]
    pub args: Vec<String>,
}

pub struct Streams {
    manager: LinkManager,
    screens: super::screen::Screens,
    /// Sesiones de pantalla abiertas: (peer, canal) → su wayvnc y su aviso.
    screen_sessions: Mutex<HashMap<(String, u64), ScreenSession>>,
    next_id: AtomicU64,
    open: Mutex<HashMap<(String, u64), mpsc::UnboundedSender<Incoming>>>,
}

impl Streams {
    pub fn new(manager: LinkManager) -> Arc<Self> {
        let mut seed = [0u8; 8];
        let _ = getrandom::fill(&mut seed);
        Arc::new(Self {
            manager,
            screens: super::screen::Screens::new(),
            screen_sessions: Mutex::new(HashMap::new()),
            // Ids aleatorios: los dos lados abren canales a la vez sin chocar.
            next_id: AtomicU64::new(u64::from_le_bytes(seed) >> 1),
            open: Mutex::new(HashMap::new()),
        })
    }

    /// Ruta del socket local para `kushare rsh`.
    pub fn socket_path() -> PathBuf {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("kushare")
            .join("tunnel.sock")
    }

    /// Mensaje del peer; `false` si no es de canales.
    pub fn on_remote(self: &Arc<Self>, peer: &str, kind: &F) -> bool {
        match kind {
            F::StreamOpen(o) => {
                let this = self.clone();
                let (peer, open) = (peer.to_string(), o.clone());
                tokio::spawn(async move { this.serve(peer, open).await });
            }
            F::StreamData(d) => {
                let tx = self
                    .open
                    .lock()
                    .expect("mutex envenenado")
                    .get(&(peer.to_string(), d.stream_id))
                    .cloned();
                if let Some(tx) = tx {
                    let _ = tx.send(Incoming::Data(d.data.clone()));
                }
            }
            F::StreamClose(c) => {
                let tx = self
                    .open
                    .lock()
                    .expect("mutex envenenado")
                    .remove(&(peer.to_string(), c.stream_id));
                if let Some(tx) = tx {
                    let _ = tx.send(Incoming::Closed {
                        error: c.error.clone(),
                        code: c.exit_code,
                    });
                }
            }
            _ => return false,
        }
        true
    }

    /// El peer se desconectó: se cierran sus canales.
    pub fn peer_gone(&self, peer: &str) {
        let mut open = self.open.lock().expect("mutex envenenado");
        open.retain(|(p, _), tx| {
            if p == peer {
                let _ = tx.send(Incoming::Closed {
                    error: "se perdió la conexión con el otro PC".into(),
                    code: 255,
                });
                false
            } else {
                true
            }
        });
    }

    fn register(&self, peer: &str, id: u64) -> mpsc::UnboundedReceiver<Incoming> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.open
            .lock()
            .expect("mutex envenenado")
            .insert((peer.to_string(), id), tx);
        rx
    }

    /// Cierra el canal (si sigue abierto) y se lo dice al otro lado.
    pub fn close(&self, peer: &str, id: u64, error: String, exit_code: i32) {
        let was_open = self
            .open
            .lock()
            .expect("mutex envenenado")
            .remove(&(peer.to_string(), id))
            .is_some();
        if was_open {
            self.manager.send_feature(
                peer,
                pb::Feature {
                    kind: Some(F::StreamClose(pb::StreamClose {
                        stream_id: id,
                        error,
                        exit_code,
                    })),
                },
            );
        }
    }

    /// Abre un canal hacia `peer` (cliente). Devuelve su id y lo que llegue.
    pub fn open(
        &self,
        peer: &str,
        service: &str,
        args: Vec<String>,
    ) -> anyhow::Result<(u64, mpsc::UnboundedReceiver<Incoming>)> {
        if !self.manager.is_connected(peer) {
            anyhow::bail!("el otro PC no está conectado");
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let rx = self.register(peer, id);
        self.manager.send_feature(
            peer,
            pb::Feature {
                kind: Some(F::StreamOpen(pb::StreamOpen {
                    stream_id: id,
                    service: service.into(),
                    args,
                })),
            },
        );
        Ok((id, rx))
    }

    /// Espera a que el otro lado acepte el canal (su `StreamData` vacío) o lo
    /// rechace con un motivo.
    pub async fn accepted(rx: &mut mpsc::UnboundedReceiver<Incoming>) -> Result<(), String> {
        Self::accepted_within(rx, std::time::Duration::from_secs(20)).await
    }

    /// Como [`Streams::accepted`], con otro plazo (la pantalla espera a que
    /// alguien conteste al aviso de permiso en el otro PC).
    pub async fn accepted_within(
        rx: &mut mpsc::UnboundedReceiver<Incoming>,
        wait: std::time::Duration,
    ) -> Result<(), String> {
        match tokio::time::timeout(wait, rx.recv()).await {
            Ok(Some(Incoming::Data(d))) if d.is_empty() => Ok(()),
            Ok(Some(Incoming::Data(_))) => Err("respuesta inesperada del otro PC".into()),
            Ok(Some(Incoming::Closed { error, .. })) if !error.is_empty() => Err(error),
            Ok(_) => Err("el otro PC cerró el canal (¿kushare antiguo?)".into()),
            Err(_) => Err("el otro PC no respondió a tiempo".into()),
        }
    }

    /// Conecta un canal ya abierto con un lector y un escritor locales hasta
    /// que se cierre cualquiera de los dos lados. Devuelve el error y el
    /// código de salida que mandó el otro lado (vacío y 0 si terminó aquí).
    /// No cierra el canal: eso lo hace quien llama, con su propio resultado.
    pub async fn pump(
        self: &Arc<Self>,
        peer: &str,
        id: u64,
        mut rx: mpsc::UnboundedReceiver<Incoming>,
        mut reader: impl AsyncRead + Unpin + Send + 'static,
        mut writer: impl AsyncWrite + Unpin + Send + 'static,
    ) -> (String, i32) {
        // Local → remoto.
        let up = {
            let this = self.clone();
            let peer = peer.to_string();
            tokio::spawn(async move {
                let mut buf = vec![0u8; DATA_CHUNK];
                loop {
                    let n = match reader.read(&mut buf).await {
                        Ok(0) => return "fin de la salida local".to_string(),
                        Err(e) => return format!("error al leer: {e}"),
                        Ok(n) => n,
                    };
                    let data = pb::Feature {
                        kind: Some(F::StreamData(pb::StreamData {
                            stream_id: id,
                            data: buf[..n].to_vec(),
                        })),
                    };
                    if let Err(e) = this.manager.send_feature_paced(&peer, data, AHEAD).await {
                        return format!("error al enviar: {e}");
                    }
                }
            })
        };
        // Remoto → local, hasta que el otro lado cierre o el lado local
        // termine (fin de su salida: el proceso acabó o el cliente cerró).
        let mut up = up;
        let mut result = (String::new(), 0);
        let reason: String;
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    Some(Incoming::Data(d)) => {
                        if let Err(e) = async {
                            writer.write_all(&d).await?;
                            writer.flush().await
                        }
                        .await
                        {
                            reason = format!("error al escribir: {e}");
                            break;
                        }
                    }
                    Some(Incoming::Closed { error, code }) => {
                        reason = format!("cerrado por el otro lado (código {code})");
                        result = (error, code);
                        break;
                    }
                    None => {
                        reason = "canal olvidado".into();
                        break;
                    }
                },
                r = &mut up => {
                    reason = r.unwrap_or_else(|e| format!("tarea: {e}"));
                    break;
                }
            }
        }
        tracing::debug!(%peer, id, %reason, "fin del canal");
        let _ = writer.shutdown().await;
        up.abort();
        result
    }

    /// Servidor: ejecuta el servicio pedido en la jaula y lo conecta.
    async fn serve(self: Arc<Self>, peer: String, open: pb::StreamOpen) {
        let id = open.stream_id;
        let rx = self.register(&peer, id);
        let is_pc = self
            .manager
            .peers()
            .into_iter()
            .any(|p| p.device_id == peer && p.device_kind == "desktop");
        if is_pc && open.service == "vnc" {
            return self.serve_vnc(peer, id, rx, open.args).await;
        }
        if is_pc && open.service == "screen-switch" {
            let output = open.args.first().cloned().unwrap_or_default();
            let sessions: Vec<ScreenSession> = self
                .screen_sessions
                .lock()
                .expect("mutex envenenado")
                .iter()
                .filter(|((p, _), _)| p == &peer)
                .map(|(_, s)| s.clone())
                .collect();
            let mut result = if sessions.is_empty() {
                Err(anyhow::anyhow!("no hay ninguna pantalla abierta"))
            } else {
                Ok(())
            };
            for session in sessions {
                match super::screen::Wayvnc::switch(&session.ctl, &output).await {
                    Ok(now) => {
                        if let Some(notice) = session.notice {
                            self.screens
                                .update_notice(notice, &session.name, &now, session.view_only)
                                .await;
                        }
                    }
                    Err(err) => result = Err(err),
                }
            }
            drop(rx);
            match result {
                Ok(()) => {
                    tracing::info!(%peer, output, "pantalla cambiada");
                    self.send_accept(&peer, id);
                    self.close(&peer, id, String::new(), 0);
                }
                Err(err) => self.close(&peer, id, format!("{err:#}"), 1),
            }
            return;
        }
        if is_pc && open.service == "screen-outputs" {
            let json = tokio::task::spawn_blocking(super::screen::outputs)
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r)
                .and_then(|list| Ok(serde_json::to_vec(&list)?));
            match json {
                Ok(json) => {
                    self.send_accept(&peer, id);
                    let _ = self
                        .pump(&peer, id, rx, std::io::Cursor::new(json), tokio::io::sink())
                        .await;
                    self.close(&peer, id, String::new(), 0);
                }
                Err(err) => self.close(&peer, id, format!("{err:#}"), 1),
            }
            return;
        }
        let command = if !is_pc {
            Err(anyhow::anyhow!(
                "solo otro PC emparejado puede abrir canales"
            ))
        } else {
            match open.service.as_str() {
                "sftp" => super::shares::sftp_server()
                    .and_then(|server| super::shares::jailed(server, &[])),
                "rsync" if super::shares::rsync_args_ok(&open.args) => {
                    super::shares::jailed("/usr/bin/rsync", &open.args[1..])
                }
                "rsync" => Err(anyhow::anyhow!("orden de rsync no permitida")),
                other => Err(anyhow::anyhow!("servicio desconocido: {other}")),
            }
        };
        let mut child = match command.and_then(|mut c| {
            c.stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            Ok(c.spawn()?)
        }) {
            Ok(child) => child,
            Err(err) => {
                tracing::info!(%peer, service = open.service, %err, "canal rechazado");
                self.close(&peer, id, format!("{err:#}"), 1);
                return;
            }
        };
        tracing::info!(%peer, service = open.service, "canal abierto");
        self.send_accept(&peer, id);
        let stdin = child.stdin.take().expect("stdin con pipe");
        let stdout = child.stdout.take().expect("stdout con pipe");
        let mut stderr = child.stderr.take().expect("stderr con pipe");
        let errors = tokio::spawn(async move {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text).await;
            text
        });
        // Del proceso al otro lado hasta que cierre su salida (o el otro
        // lado cierre); lo que mande el otro lado va a su entrada.
        let _ = self.pump(&peer, id, rx, stdout, stdin).await;
        // Si el otro lado se fue antes, que el proceso no quede esperando.
        let status =
            match tokio::time::timeout(std::time::Duration::from_secs(10), child.wait()).await {
                Ok(status) => status.ok(),
                Err(_) => {
                    let _ = child.kill().await;
                    None
                }
            };
        let stderr = errors.await.unwrap_or_default();
        let code = status.and_then(|s| s.code()).unwrap_or(255);
        if code != 0 {
            tracing::info!(%peer, service = open.service, code, stderr = stderr.trim(), "el servicio terminó con error");
        }
        // Resultado al otro lado: rsync del cliente lo necesita para informar.
        let error = if code == 0 { String::new() } else { stderr };
        self.close(&peer, id, error, code);
    }

    /// Petición corta: abre un canal, espera la respuesta entera y lo cierra.
    pub async fn request(
        self: &Arc<Self>,
        peer: &str,
        service: &str,
        args: Vec<String>,
    ) -> anyhow::Result<Vec<u8>> {
        let (id, mut rx) = self.open(peer, service, args)?;
        let result = async {
            Self::accepted(&mut rx)
                .await
                .map_err(|e| anyhow::anyhow!(e))?;
            let mut out = Vec::new();
            while let Some(incoming) = rx.recv().await {
                match incoming {
                    Incoming::Data(d) => out.extend_from_slice(&d),
                    Incoming::Closed { error, code } if code != 0 => anyhow::bail!("{error}"),
                    Incoming::Closed { .. } => break,
                }
            }
            Ok(out)
        }
        .await;
        self.close(peer, id, String::new(), 0);
        result
    }

    /// Aceptado: un primer `StreamData` vacío (ver [`Streams::accepted`]).
    fn send_accept(&self, peer: &str, id: u64) {
        self.manager.send_feature(
            peer,
            pb::Feature {
                kind: Some(F::StreamData(pb::StreamData {
                    stream_id: id,
                    data: Vec::new(),
                })),
            },
        );
    }

    /// Pantalla: pide permiso, arranca `wayvnc` y lo conecta al canal hasta
    /// que se cierre (o alguien pulse «Cortar»). `args`: [salida, "view"].
    async fn serve_vnc(
        self: Arc<Self>,
        peer: String,
        id: u64,
        rx: mpsc::UnboundedReceiver<Incoming>,
        args: Vec<String>,
    ) {
        let req = super::screen::VncRequest::parse(&args);
        let (output, view_only) = (req.output.clone(), req.view_only);
        let name = self
            .manager
            .peers()
            .into_iter()
            .find(|p| p.device_id == peer)
            .map(|p| p.device_name)
            .unwrap_or_else(|| peer.clone());
        if !self.screens.ask(&peer, &name, &output, view_only).await {
            tracing::info!(%peer, "pantalla denegada");
            self.close(
                &peer,
                id,
                "el otro PC no dio permiso para ver la pantalla".into(),
                1,
            );
            return;
        }
        let (wayvnc, stream) = match super::screen::Wayvnc::start(&req).await {
            Ok(started) => started,
            Err(err) => {
                tracing::info!(%peer, %err, "no se pudo compartir la pantalla");
                self.close(&peer, id, format!("{err:#}"), 1);
                return;
            }
        };
        tracing::info!(%peer, output, view_only, fps = req.fps, "pantalla compartida");
        self.send_accept(&peer, id);
        let (notice, cut) = self.screens.session_notice(&name, &output, view_only).await;
        self.screen_sessions
            .lock()
            .expect("mutex envenenado")
            .insert(
                (peer.clone(), id),
                ScreenSession {
                    ctl: wayvnc.ctl(),
                    notice,
                    name: name.clone(),
                    view_only,
                },
            );
        let (read, write) = stream.into_split();
        let this = self.clone();
        let pump_peer = peer.clone();
        let mut pumping =
            tokio::spawn(async move { this.pump(&pump_peer, id, rx, read, write).await });
        let cut_by_user = tokio::select! {
            _ = &mut pumping => false,
            Ok(()) = cut => true,
        };
        pumping.abort();
        self.screen_sessions
            .lock()
            .expect("mutex envenenado")
            .remove(&(peer.clone(), id));
        drop(wayvnc);
        self.screens.end_notice(notice).await;
        if cut_by_user {
            self.screens.revoke(&peer);
        } else {
            self.screens.touch(&peer, view_only);
        }
        tracing::info!(%peer, cut_by_user, "pantalla ya no compartida");
        let error = if cut_by_user {
            "el otro PC cortó la sesión".to_string()
        } else {
            String::new()
        };
        self.close(&peer, id, error, i32::from(cut_by_user));
    }

    /// Socket local para `kushare rsh` (y quien quiera un canal).
    pub fn serve_local(
        self: &Arc<Self>,
        resolve: impl Fn(&str) -> anyhow::Result<String> + Send + Sync + 'static,
    ) -> anyhow::Result<()> {
        let path = Self::socket_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path)?;
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        let this = self.clone();
        let resolve = Arc::new(resolve);
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    continue;
                };
                let this = this.clone();
                let resolve = resolve.clone();
                tokio::spawn(async move {
                    let (read, mut write) = sock.into_split();
                    let mut read = tokio::io::BufReader::new(read);
                    let mut line = String::new();
                    if read.read_line(&mut line).await.is_err() {
                        return;
                    }
                    let opened = serde_json::from_str::<LocalRequest>(&line)
                        .map_err(anyhow::Error::from)
                        .and_then(|req| {
                            let peer = resolve(&req.peer)?;
                            let wait = if req.service == "vnc" {
                                super::screen::ASK_TIMEOUT + std::time::Duration::from_secs(10)
                            } else {
                                std::time::Duration::from_secs(20)
                            };
                            let (id, rx) = this.open(&peer, &req.service, req.args)?;
                            Ok((peer, id, rx, wait))
                        });
                    let opened = match opened {
                        Ok((peer, id, mut rx, wait)) => {
                            match Self::accepted_within(&mut rx, wait).await {
                                Ok(()) => Ok((peer, id, rx)),
                                Err(e) => {
                                    this.close(&peer, id, String::new(), 0);
                                    Err(anyhow::anyhow!(e))
                                }
                            }
                        }
                        Err(e) => Err(e),
                    };
                    match opened {
                        Ok((peer, id, rx)) => {
                            if write.write_all(b"OK\n").await.is_err() {
                                this.close(&peer, id, String::new(), 0);
                                return;
                            }
                            // Hacia el cliente van tramas: [0][u32 largo][datos]
                            // y al final [1][u32 largo][i32 código][mensaje],
                            // para que `kushare rsh` salga con el código del otro lado.
                            let (mut pipe_r, pipe_w) = tokio::io::duplex(256 * 1024);
                            let forward = tokio::spawn(async move {
                                let mut buf = vec![0u8; DATA_CHUNK];
                                loop {
                                    let n = match pipe_r.read(&mut buf).await {
                                        Ok(0) | Err(_) => break,
                                        Ok(n) => n,
                                    };
                                    if write_frame(&mut write, 0, &buf[..n]).await.is_err() {
                                        break;
                                    }
                                }
                                write
                            });
                            let (error, code) = this.pump(&peer, id, rx, read, pipe_w).await;
                            this.close(&peer, id, String::new(), 0);
                            if let Ok(mut write) = forward.await {
                                let mut end = code.to_be_bytes().to_vec();
                                end.extend_from_slice(error.as_bytes());
                                let _ = write_frame(&mut write, 1, &end).await;
                                let _ = write.shutdown().await;
                            }
                        }
                        Err(err) => {
                            let _ = write
                                .write_all(
                                    format!("ERR {}\n", format!("{err:#}").replace('\n', " "))
                                        .as_bytes(),
                                )
                                .await;
                        }
                    }
                });
            }
        });
        Ok(())
    }
}

/// Trama del socket local hacia `kushare rsh`: tipo, largo (u32 BE) y datos.
async fn write_frame(
    w: &mut (impl AsyncWrite + Unpin),
    kind: u8,
    data: &[u8],
) -> std::io::Result<()> {
    let mut head = [0u8; 5];
    head[0] = kind;
    head[1..].copy_from_slice(&(data.len() as u32).to_be_bytes());
    w.write_all(&head).await?;
    w.write_all(data).await?;
    w.flush().await
}
