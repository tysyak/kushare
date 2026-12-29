//! Archivos por el enlace: trozos `FileChunk` en orden por la conexión ya
//! cifrada y autenticada del par emparejado, así que no hace falta confirmar
//! cada envío ni que el receptor tenga un puerto abierto (va por el enlace
//! que abrió cualquiera de los dos). Sirve entre PCs, para lo que comparte
//! el teléfono (*Compartir → Enviar al PC*) y para su explorador de archivos
//! (subidas con carpeta de destino, descargas con `FsGet`).
//!
//! Recepción: `<Descargas>/<nombre>.part` mientras llega; al final se
//! comprueba el SHA-256 y se renombra (con « (1)» si ya existe). Se avisa en
//! el escritorio y al emisor con `FileDone`. El emisor y el receptor están
//! en `kushare_link::files` (los comparte la app de Android).

use kushare_link::LinkManager;
use kushare_link::files::{FileReceiver, FileSender, SendOptions, done_feature, file_name};
use kushare_link::pb::{self, feature::Kind as F};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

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

enum Job {
    Chunk(String, pb::FileChunk),
    Cancel(String, pb::FileCancel),
}

pub struct FileTransfers {
    manager: LinkManager,
    download_dir: PathBuf,
    jobs: mpsc::UnboundedSender<Job>,
    /// Envíos esperando `FileDone`.
    sender: FileSender,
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
            sender: FileSender::new(),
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

    /// Avisar de un fallo que no vino de un envío (p. ej. una descarga del
    /// explorador que el teléfono no pudo hacer).
    pub fn report_failure(&self, peer: &str, name: &str, error: &str) {
        let _ = self.events.send(FileEvent::Failed {
            peer: peer.to_string(),
            name: name.to_string(),
            error: error.to_string(),
        });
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
                self.sender.on_done(d);
            }
            _ => return false,
        }
        true
    }

    /// Manda `paths` a `peer` en segundo plano; el resultado llega como
    /// [`FileEvent`]. Falla al momento si algún archivo no se puede leer.
    pub fn send(self: &Arc<Self>, peer: &str, paths: Vec<PathBuf>) -> anyhow::Result<()> {
        self.send_to(peer, paths, String::new())
    }

    /// Como [`send`](Self::send), a la carpeta `dest_dir` del explorador de
    /// archivos del teléfono ("" = Descargas).
    pub fn send_to(
        self: &Arc<Self>,
        peer: &str,
        paths: Vec<PathBuf>,
        dest_dir: String,
    ) -> anyhow::Result<()> {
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
                let opts = SendOptions {
                    dest_dir: &dest_dir,
                    index: i as u32 + 1,
                    count,
                    ..Default::default()
                };
                let sent = this
                    .sender
                    .send_path(&this.manager, &peer, path, &opts, |_, _| {})
                    .await;
                match sent {
                    Ok(saved) => names.push(saved),
                    Err(err) => {
                        tracing::warn!(?err, %name, "no se pudo mandar el archivo");
                        this.report_failure(&peer, &name, &format!("{err:#}"));
                        return;
                    }
                }
            }
            let _ = this.events.send(FileEvent::Sent { peer, names });
        });
        Ok(())
    }

    async fn run_receiver(self: Arc<Self>, mut jobs: mpsc::UnboundedReceiver<Job>) {
        let mut receiver = FileReceiver::new();
        while let Some(job) = jobs.recv().await {
            match job {
                Job::Chunk(peer, chunk) => {
                    let dir = self.download_dir.clone();
                    match receiver.on_chunk(&peer, &chunk, |_| Ok(dir)).await {
                        Ok(None) => {}
                        Ok(Some(got)) => {
                            self.manager.send_feature(
                                &peer,
                                done_feature(chunk.transfer_id, Ok(&got.saved_as)),
                            );
                            let _ = self.events.send(FileEvent::Received {
                                peer,
                                path: got.path,
                                index: got.index,
                                count: got.count,
                            });
                        }
                        Err(err) => {
                            tracing::warn!(?err, name = %chunk.name, "falló la recepción del archivo");
                            let error = format!("{err:#}");
                            self.manager.send_feature(
                                &peer,
                                done_feature(chunk.transfer_id, Err(error.clone())),
                            );
                            self.report_failure(&peer, &chunk.name, &error);
                        }
                    }
                }
                Job::Cancel(peer, cancel) => receiver.on_cancel(&peer, &cancel).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use kushare_link::files::{safe_name, unique_path};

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
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        assert_eq!(unique_path(dir, "a.txt"), dir.join("a.txt"));
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        assert_eq!(unique_path(dir, "a.txt"), dir.join("a (1).txt"));
        std::fs::write(dir.join("a (1).txt"), b"x").unwrap();
        assert_eq!(unique_path(dir, "a.txt"), dir.join("a (2).txt"));
    }
}
