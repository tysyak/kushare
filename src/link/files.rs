//! Archivos por el enlace (pensado para PC ⇄ PC): trozos `FileChunk` en
//! orden por la conexión ya cifrada y autenticada del par emparejado, así
//! que no hace falta confirmar cada envío ni que el receptor tenga un puerto
//! abierto (va por el enlace que abrió cualquiera de los dos).
//!
//! Recepción: `<Descargas>/<nombre>.part` mientras llega; al final se
//! comprueba el SHA-256 y se renombra (con « (1)» si ya existe). Se avisa en
//! el escritorio y al emisor con `FileDone`.

use kushare_link::LinkManager;
use kushare_link::pb::{self, feature::Kind as F};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

/// Tamaño de cada trozo: grande para ir rápido por TCP, muy por debajo del
/// límite de 16 MiB por frame.
const CHUNK: usize = 256 * 1024;
/// Trozos que puede haber en la cola por delante (≈1 MiB): una notificación
/// u orden que llegue a mitad de un archivo espera como mucho eso.
const AHEAD: usize = 4;
/// Cuánto se espera la confirmación del receptor tras el último trozo
/// (la cola de salida puede llevar aún varios MB por delante).
const DONE_TIMEOUT: Duration = Duration::from_secs(120);

/// Lo que el escritorio debe avisar.
#[derive(Debug, Clone)]
pub enum FileEvent {
    /// Llegó un archivo completo de `peer`.
    Received {
        peer: String,
        path: PathBuf,
        index: u32,
        count: u32,
    },
    /// El otro lado confirmó todo el lote.
    Sent { peer: String, names: Vec<String> },
    /// Falló un envío o una recepción.
    Failed {
        peer: String,
        name: String,
        error: String,
    },
}

struct Incoming {
    peer: String,
    name: String,
    part: PathBuf,
    file: tokio::fs::File,
    hasher: Sha256,
    received: u64,
}

enum Job {
    Chunk(String, pb::FileChunk),
    Cancel(String, pb::FileCancel),
}

pub struct FileTransfers {
    manager: LinkManager,
    download_dir: PathBuf,
    jobs: mpsc::UnboundedSender<Job>,
    /// Envíos esperando `FileDone`, por `transfer_id`.
    waiting: Mutex<HashMap<u64, oneshot::Sender<pb::FileDone>>>,
    events: mpsc::UnboundedSender<FileEvent>,
    events_rx: Mutex<Option<mpsc::UnboundedReceiver<FileEvent>>>,
}

impl FileTransfers {
    pub fn start(manager: LinkManager, download_dir: PathBuf) -> Arc<Self> {
        let (jobs, jobs_rx) = mpsc::unbounded_channel();
        let (events, events_rx) = mpsc::unbounded_channel();
        let this = Arc::new(Self {
            manager,
            download_dir,
            jobs,
            waiting: Mutex::new(HashMap::new()),
            events,
            events_rx: Mutex::new(Some(events_rx)),
        });
        // Una sola tarea escribe: los trozos se procesan en el orden de llegada.
        tokio::spawn(this.clone().run_receiver(jobs_rx));
        this
    }

    /// Avisos para el escritorio (se toma una sola vez).
    pub fn take_events(&self) -> Option<mpsc::UnboundedReceiver<FileEvent>> {
        self.events_rx.lock().expect("mutex envenenado").take()
    }

    /// Mensaje de archivos del peer; `false` si no es de este módulo.
    pub fn on_remote(&self, peer: &str, kind: &F) -> bool {
        match kind {
            F::FileChunk(c) => {
                let _ = self.jobs.send(Job::Chunk(peer.to_string(), c.clone()));
            }
            F::FileCancel(c) => {
                let _ = self.jobs.send(Job::Cancel(peer.to_string(), c.clone()));
            }
            F::FileDone(d) => {
                if let Some(tx) = self
                    .waiting
                    .lock()
                    .expect("mutex envenenado")
                    .remove(&d.transfer_id)
                {
                    let _ = tx.send(d.clone());
                }
            }
            _ => return false,
        }
        true
    }

    /// Manda `paths` a `peer` en segundo plano; el resultado llega como
    /// [`FileEvent`]. Falla al momento si algún archivo no se puede leer.
    pub fn send(self: &Arc<Self>, peer: &str, paths: Vec<PathBuf>) -> anyhow::Result<()> {
        if paths.is_empty() {
            anyhow::bail!("no hay archivos que mandar");
        }
        if !self.manager.is_connected(peer) {
            anyhow::bail!("el dispositivo no está conectado");
        }
        for p in &paths {
            let meta = std::fs::metadata(p).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
            if !meta.is_file() {
                anyhow::bail!(
                    "{} no es un archivo (las carpetas aún no se pueden mandar)",
                    p.display()
                );
            }
        }
        let this = self.clone();
        let peer = peer.to_string();
        tokio::spawn(async move {
            let count = paths.len() as u32;
            let mut names = Vec::new();
            for (i, path) in paths.iter().enumerate() {
                let name = file_name(path);
                match this.send_one(&peer, path, i as u32 + 1, count).await {
                    Ok(saved) => names.push(saved),
                    Err(err) => {
                        tracing::warn!(?err, %name, "no se pudo mandar el archivo");
                        let _ = this.events.send(FileEvent::Failed {
                            peer: peer.clone(),
                            name,
                            error: format!("{err:#}"),
                        });
                        return;
                    }
                }
            }
            let _ = this.events.send(FileEvent::Sent { peer, names });
        });
        Ok(())
    }

    async fn send_one(
        &self,
        peer: &str,
        path: &Path,
        index: u32,
        count: u32,
    ) -> anyhow::Result<String> {
        let name = file_name(path);
        let mut file = tokio::fs::File::open(path).await?;
        let size = file.metadata().await?.len();
        let transfer_id = random_u64();
        let (tx, rx) = oneshot::channel();
        self.waiting
            .lock()
            .expect("mutex envenenado")
            .insert(transfer_id, tx);
        let forget = || {
            self.waiting
                .lock()
                .expect("mutex envenenado")
                .remove(&transfer_id);
        };

        let started = std::time::Instant::now();
        let mut hasher = Sha256::new();
        let mut offset = 0u64;
        let mut buf = vec![0u8; CHUNK];
        loop {
            // Llenar el trozo entero (read puede devolver menos).
            let mut filled = 0;
            while filled < CHUNK {
                let n = file.read(&mut buf[filled..]).await?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            let data = &buf[..filled];
            hasher.update(data);
            let last = offset + filled as u64 >= size || filled < CHUNK;
            let chunk = pb::FileChunk {
                transfer_id,
                name: name.clone(),
                size,
                offset,
                data: data.to_vec(),
                last,
                sha256: if last {
                    to_hex(&hasher.clone().finalize())
                } else {
                    String::new()
                },
                index,
                count,
            };
            let sent = self
                .manager
                .send_feature_paced(
                    peer,
                    pb::Feature {
                        kind: Some(F::FileChunk(chunk)),
                    },
                    AHEAD,
                )
                .await;
            if let Err(err) = sent {
                forget();
                return Err(err);
            }
            offset += filled as u64;
            if last {
                break;
            }
        }
        let done = match tokio::time::timeout(DONE_TIMEOUT, rx).await {
            Ok(Ok(done)) => done,
            _ => {
                forget();
                anyhow::bail!("el otro dispositivo no confirmó la recepción");
            }
        };
        if !done.ok {
            anyhow::bail!("{}", done.error);
        }
        let secs = started.elapsed().as_secs_f64().max(0.001);
        tracing::info!(
            %name,
            bytes = size,
            mib_s = format!("{:.1}", size as f64 / secs / 1048576.0),
            "archivo enviado"
        );
        Ok(if done.saved_as.is_empty() {
            name
        } else {
            done.saved_as
        })
    }

    async fn run_receiver(self: Arc<Self>, mut jobs: mpsc::UnboundedReceiver<Job>) {
        let mut open: HashMap<u64, Incoming> = HashMap::new();
        while let Some(job) = jobs.recv().await {
            match job {
                Job::Chunk(peer, chunk) => {
                    let id = chunk.transfer_id;
                    let name = chunk.name.clone();
                    if let Err(err) = self.on_chunk(&mut open, &peer, chunk).await {
                        tracing::warn!(?err, %name, "falló la recepción del archivo");
                        if let Some(inc) = open.remove(&id) {
                            drop(inc.file);
                            let _ = tokio::fs::remove_file(&inc.part).await;
                        }
                        self.reply(&peer, id, Err(format!("{err:#}")));
                        let _ = self.events.send(FileEvent::Failed {
                            peer,
                            name,
                            error: format!("{err:#}"),
                        });
                    }
                }
                Job::Cancel(peer, cancel) => {
                    if let Some(inc) = open.remove(&cancel.transfer_id)
                        && inc.peer == peer
                    {
                        drop(inc.file);
                        let _ = tokio::fs::remove_file(&inc.part).await;
                    }
                }
            }
        }
    }

    async fn on_chunk(
        &self,
        open: &mut HashMap<u64, Incoming>,
        peer: &str,
        chunk: pb::FileChunk,
    ) -> anyhow::Result<()> {
        let id = chunk.transfer_id;
        if chunk.offset == 0 && !open.contains_key(&id) {
            tokio::fs::create_dir_all(&self.download_dir).await?;
            let name = safe_name(&chunk.name);
            let part = unique_path(&self.download_dir, &format!("{name}.part"));
            let file = tokio::fs::File::create(&part).await?;
            open.insert(
                id,
                Incoming {
                    peer: peer.to_string(),
                    name,
                    part,
                    file,
                    hasher: Sha256::new(),
                    received: 0,
                },
            );
        }
        let Some(inc) = open.get_mut(&id) else {
            // Un trozo de un envío que no empezó aquí (p. ej. reinicio a medias).
            anyhow::bail!("trozo de un envío desconocido");
        };
        if inc.peer != peer || chunk.offset != inc.received {
            anyhow::bail!("trozo fuera de orden");
        }
        inc.file.write_all(&chunk.data).await?;
        inc.hasher.update(&chunk.data);
        inc.received += chunk.data.len() as u64;
        if !chunk.last {
            return Ok(());
        }
        let inc = open.remove(&id).expect("recién consultado");
        let Incoming {
            name,
            part,
            mut file,
            hasher,
            received,
            ..
        } = inc;
        file.flush().await?;
        drop(file);
        let digest = to_hex(&hasher.finalize());
        if received != chunk.size || !digest.eq_ignore_ascii_case(&chunk.sha256) {
            let _ = tokio::fs::remove_file(&part).await;
            anyhow::bail!("el archivo llegó dañado (tamaño o SHA-256 distinto)");
        }
        let final_path = unique_path(&self.download_dir, &name);
        tokio::fs::rename(&part, &final_path).await?;
        tracing::info!(path = %final_path.display(), bytes = received, "archivo recibido");
        let saved_as = file_name(&final_path);
        self.reply(peer, id, Ok(saved_as));
        let _ = self.events.send(FileEvent::Received {
            peer: peer.to_string(),
            path: final_path,
            index: chunk.index,
            count: chunk.count,
        });
        Ok(())
    }

    fn reply(&self, peer: &str, transfer_id: u64, result: Result<String, String>) {
        let (ok, error, saved_as) = match result {
            Ok(saved) => (true, String::new(), saved),
            Err(e) => (false, e, String::new()),
        };
        self.manager.send_feature(
            peer,
            pb::Feature {
                kind: Some(F::FileDone(pb::FileDone {
                    transfer_id,
                    ok,
                    error,
                    saved_as,
                })),
            },
        );
    }
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_u64() -> u64 {
    let mut buf = [0u8; 8];
    // Sin aleatoriedad del sistema, la hora basta para distinguir envíos.
    if getrandom::fill(&mut buf).is_err() {
        return std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
    }
    u64::from_le_bytes(buf)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archivo".into())
}

/// Nombre que manda el otro lado, sin carpetas ni trucos (`..`, `/`, ocultos
/// raros): siempre queda dentro de Descargas.
fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .trim_start_matches('.')
        .to_string();
    if cleaned.is_empty() {
        "archivo".into()
    } else {
        cleaned
    }
}

/// `dir/name`, o `dir/name (1).ext`, `(2)`… si ya existe.
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let path = Path::new(name);
    let (stem, ext) = match (path.file_stem(), path.extension()) {
        (Some(s), Some(e)) => (
            s.to_string_lossy().into_owned(),
            format!(".{}", e.to_string_lossy()),
        ),
        _ => (name.to_string(), String::new()),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("siempre hay un nombre libre")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_name_never_leaves_downloads() {
        assert_eq!(safe_name("../../.bashrc"), "bashrc");
        assert_eq!(safe_name("/etc/passwd"), "passwd");
        assert_eq!(safe_name("a\\b\\c.txt"), "c.txt");
        assert_eq!(safe_name(".."), "archivo");
        assert_eq!(safe_name(""), "archivo");
        assert_eq!(safe_name("foto 1.jpg"), "foto 1.jpg");
    }

    #[test]
    fn unique_path_adds_a_counter() {
        let dir = std::env::temp_dir().join(format!("kushare-files-{}", random_u64()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_path(&dir, "a.txt"), dir.join("a.txt"));
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        assert_eq!(unique_path(&dir, "a.txt"), dir.join("a (1).txt"));
        std::fs::write(dir.join("a (1).txt"), b"x").unwrap();
        assert_eq!(unique_path(&dir, "a.txt"), dir.join("a (2).txt"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
