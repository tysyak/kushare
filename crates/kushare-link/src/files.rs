//! Envío de archivos por el enlace (`FileChunk` → `FileDone`), compartido
//! por el PC y la app de Android: trozos en orden por la conexión cifrada y
//! autenticada del par emparejado. El receptor (PC) guarda en `.part`,
//! comprueba el SHA-256 y contesta con `FileDone`.

use crate::LinkManager;
use crate::pb::{self, feature::Kind as F};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

/// Tamaño de cada trozo: grande para ir rápido por TCP, muy por debajo del
/// límite de 16 MiB por frame.
pub const CHUNK: usize = 256 * 1024;
/// Trozos que puede haber en la cola por delante (≈1 MiB): una notificación
/// u orden que llegue a mitad de un archivo espera como mucho eso.
pub const AHEAD: usize = 4;
/// Cuánto se espera la confirmación del receptor tras el último trozo
/// (la cola de salida puede llevar aún varios MB por delante).
pub const DONE_TIMEOUT: Duration = Duration::from_secs(120);

/// Cómo mandar un archivo con [`FileSender::send_path`].
#[derive(Debug, Clone, Copy)]
pub struct SendOptions<'a> {
    /// Nombre con que guardarlo (`None` = el del archivo).
    pub name: Option<&'a str>,
    /// Carpeta de destino en el explorador del teléfono ("" = Descargas).
    pub dest_dir: &'a str,
    /// Posición en el lote (1..=count).
    pub index: u32,
    pub count: u32,
}

impl Default for SendOptions<'_> {
    fn default() -> Self {
        Self {
            name: None,
            dest_dir: "",
            index: 1,
            count: 1,
        }
    }
}

/// Envíos esperando su `FileDone`.
#[derive(Default)]
pub struct FileSender {
    waiting: Mutex<HashMap<u64, oneshot::Sender<pb::FileDone>>>,
}

impl FileSender {
    pub fn new() -> Self {
        Self::default()
    }

    /// Entrega un `FileDone` recibido; `true` si era de un envío nuestro.
    pub fn on_done(&self, done: &pb::FileDone) -> bool {
        match self
            .waiting
            .lock()
            .expect("mutex envenenado")
            .remove(&done.transfer_id)
        {
            Some(tx) => {
                let _ = tx.send(done.clone());
                true
            }
            None => false,
        }
    }

    /// Manda un archivo y espera la confirmación. Devuelve el nombre con
    /// que lo guardó el receptor. `progress` recibe los bytes enviados tras
    /// cada trozo.
    pub async fn send_path(
        &self,
        manager: &LinkManager,
        peer: &str,
        path: &Path,
        opts: &SendOptions<'_>,
        mut progress: impl FnMut(u64, u64),
    ) -> anyhow::Result<String> {
        let SendOptions {
            name,
            dest_dir,
            index,
            count,
        } = *opts;
        let name = name
            .filter(|n| !n.is_empty())
            .map(safe_name)
            .unwrap_or_else(|| file_name(path));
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
                let n = match file.read(&mut buf[filled..]).await {
                    Ok(n) => n,
                    Err(e) => {
                        forget();
                        return Err(e.into());
                    }
                };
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
                dest_dir: dest_dir.to_string(),
            };
            let sent = manager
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
            progress(offset, size);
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
}

/// Un archivo que llegó entero.
#[derive(Debug, Clone)]
pub struct Received {
    pub path: PathBuf,
    pub saved_as: String,
    pub index: u32,
    pub count: u32,
}

struct Incoming {
    peer: String,
    name: String,
    dir: PathBuf,
    part: PathBuf,
    file: tokio::fs::File,
    hasher: Sha256,
    received: u64,
}

/// Recepción de `FileChunk`: `<carpeta>/<nombre>.part` mientras llega; al
/// final se comprueba tamaño y SHA-256 y se renombra (« (1)» si ya existe).
/// Los trozos deben llegar en orden: usarlo desde una sola tarea.
#[derive(Default)]
pub struct FileReceiver {
    open: HashMap<u64, Incoming>,
}

impl FileReceiver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Procesa un trozo. `dir_for` elige la carpeta con el primer trozo de
    /// cada archivo (y puede rechazarlo). Devuelve el archivo si era el
    /// último trozo. Si falla, el `.part` ya está borrado: contestar con
    /// [`done_feature`] y el error.
    pub async fn on_chunk(
        &mut self,
        peer: &str,
        chunk: &pb::FileChunk,
        dir_for: impl FnOnce(&pb::FileChunk) -> anyhow::Result<PathBuf>,
    ) -> anyhow::Result<Option<Received>> {
        let id = chunk.transfer_id;
        let result = self.chunk_inner(peer, chunk, dir_for).await;
        if result.is_err()
            && let Some(inc) = self.open.remove(&id)
        {
            drop(inc.file);
            let _ = tokio::fs::remove_file(&inc.part).await;
        }
        result
    }

    async fn chunk_inner(
        &mut self,
        peer: &str,
        chunk: &pb::FileChunk,
        dir_for: impl FnOnce(&pb::FileChunk) -> anyhow::Result<PathBuf>,
    ) -> anyhow::Result<Option<Received>> {
        let id = chunk.transfer_id;
        if chunk.offset == 0 && !self.open.contains_key(&id) {
            let dir = dir_for(chunk)?;
            tokio::fs::create_dir_all(&dir).await?;
            let name = safe_name(&chunk.name);
            let part = unique_path(&dir, &format!("{name}.part"));
            let file = tokio::fs::File::create(&part).await?;
            self.open.insert(
                id,
                Incoming {
                    peer: peer.to_string(),
                    name,
                    dir,
                    part,
                    file,
                    hasher: Sha256::new(),
                    received: 0,
                },
            );
        }
        let Some(inc) = self.open.get_mut(&id) else {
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
            return Ok(None);
        }
        let Incoming {
            name,
            dir,
            part,
            mut file,
            hasher,
            received,
            ..
        } = self.open.remove(&id).expect("recién consultado");
        file.flush().await?;
        drop(file);
        let digest = to_hex(&hasher.finalize());
        if received != chunk.size || !digest.eq_ignore_ascii_case(&chunk.sha256) {
            let _ = tokio::fs::remove_file(&part).await;
            anyhow::bail!("el archivo llegó dañado (tamaño o SHA-256 distinto)");
        }
        let final_path = unique_path(&dir, &name);
        tokio::fs::rename(&part, &final_path).await?;
        tracing::info!(path = %final_path.display(), bytes = received, "archivo recibido");
        Ok(Some(Received {
            saved_as: file_name(&final_path),
            path: final_path,
            index: chunk.index,
            count: chunk.count,
        }))
    }

    /// El emisor canceló: borrar el `.part`.
    pub async fn on_cancel(&mut self, peer: &str, cancel: &pb::FileCancel) {
        let mine = self
            .open
            .get(&cancel.transfer_id)
            .is_some_and(|inc| inc.peer == peer);
        if mine && let Some(inc) = self.open.remove(&cancel.transfer_id) {
            drop(inc.file);
            let _ = tokio::fs::remove_file(&inc.part).await;
        }
    }
}

/// Respuesta `FileDone` para el emisor.
pub fn done_feature(transfer_id: u64, result: Result<&str, String>) -> pb::Feature {
    let (ok, error, saved_as) = match result {
        Ok(saved) => (true, String::new(), saved.to_string()),
        Err(e) => (false, e, String::new()),
    };
    pb::Feature {
        kind: Some(F::FileDone(pb::FileDone {
            transfer_id,
            ok,
            error,
            saved_as,
        })),
    }
}

/// `dir/name`, o `dir/name (1).ext`, `(2)`… si ya existe.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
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

/// Nombre sin carpetas de una ruta.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| safe_name(&n.to_string_lossy()))
        .unwrap_or_else(|| "archivo".into())
}

/// Nombre seguro para guardar: sin carpetas, sin `..`, sin caracteres de
/// control, no vacío y como mucho 200 bytes.
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut clean: String = base
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .trim_start_matches('.')
        .to_string();
    if clean.is_empty() {
        clean = "archivo".into();
    }
    while clean.len() > 200 {
        clean.pop();
    }
    clean
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn random_u64() -> u64 {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_name_strips_paths_and_dots() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\a\\b.txt"), "b.txt");
        assert_eq!(safe_name("..."), "archivo");
        assert_eq!(safe_name(".bashrc"), "bashrc");
        assert_eq!(safe_name("foto 1.jpg"), "foto 1.jpg");
        assert_eq!(safe_name("a\nb"), "ab");
    }
}
