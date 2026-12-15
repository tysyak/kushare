//! La pantalla del teléfono en el PC (como scrcpy).
//!
//! El teléfono captura su pantalla (MediaProjection) y manda H.264 Annex-B
//! en `ScreenVideo` (modo «phone») por el enlace de datos Wi-Fi. El daemon
//! se lo pasa al visor (`kushare-gui --phone-screen`) por un socket local
//! (`$XDG_RUNTIME_DIR/kushare/phone-screen.sock`, 0600) y le devuelve al
//! teléfono los toques y teclas del visor (`TouchInput`/`KeyInput`).
//!
//! Protocolo del socket:
//! - visor → daemon: una línea JSON [`ViewerRequest`]; luego líneas JSON
//!   [`ViewerInput`].
//! - daemon → visor: `OK\n` o `ERR <motivo>\n`; luego tramas
//!   `[tipo u8][u32 BE largo][datos]`: tipo 0 = vídeo
//!   (`[u32 ancho][u32 alto][u8 clave][H.264…]`), tipo 1 = fin (motivo).

use kushare_link::LinkManager;
use kushare_link::pb::{self, feature::Kind as F};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

pub const MODE: &str = "phone";

/// Lo que pide el visor al conectarse.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct ViewerRequest {
    pub peer: String,
    /// calidad | equilibrado | velocidad.
    #[serde(default)]
    pub profile: String,
}

/// Entrada del visor hacia el teléfono.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewerInput {
    Touch {
        action: String,
        x: f32,
        y: f32,
        #[serde(default)]
        dx: f32,
        #[serde(default)]
        dy: f32,
    },
    Key {
        #[serde(default)]
        key: String,
        #[serde(default)]
        text: String,
    },
}

/// (lado largo máximo, bit/s, fps) según el perfil.
pub fn profile_params(profile: &str) -> (u32, u32, u32) {
    match profile {
        "calidad" | "quality" => (1920, 10_000_000, 60),
        "velocidad" | "speed" => (960, 1_500_000, 24),
        _ => (1280, 4_000_000, 30),
    }
}

enum Out {
    Video {
        width: u32,
        height: u32,
        key: bool,
        data: Vec<u8>,
    },
    Ended(String),
}

struct Session {
    peer: String,
    tx: mpsc::Sender<Out>,
}

pub struct PhoneScreen {
    manager: LinkManager,
    session: Mutex<Option<Session>>,
}

impl PhoneScreen {
    pub fn new(manager: LinkManager) -> Arc<Self> {
        Arc::new(Self {
            manager,
            session: Mutex::new(None),
        })
    }

    pub fn socket_path() -> PathBuf {
        super::streams::Streams::socket_path().with_file_name("phone-screen.sock")
    }

    fn send(&self, peer: &str, kind: F) {
        self.manager
            .send_feature(peer, pb::Feature { kind: Some(kind) });
    }

    /// Mensajes del teléfono del modo «phone»; `false` si no son de aquí.
    pub fn on_remote(&self, peer: &str, kind: &F) -> bool {
        match kind {
            F::ScreenVideo(v) if v.mode == MODE => {
                let tx = self
                    .session
                    .lock()
                    .expect("mutex envenenado")
                    .as_ref()
                    .filter(|s| s.peer == peer)
                    .map(|s| s.tx.clone());
                let Some(tx) = tx else {
                    // Vídeo sin visor: que pare.
                    self.send(
                        peer,
                        F::ScreenVideoStop(pb::ScreenVideoStop { mode: MODE.into() }),
                    );
                    return true;
                };
                let sent = tx
                    .try_send(Out::Video {
                        width: v.width,
                        height: v.height,
                        key: v.keyframe,
                        data: v.data.clone(),
                    })
                    .is_ok();
                // Si el visor va atrasado se descarta y se pide un clave.
                self.send(
                    peer,
                    F::ScreenVideoAck(pb::ScreenVideoAck {
                        mode: MODE.into(),
                        seq: v.seq,
                        want_keyframe: !sent,
                    }),
                );
                true
            }
            F::ScreenVideoState(s) if s.mode == MODE => {
                if !s.active {
                    let session = self.session.lock().expect("mutex envenenado");
                    if let Some(session) = session.as_ref().filter(|x| x.peer == peer) {
                        let _ = session.tx.try_send(Out::Ended(s.error.clone()));
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// El teléfono se desconectó.
    pub fn peer_gone(&self, peer: &str) {
        let session = self.session.lock().expect("mutex envenenado");
        if let Some(s) = session.as_ref().filter(|s| s.peer == peer) {
            let _ =
                s.tx.try_send(Out::Ended("se perdió la conexión con el teléfono".into()));
        }
    }

    /// Escucha en el socket local de los visores.
    pub fn serve(
        self: &Arc<Self>,
        features: Arc<super::features::Features>,
        resolve: impl Fn(&str) -> anyhow::Result<String> + Send + Sync + 'static,
    ) -> anyhow::Result<()> {
        let path = Self::socket_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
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
                let (this, resolve, features) = (this.clone(), resolve.clone(), features.clone());
                tokio::spawn(async move {
                    if let Err(err) = this.viewer(sock, &features, &*resolve).await {
                        tracing::debug!(%err, "visor de la pantalla del teléfono");
                    }
                });
            }
        });
        Ok(())
    }

    async fn viewer(
        &self,
        sock: tokio::net::UnixStream,
        features: &super::features::Features,
        resolve: &(dyn Fn(&str) -> anyhow::Result<String> + Send + Sync),
    ) -> anyhow::Result<()> {
        let (read, mut write) = sock.into_split();
        let mut read = tokio::io::BufReader::new(read);
        let mut line = String::new();
        read.read_line(&mut line).await?;
        let req: ViewerRequest = serde_json::from_str(&line)?;
        let peer = match resolve(&req.peer) {
            Ok(p) => p,
            Err(e) => {
                write.write_all(format!("ERR {e}\n").as_bytes()).await?;
                return Ok(());
            }
        };
        // El vídeo solo cabe por Wi-Fi: se abre el enlace de datos.
        features.ensure_bulk(&peer).await;
        if !self.manager.has_bulk(&peer) {
            let msg = kushare_i18n::t("daemon.phone_screen_needs_wifi");
            write.write_all(format!("ERR {msg}\n").as_bytes()).await?;
            return Ok(());
        }
        let (tx, mut rx) = mpsc::channel(6);
        // Un visor a la vez: el anterior se cierra.
        if let Some(old) = self
            .session
            .lock()
            .expect("mutex envenenado")
            .replace(Session {
                peer: peer.clone(),
                tx: tx.clone(),
            })
        {
            let _ = old.tx.try_send(Out::Ended("se abrió otro visor".into()));
        }
        let (max_size, bitrate, fps) = profile_params(&req.profile);
        self.send(
            &peer,
            F::ScreenVideoStart(pb::ScreenVideoStart {
                mode: MODE.into(),
                max_size,
                bitrate,
                fps,
                ..Default::default()
            }),
        );
        tracing::info!(%peer, profile = %req.profile, "pantalla del teléfono pedida");
        write.write_all(b"OK\n").await?;
        let mut line = String::new();
        let reason = loop {
            tokio::select! {
                out = rx.recv() => match out {
                    Some(Out::Video { width, height, key, data }) => {
                        let mut payload = Vec::with_capacity(data.len() + 9);
                        payload.extend_from_slice(&width.to_be_bytes());
                        payload.extend_from_slice(&height.to_be_bytes());
                        payload.push(key as u8);
                        payload.extend_from_slice(&data);
                        if write_frame(&mut write, 0, &payload).await.is_err() {
                            break String::new();
                        }
                    }
                    Some(Out::Ended(reason)) => {
                        let _ = write_frame(&mut write, 1, reason.as_bytes()).await;
                        break reason;
                    }
                    None => break String::new(),
                },
                n = read.read_line(&mut line) => {
                    match n {
                        Ok(0) | Err(_) => break String::new(),
                        Ok(_) => {}
                    }
                    if let Ok(input) = serde_json::from_str::<ViewerInput>(&line) {
                        self.input(&peer, input);
                    }
                    line.clear();
                }
            }
        };
        // Solo si sigue siendo la sesión actual (no la sustituyó otro visor).
        let mut session = self.session.lock().expect("mutex envenenado");
        if session.as_ref().is_some_and(|s| s.tx.same_channel(&tx)) {
            *session = None;
            drop(session);
            self.send(
                &peer,
                F::ScreenVideoStop(pb::ScreenVideoStop { mode: MODE.into() }),
            );
        }
        tracing::info!(%peer, %reason, "pantalla del teléfono: fin");
        Ok(())
    }

    fn input(&self, peer: &str, input: ViewerInput) {
        let kind = match input {
            ViewerInput::Touch {
                action,
                x,
                y,
                dx,
                dy,
            } => F::TouchInput(pb::TouchInput {
                action,
                x,
                y,
                dx,
                dy,
            }),
            ViewerInput::Key { key, text } => F::KeyInput(pb::KeyInput {
                text,
                key,
                modifiers: Vec::new(),
            }),
        };
        self.send(peer, kind);
    }
}

async fn write_frame(
    w: &mut (impl tokio::io::AsyncWrite + Unpin),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_input_json() {
        let t: ViewerInput =
            serde_json::from_str(r#"{"touch":{"action":"tap","x":0.5,"y":0.25}}"#).unwrap();
        assert!(
            matches!(t, ViewerInput::Touch { ref action, x, .. } if action == "tap" && x == 0.5)
        );
        let k: ViewerInput = serde_json::from_str(r#"{"key":{"key":"back"}}"#).unwrap();
        assert!(matches!(k, ViewerInput::Key { ref key, .. } if key == "back"));
    }

    #[test]
    fn profiles() {
        assert_eq!(profile_params("velocidad").0, 960);
        assert_eq!(profile_params("lo que sea"), (1280, 4_000_000, 30));
    }
}
