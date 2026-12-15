//! Carpetas sincronizadas con otro PC (`~/.config/kushare/syncs.toml`):
//! pares carpeta local ↔ carpeta compartida del otro PC, copiados con
//! `rsync -a` por un canal del enlace (`rsync -e "kushare rsh"`).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncJob {
    /// device_id del otro PC.
    pub peer: String,
    /// Nombre del otro PC al crearlo (solo para mostrar).
    #[serde(default)]
    pub peer_name: String,
    pub local: PathBuf,
    /// Ruta dentro de sus carpetas compartidas: `<compartida>[/sub]`.
    pub remote: String,
    /// `true`: del otro PC a este; `false`: de este al otro.
    #[serde(default)]
    pub pull: bool,
    /// Borrar en el destino lo que ya no está en el origen.
    #[serde(default)]
    pub delete: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default, rename = "sync")]
    jobs: Vec<SyncJob>,
}

fn config_path() -> anyhow::Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", "kushare")
        .ok_or_else(|| anyhow::anyhow!("no se pudo determinar el directorio HOME"))?;
    Ok(dirs.config_dir().join("syncs.toml"))
}

pub fn list() -> Vec<SyncJob> {
    config_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| toml::from_str::<File>(&s).ok())
        .map(|f| f.jobs)
        .unwrap_or_default()
}

fn save(jobs: Vec<SyncJob>) -> anyhow::Result<()> {
    let path = config_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, toml::to_string_pretty(&File { jobs })?)?;
    Ok(())
}

/// Añade un par; vuelve su número (desde 1).
pub fn add(job: SyncJob) -> anyhow::Result<usize> {
    if job.remote.trim_matches('/').is_empty() || job.remote.contains("..") {
        anyhow::bail!(
            "la carpeta remota debe ser una carpeta compartida (p. ej. «Musica» o «Musica/2026»)"
        );
    }
    let mut jobs = list();
    jobs.push(job);
    let n = jobs.len();
    save(jobs)?;
    Ok(n)
}

pub fn remove(index: usize) -> anyhow::Result<SyncJob> {
    let mut jobs = list();
    if index == 0 || index > jobs.len() {
        anyhow::bail!("no hay sincronización número {index} (ver `kushare sync`)");
    }
    let job = jobs.remove(index - 1);
    save(jobs)?;
    Ok(job)
}

/// La orden de rsync para un par: `-a --partial`, por el enlace con
/// `kushare rsh`, con barra final para copiar el contenido de la carpeta.
pub fn rsync_command(job: &SyncJob, kushare: &std::path::Path) -> std::process::Command {
    let local = format!("{}/", job.local.display().to_string().trim_end_matches('/'));
    let remote = format!("{}:{}/", job.peer, job.remote.trim_matches('/'));
    let (src, dst) = if job.pull {
        (remote, local)
    } else {
        (local, remote)
    };
    let mut cmd = std::process::Command::new("rsync");
    cmd.args(["-a", "--partial", "-h", "--info=stats1,progress2"]);
    if job.delete {
        cmd.arg("--delete");
    }
    cmd.arg("-e")
        .arg(format!("{} rsh", kushare.display()))
        .arg(src)
        .arg(dst);
    cmd
}

/// Carpetas de primer nivel que comparte `peer` (`rsync --list-only`).
pub async fn remote_shares(peer: &str) -> anyhow::Result<Vec<String>> {
    let exe = std::env::current_exe()?;
    let out = tokio::process::Command::new("rsync")
        .arg("--list-only")
        .arg("-e")
        .arg(format!("{} rsh", exe.display()))
        .arg(format!("{peer}:"))
        .output()
        .await?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let first = err
            .lines()
            .find(|l| !l.starts_with("rsync error") && !l.trim().is_empty())
            .unwrap_or("rsync falló");
        anyhow::bail!("{}", first.trim_start_matches("Error: "));
    }
    Ok(list_only_dirs(&String::from_utf8_lossy(&out.stdout)))
}

/// Ejecuta un par desde el daemon (botón de la GUI) y avisa del resultado.
pub async fn run_and_notify(job: SyncJob) {
    let exe = std::env::current_exe().unwrap_or_else(|_| "kushare".into());
    let mut cmd: tokio::process::Command = rsync_command(&job, &exe).into();
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let arrow = if job.pull { "←" } else { "→" };
    let what = format!(
        "{} {arrow} {}:{}",
        job.local
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default(),
        job.peer_name.trim_start_matches("kushare @ "),
        job.remote
    );
    let body = match cmd.output().await {
        Ok(out) if out.status.success() => {
            let stats = String::from_utf8_lossy(&out.stdout);
            let size = stats
                .lines()
                .find(|l| l.starts_with("sent "))
                .unwrap_or_default()
                .to_string();
            kushare_i18n::tf("daemon.sync_done", &[("what", &what), ("stats", &size)])
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr);
            let first = err
                .lines()
                .find(|l| !l.trim().is_empty() && !l.starts_with("rsync error"))
                .unwrap_or("rsync falló")
                .to_string();
            kushare_i18n::tf("daemon.sync_failed", &[("what", &what), ("error", &first)])
        }
        Err(e) => kushare_i18n::tf("daemon.sync_failed", &[("what", &what), ("error", &e)]),
    };
    tracing::info!(%body, "sincronización");
    if let Ok(notifier) = kushare_tray::Notifier::connect().await {
        let _ = notifier.notify("kushare", &body).await;
    }
}

/// Carpetas de la salida de `rsync --list-only`, p. ej.
/// «drwxr-xr-x          4,096 2026/12/15 11:21:00 Mis fotos».
fn list_only_dirs(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter(|l| l.starts_with('d'))
        .filter_map(|l| {
            // Permisos, tamaño, fecha y hora; el resto es el nombre.
            let mut rest = l;
            for _ in 0..4 {
                rest = rest.trim_start().split_once(char::is_whitespace)?.1;
            }
            Some(rest.trim_start().to_string())
        })
        .filter(|n| n != "." && !n.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsync_command_direction() {
        let job = SyncJob {
            peer: "c03c317bd9ab2dc2".into(),
            peer_name: "REIMU9".into(),
            local: "/home/u/Música".into(),
            remote: "Musica/".into(),
            pull: false,
            delete: true,
        };
        let args: Vec<String> = rsync_command(&job, std::path::Path::new("/usr/bin/kushare"))
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"--delete".to_string()));
        assert_eq!(args[args.len() - 2], "/home/u/Música/");
        assert_eq!(args[args.len() - 1], "c03c317bd9ab2dc2:Musica/");
        let pull = SyncJob {
            pull: true,
            delete: false,
            ..job
        };
        let args: Vec<String> = rsync_command(&pull, std::path::Path::new("k"))
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!args.contains(&"--delete".to_string()));
        assert_eq!(args[args.len() - 2], "c03c317bd9ab2dc2:Musica/");
    }

    #[test]
    fn list_only_keeps_folder_names_with_spaces() {
        let listing = "drwxr-xr-x          4,096 2026/12/15 11:21:00 .\n\
drwxr-xr-x          4,096 2026/12/15 11:21:00 Mis fotos\n\
-rw-r--r--             12 2026/12/15 11:21:00 nota.txt\n\
drwxr-xr-x          4,096 2026/12/15 11:21:00 Docs\n";
        assert_eq!(list_only_dirs(listing), vec!["Mis fotos", "Docs"]);
    }
}
