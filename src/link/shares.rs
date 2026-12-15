//! Carpetas que este PC comparte con los otros PCs emparejados
//! (`~/.config/kushare/shares.toml`) y la jaula en la que se sirven.
//!
//! Lo que pide el otro PC (SFTP para explorar/montar, `rsync --server` para
//! sincronizar) se ejecuta con bubblewrap: sin red, con `/usr` de solo
//! lectura para los programas y, como único sistema de archivos con datos,
//! `/kushare/<nombre>` → cada carpeta compartida (de solo lectura salvo que
//! se haya compartido con `--rw`). Sin carpetas compartidas no se sirve nada.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Dónde ve el otro PC las carpetas compartidas.
pub const JAIL_ROOT: &str = "/kushare";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Share {
    /// Nombre con el que la ve el otro PC (`/kushare/<nombre>`).
    pub name: String,
    pub path: PathBuf,
    /// ¿Puede escribir el otro PC?
    #[serde(default)]
    pub writable: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default, rename = "share")]
    shares: Vec<Share>,
}

fn config_path() -> anyhow::Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", "kushare")
        .ok_or_else(|| anyhow::anyhow!("no se pudo determinar el directorio HOME"))?;
    Ok(dirs.config_dir().join("shares.toml"))
}

/// Las carpetas compartidas (se lee cada vez: la CLI edita el archivo).
pub fn list() -> Vec<Share> {
    config_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| toml::from_str::<File>(&s).ok())
        .map(|f| f.shares)
        .unwrap_or_default()
}

fn save(shares: Vec<Share>) -> anyhow::Result<()> {
    let path = config_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, toml::to_string_pretty(&File { shares })?)?;
    Ok(())
}

/// Nombre válido para `/kushare/<nombre>`: sin barras ni `.`/`..`.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(char::is_control)
}

/// Comparte `path` (con `name`, o el nombre de la carpeta). Vuelve el nombre.
pub fn add(path: &Path, name: Option<&str>, writable: bool) -> anyhow::Result<String> {
    let path =
        std::fs::canonicalize(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    if !path.is_dir() {
        anyhow::bail!("{} no es una carpeta", path.display());
    }
    if path == Path::new("/") {
        anyhow::bail!("no se puede compartir la raíz del sistema");
    }
    let name = match name {
        Some(n) => n.to_string(),
        None => path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "carpeta".into()),
    };
    if !valid_name(&name) {
        anyhow::bail!("nombre no válido: {name:?}");
    }
    let mut shares = list();
    if let Some(old) = shares.iter_mut().find(|s| s.name == name) {
        old.path = path;
        old.writable = writable;
    } else {
        shares.push(Share {
            name: name.clone(),
            path,
            writable,
        });
    }
    save(shares)?;
    Ok(name)
}

pub fn remove(name: &str) -> anyhow::Result<()> {
    let mut shares = list();
    let before = shares.len();
    shares.retain(|s| s.name != name);
    if shares.len() == before {
        anyhow::bail!("no hay ninguna carpeta compartida llamada {name:?}");
    }
    save(shares)
}

/// `bwrap … <programa> <args>`: el programa solo ve `/usr` (lectura) y las
/// carpetas compartidas en [`JAIL_ROOT`], sin red ni otros procesos.
pub fn jailed(program: &str, args: &[String]) -> anyhow::Result<tokio::process::Command> {
    let shares = list();
    if shares.is_empty() {
        anyhow::bail!("este PC no comparte ninguna carpeta (allí: `kushare share add <carpeta>`)");
    }
    let passwd = minimal_passwd()?;
    let mut cmd = tokio::process::Command::new("bwrap");
    cmd.args(["--ro-bind", "/usr", "/usr"])
        .args(["--symlink", "usr/lib", "/lib"])
        .args(["--symlink", "usr/lib", "/lib64"])
        .args(["--symlink", "usr/bin", "/bin"])
        .args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"])
        .arg("--ro-bind")
        .arg(&passwd)
        .arg("/etc/passwd")
        .args(["--dir", JAIL_ROOT]);
    for share in &shares {
        if !share.path.is_dir() {
            tracing::warn!(path = %share.path.display(), "carpeta compartida que ya no existe");
            continue;
        }
        let target = format!("{JAIL_ROOT}/{}", share.name);
        cmd.arg(if share.writable {
            "--bind"
        } else {
            "--ro-bind"
        })
        .arg(&share.path)
        .arg(target);
    }
    cmd.args(["--unshare-all", "--die-with-parent", "--new-session"])
        .args(["--chdir", JAIL_ROOT])
        .arg(program)
        .args(args);
    Ok(cmd)
}

/// sftp-server y rsync necesitan encontrar al usuario en `/etc/passwd`:
/// se les da solo su línea.
fn minimal_passwd() -> anyhow::Result<PathBuf> {
    let uid = rustix_uid();
    let line = std::fs::read_to_string("/etc/passwd")?
        .lines()
        .find(|l| l.split(':').nth(2) == Some(uid.as_str()))
        .map(str::to_string)
        .unwrap_or_else(|| format!("kushare:x:{uid}:{uid}::{JAIL_ROOT}:/usr/bin/nologin"));
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("kushare");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("passwd");
    std::fs::write(&path, format!("{line}\n"))?;
    Ok(path)
}

fn rustix_uid() -> String {
    // Sin libc: el uid del propio proceso, de /proc.
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Uid:"))
                .and_then(|l| l.split_whitespace().nth(1).map(str::to_string))
        })
        .unwrap_or_else(|| "1000".into())
}

/// `sftp-server` de OpenSSH: cada distribución lo pone en un sitio (Arch,
/// Debian/Ubuntu, Fedora/openSUSE).
pub fn sftp_server() -> anyhow::Result<&'static str> {
    [
        "/usr/lib/ssh/sftp-server",
        "/usr/lib/openssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
        "/usr/libexec/ssh/sftp-server",
    ]
    .into_iter()
    .find(|p| std::path::Path::new(p).is_file())
    .ok_or_else(|| anyhow::anyhow!("falta sftp-server de OpenSSH en este PC"))
}

/// ¿Es una orden de rsync que se puede servir? Solo `rsync --server …`
/// (lo que manda el rsync del otro PC por `-e`), nunca otra cosa.
pub fn rsync_args_ok(args: &[String]) -> bool {
    args.len() >= 2
        && args[0] == "rsync"
        && args[1] == "--server"
        && !args
            .iter()
            .any(|a| a.starts_with("--rsh") || a.starts_with("--rsync-path") || a == "-e")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_rsync_server_is_allowed() {
        assert!(rsync_args_ok(&v(&[
            "rsync",
            "--server",
            "-logDtpre.iLsfxCIvu",
            ".",
            "Musica/"
        ])));
        assert!(rsync_args_ok(&v(&[
            "rsync",
            "--server",
            "--sender",
            "-logDtpre.iLsfxCIvu",
            ".",
            "Musica/"
        ])));
        assert!(!rsync_args_ok(&v(&["sh", "-c", "rm -rf ~"])));
        assert!(!rsync_args_ok(&v(&["rsync", "-av", "/", "x"])));
        assert!(!rsync_args_ok(&v(&["rsync"])));
        assert!(!rsync_args_ok(&v(&["rsync", "--server", "--rsh=sh", "."])));
    }

    #[test]
    fn share_names() {
        assert!(valid_name("Música"));
        assert!(valid_name("Fotos 2026"));
        assert!(!valid_name(""));
        assert!(!valid_name(".."));
        assert!(!valid_name("a/b"));
    }
}
