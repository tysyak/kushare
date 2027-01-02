//! Plugins: funciones que no vienen en la instalación base (ver el crate
//! `kushare-plugin`). El daemon descubre los manifiestos, arranca los
//! activados como procesos hijos, guarda sus tarjetas y les pasa las
//! acciones; si uno se cae lo reinicia con una espera que va creciendo.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kushare_plugin::{
    Card, DATA_DIR_ENV, FromPlugin, LogLevel, MANIFEST, Manifest, PROTOCOL, PluginInfo, ToPlugin,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

/// Carpetas de plugins del sistema (las del usuario van en `data_dir`).
const SYSTEM_DIR: &str = "/usr/lib/kushare/plugins";
/// Para pruebas y desarrollo: carpetas separadas por `:` en lugar de las
/// normales.
const DIRS_ENV: &str = "KUSHARE_PLUGIN_DIRS";
/// Límites para que un plugin con fallos no llene la memoria ni la GUI.
const MAX_CARDS: usize = 16;
const MAX_WIDGETS: usize = 32;
const MAX_LINE: usize = 256 * 1024;
const FIRST_BACKOFF: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(120);
/// Si aguantó esto en marcha, la próxima caída vuelve a la espera corta.
const STABLE: Duration = Duration::from_secs(60);

#[derive(Default, Serialize, Deserialize)]
struct Config {
    /// Activado o no, por id (lo que no esté sigue `enabled_by_default`).
    #[serde(default)]
    enabled: BTreeMap<String, bool>,
}

enum Control {
    Send(ToPlugin),
    Stop,
}

struct Entry {
    manifest: Manifest,
    dir: PathBuf,
    enabled: bool,
    running: bool,
    error: String,
    cards: Vec<Card>,
    control: Option<mpsc::UnboundedSender<Control>>,
}

pub struct Plugins {
    /// Plugins de los teléfonos conectados (los manda cada uno por el
    /// enlace): id del dispositivo → (nombre, plugins).
    remote: Mutex<BTreeMap<String, (String, Vec<PluginInfo>)>>,
    roots: Vec<PathBuf>,
    config: PathBuf,
    data: PathBuf,
    inner: Mutex<BTreeMap<String, Entry>>,
    changed: watch::Sender<u64>,
}

impl Plugins {
    pub fn open(config_dir: &Path, data_dir: &Path) -> Arc<Self> {
        let roots = match std::env::var(DIRS_ENV) {
            Ok(dirs) => dirs
                .split(':')
                .filter(|d| !d.is_empty())
                .map(PathBuf::from)
                .collect(),
            Err(_) => vec![PathBuf::from(SYSTEM_DIR), data_dir.join("plugins")],
        };
        Arc::new(Plugins {
            roots,
            config: config_dir.join("plugins.toml"),
            data: data_dir.join("plugins-data"),
            inner: Mutex::default(),
            remote: Mutex::default(),
            changed: watch::channel(0).0,
        })
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn bump(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Entry>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn read_config(&self) -> Config {
        std::fs::read_to_string(&self.config)
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    fn write_config(&self, config: &Config) -> anyhow::Result<()> {
        if let Some(dir) = self.config.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.config.with_extension("tmp");
        std::fs::write(&tmp, toml::to_string_pretty(config)?)?;
        std::fs::rename(&tmp, &self.config)?;
        Ok(())
    }

    /// Vuelve a mirar las carpetas: añade los plugins nuevos (y arranca los
    /// activados). Los que ya estaban no se tocan. Barato: unos `read_dir`.
    pub fn rescan(self: &Arc<Self>) {
        let config = self.read_config();
        let found = discover(&self.roots);
        let mut start = Vec::new();
        {
            let mut inner = self.lock();
            // Los que se desinstalaron: se paran y se olvidan.
            let gone: Vec<String> = inner
                .keys()
                .filter(|id| !found.iter().any(|(m, _)| &m.id == *id))
                .cloned()
                .collect();
            for id in gone {
                if let Some(control) = inner.remove(&id).and_then(|e| e.control) {
                    let _ = control.send(Control::Stop);
                }
                tracing::info!(id, "plugin desinstalado");
            }
            for (manifest, dir) in found {
                if inner.contains_key(&manifest.id) {
                    continue;
                }
                let enabled = config
                    .enabled
                    .get(&manifest.id)
                    .copied()
                    .unwrap_or(manifest.enabled_by_default);
                let mut error = String::new();
                if manifest.protocol > PROTOCOL {
                    error = format!(
                        "necesita una versión más nueva de kushare (protocolo {})",
                        manifest.protocol
                    );
                } else if enabled {
                    start.push(manifest.id.clone());
                }
                tracing::info!(id = manifest.id, dir = %dir.display(), enabled, "plugin encontrado");
                inner.insert(
                    manifest.id.clone(),
                    Entry {
                        manifest,
                        dir,
                        enabled,
                        running: false,
                        error,
                        cards: Vec::new(),
                        control: None,
                    },
                );
            }
        }
        for id in start {
            self.spawn(id);
        }
        self.bump();
    }

    /// Plugins de este equipo y de los teléfonos conectados.
    pub fn list(&self) -> Vec<PluginInfo> {
        let mut list = self.local();
        let remote = self.remote.lock().unwrap_or_else(|e| e.into_inner());
        for (device_id, (device, plugins)) in remote.iter() {
            list.extend(plugins.iter().cloned().map(|mut p| {
                p.id = PluginInfo::remote_id(device_id, &p.id);
                p.device = device.clone();
                p
            }));
        }
        list
    }

    /// Solo los de este equipo (lo que se manda al teléfono).
    pub fn local(&self) -> Vec<PluginInfo> {
        self.lock()
            .values()
            .map(|e| PluginInfo {
                id: e.manifest.id.clone(),
                name: e.manifest.name.clone(),
                description: e.manifest.description.clone(),
                icon: e.manifest.icon.clone(),
                enabled: e.enabled,
                running: e.running,
                error: e.error.clone(),
                cards: e.cards.clone(),
                device: String::new(),
            })
            .collect()
    }

    /// Llegaron las tarjetas de los plugins del teléfono `device_id` (JSON
    /// de `Vec<PluginInfo>`); lista vacía = ya no tiene ninguno.
    pub fn set_remote(&self, device_id: &str, device: &str, json: &str) {
        let mut plugins: Vec<PluginInfo> = match serde_json::from_str(json) {
            Ok(p) => p,
            Err(err) => {
                tracing::info!(device_id, %err, "tarjetas de plugins no válidas");
                return;
            }
        };
        plugins.truncate(MAX_CARDS);
        for p in &mut plugins {
            p.cards.truncate(MAX_CARDS);
            for card in &mut p.cards {
                card.widgets.truncate(MAX_WIDGETS);
            }
        }
        let mut remote = self.remote.lock().unwrap_or_else(|e| e.into_inner());
        if plugins.is_empty() {
            remote.remove(device_id);
        } else {
            remote.insert(device_id.to_string(), (device.to_string(), plugins));
        }
        drop(remote);
        self.bump();
    }

    /// El teléfono se desconectó: sus tarjetas se quitan.
    pub fn forget_remote(&self, device_id: &str) {
        let removed = self
            .remote
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(device_id)
            .is_some();
        if removed {
            self.bump();
        }
    }

    pub fn set_enabled(self: &Arc<Self>, id: &str, on: bool) -> anyhow::Result<()> {
        if PluginInfo::split_remote(id).is_some() {
            anyhow::bail!("es un plugin del teléfono: actívalo o desactívalo allí");
        }
        let stop = {
            let mut inner = self.lock();
            let entry = inner
                .get_mut(id)
                .ok_or_else(|| anyhow::anyhow!("no hay ningún plugin {id:?}"))?;
            if entry.manifest.protocol > PROTOCOL {
                anyhow::bail!("{}", entry.error);
            }
            entry.enabled = on;
            if !on {
                entry.error.clear();
            }
            entry.control.take()
        };
        let mut config = self.read_config();
        config.enabled.insert(id.to_string(), on);
        self.write_config(&config)?;
        if let Some(control) = stop {
            let _ = control.send(Control::Stop);
        }
        if on {
            self.spawn(id.to_string());
        }
        self.bump();
        Ok(())
    }

    pub fn action(&self, id: &str, card: &str, action: &str) -> anyhow::Result<()> {
        let inner = self.lock();
        let entry = inner
            .get(id)
            .ok_or_else(|| anyhow::anyhow!("no hay ningún plugin {id:?}"))?;
        let control = entry
            .control
            .as_ref()
            .filter(|_| entry.running)
            .ok_or_else(|| anyhow::anyhow!("el plugin {id:?} no está en marcha"))?;
        control
            .send(Control::Send(ToPlugin::Action {
                card: card.to_string(),
                action: action.to_string(),
            }))
            .map_err(|_| anyhow::anyhow!("el plugin {id:?} no está en marcha"))
    }

    /// Para todos (al cerrar el daemon): les pide que terminen y espera un
    /// poco a que lo hagan.
    pub async fn stop_all(&self) {
        let controls: Vec<_> = self
            .lock()
            .values_mut()
            .filter_map(|e| e.control.take())
            .collect();
        if controls.is_empty() {
            return;
        }
        for control in &controls {
            let _ = control.send(Control::Stop);
        }
        // El supervisor espera hasta 2 s a cada uno y luego lo mata.
        for _ in 0..25 {
            if !self.lock().values().any(|e| e.running) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn spawn(self: &Arc<Self>, id: String) {
        let (tx, rx) = mpsc::unbounded_channel();
        {
            let mut inner = self.lock();
            let Some(entry) = inner.get_mut(&id) else {
                return;
            };
            if entry.control.is_some() {
                return;
            }
            entry.control = Some(tx);
        }
        let this = self.clone();
        tokio::spawn(async move { this.supervise(id, rx).await });
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut Entry)) {
        if let Some(entry) = self.lock().get_mut(id) {
            f(entry);
        }
        self.bump();
    }

    async fn supervise(self: Arc<Self>, id: String, mut control: mpsc::UnboundedReceiver<Control>) {
        let mut backoff = FIRST_BACKOFF;
        loop {
            let Some((exec, dir)) = self
                .lock()
                .get(&id)
                .map(|e| (e.manifest.exec_path(&e.dir), e.dir.clone()))
            else {
                return;
            };
            let started = Instant::now();
            let outcome = self.run_once(&id, &exec, &dir, &mut control).await;
            let error = match outcome {
                RunOutcome::Stopped => {
                    self.update(&id, |e| {
                        e.running = false;
                        e.cards.clear();
                    });
                    return;
                }
                RunOutcome::Failed(error) => error,
            };
            tracing::warn!(id, error, "plugin parado; se reintenta");
            self.update(&id, |e| {
                e.running = false;
                e.error = error;
                e.cards.iter_mut().for_each(|c| c.available = false);
            });
            if started.elapsed() > STABLE {
                backoff = FIRST_BACKOFF;
            }
            // Esperar (o parar si lo piden mientras tanto).
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                msg = control.recv() => match msg {
                    Some(Control::Stop) | None => {
                        self.update(&id, |e| { e.cards.clear(); e.error.clear(); });
                        return;
                    }
                    // Acciones con el plugin caído: se descartan.
                    Some(Control::Send(_)) => {}
                },
            }
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
    }

    async fn run_once(
        &self,
        id: &str,
        exec: &Path,
        dir: &Path,
        control: &mut mpsc::UnboundedReceiver<Control>,
    ) -> RunOutcome {
        let mut child = match Command::new(exec)
            .current_dir(dir)
            .env(DATA_DIR_ENV, self.data.join(id))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => child,
            Err(err) => {
                return RunOutcome::Failed(format!(
                    "no se pudo arrancar {}: {err}",
                    exec.display()
                ));
            }
        };
        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return RunOutcome::Failed("sin tuberías".into());
        };
        self.update(id, |e| {
            e.running = true;
            e.error.clear();
        });
        tracing::info!(id, pid = child.id(), "plugin arrancado");
        {
            let id = id.to_string();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::info!(plugin = id, "{line}");
                }
            });
        }
        let mut stdout = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            tokio::select! {
                read = async { (&mut stdout).take(MAX_LINE as u64).read_line(&mut line).await } => {
                    match read {
                        Ok(0) | Err(_) => break,
                        Ok(_) if !line.ends_with('\n') && line.len() >= MAX_LINE => {
                            let _ = child.start_kill();
                            return RunOutcome::Failed("mandó una línea demasiado larga".into());
                        }
                        Ok(_) => self.handle(id, line.trim_end()),
                    }
                }
                msg = control.recv() => match msg {
                    Some(Control::Send(msg)) => {
                        let Ok(mut text) = serde_json::to_string(&msg) else { continue };
                        text.push('\n');
                        if stdin.write_all(text.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                    Some(Control::Stop) | None => {
                        if let Ok(mut text) = serde_json::to_string(&ToPlugin::Shutdown) {
                            text.push('\n');
                            let _ = stdin.write_all(text.as_bytes()).await;
                        }
                        drop(stdin);
                        if tokio::time::timeout(Duration::from_secs(2), child.wait()).await.is_err() {
                            let _ = child.kill().await;
                        }
                        tracing::info!(id, "plugin parado");
                        return RunOutcome::Stopped;
                    }
                },
            }
        }
        let status = child.wait().await;
        RunOutcome::Failed(match status {
            Ok(s) if s.success() => "terminó".into(),
            Ok(s) => format!("terminó con error ({s})"),
            Err(err) => format!("terminó ({err})"),
        })
    }

    fn handle(&self, id: &str, line: &str) {
        if line.is_empty() {
            return;
        }
        match serde_json::from_str::<FromPlugin>(line) {
            Ok(FromPlugin::Hello { protocol }) => {
                if protocol > PROTOCOL {
                    tracing::warn!(id, protocol, "el plugin habla un protocolo más nuevo");
                }
            }
            Ok(FromPlugin::State { mut cards }) => {
                cards.truncate(MAX_CARDS);
                for card in &mut cards {
                    card.widgets.truncate(MAX_WIDGETS);
                }
                self.update(id, |e| e.cards = cards);
            }
            Ok(FromPlugin::Log { level, text }) => match level {
                LogLevel::Debug => tracing::debug!(plugin = id, "{text}"),
                LogLevel::Info => tracing::info!(plugin = id, "{text}"),
                LogLevel::Warn => tracing::warn!(plugin = id, "{text}"),
                LogLevel::Error => tracing::error!(plugin = id, "{text}"),
            },
            Err(err) => tracing::debug!(plugin = id, %err, "mensaje no válido del plugin"),
        }
    }
}

enum RunOutcome {
    Stopped,
    Failed(String),
}

/// Manifiestos válidos en `roots` (`<raíz>/<id>/plugin.toml`). Si el mismo id
/// está en varias raíces gana la última (la del usuario sobre la del sistema).
fn discover(roots: &[PathBuf]) -> Vec<(Manifest, PathBuf)> {
    let mut found: BTreeMap<String, (Manifest, PathBuf)> = BTreeMap::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            let Ok(text) = std::fs::read_to_string(dir.join(MANIFEST)) else {
                continue;
            };
            match Manifest::parse(&text) {
                Ok(m) if dir.file_name().is_some_and(|n| n == m.id.as_str()) => {
                    found.insert(m.id.clone(), (m, dir));
                }
                Ok(m) => tracing::warn!(
                    dir = %dir.display(),
                    id = m.id,
                    "la carpeta del plugin no se llama como su id; se ignora"
                ),
                Err(err) => tracing::warn!(dir = %dir.display(), err, "plugin.toml no válido"),
            }
        }
    }
    found.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_plugin(root: &Path, id: &str, exec: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(MANIFEST),
            format!("id = \"{id}\"\nname = \"{id}\"\nexec = \"{exec}\"\n"),
        )
        .unwrap();
    }

    #[test]
    fn user_plugins_override_system_ones() {
        let sys = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        write_plugin(sys.path(), "iqos", "a");
        write_plugin(sys.path(), "otro", "b");
        write_plugin(user.path(), "iqos", "c");
        // Carpeta con otro nombre que el id: se ignora.
        write_plugin(user.path(), "mal", "d");
        std::fs::rename(user.path().join("mal"), user.path().join("x")).unwrap();
        let found = discover(&[sys.path().into(), user.path().into()]);
        let ids: Vec<_> = found
            .iter()
            .map(|(m, _)| (m.id.as_str(), m.exec.as_str()))
            .collect();
        assert_eq!(ids, [("iqos", "c"), ("otro", "b")]);
    }

    /// Un plugin de shell: manda una tarjeta, responde a una acción y se cae
    /// a la segunda; el daemon lo vuelve a arrancar.
    // El plugin de prueba es un script de shell.
    #[cfg(unix)]
    #[tokio::test]
    async fn plugins_run_answer_and_restart() {
        let root = tempfile::tempdir().unwrap();
        let conf = tempfile::tempdir().unwrap();
        let dir = root.path().join("sh");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("run.sh"),
            r#"#!/bin/sh
echo '{"msg":"hello","protocol":1}'
echo '{"msg":"state","cards":[{"id":"c","title":"Hola","widgets":[{"type":"value","label":"x","text":"0"}]}]}'
read line
echo '{"msg":"state","cards":[{"id":"c","title":"Acción","widgets":[]}]}'
read line
exit 3
"#,
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.join("run.sh"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        std::fs::write(
            dir.join(MANIFEST),
            "id = \"sh\"\nname = \"Shell\"\nexec = \"run.sh\"\n",
        )
        .unwrap();
        let plugins = Arc::new(Plugins {
            roots: vec![root.path().into()],
            config: conf.path().join("plugins.toml"),
            data: conf.path().join("data"),
            inner: Mutex::default(),
            remote: Mutex::default(),
            changed: watch::channel(0).0,
        });
        plugins.rescan();
        async fn until(plugins: &Plugins, f: impl Fn(&PluginInfo) -> bool) {
            for _ in 0..150 {
                if plugins.list().first().is_some_and(&f) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("estado inesperado: {:?}", plugins.list());
        }
        until(&plugins, |p| {
            p.running && p.cards.first().is_some_and(|c| c.title == "Hola")
        })
        .await;
        plugins.action("sh", "c", "go").unwrap();
        until(&plugins, |p| {
            p.cards.first().is_some_and(|c| c.title == "Acción")
        })
        .await;
        plugins.action("sh", "c", "go").unwrap();
        until(&plugins, |p| !p.running && p.error.contains("error")).await;
        // Reinicio tras la espera corta (2 s).
        tokio::time::sleep(FIRST_BACKOFF).await;
        until(&plugins, |p| {
            p.running && p.cards.first().is_some_and(|c| c.title == "Hola")
        })
        .await;
        // Desactivarlo lo para y se guarda.
        plugins.set_enabled("sh", false).unwrap();
        until(&plugins, |p| !p.running && !p.enabled && p.cards.is_empty()).await;
        assert!(
            std::fs::read_to_string(conf.path().join("plugins.toml"))
                .unwrap()
                .contains("sh = false")
        );
        assert!(plugins.action("sh", "c", "go").is_err());

        // Plugins de un teléfono: con su id compuesto y su nombre; no se
        // activan desde aquí; se quitan al desconectarse.
        plugins.set_remote(
            "tel1",
            "Mi teléfono",
            r#"[{"id":"iqos","name":"IQOS","enabled":true,"running":true,"cards":[]}]"#,
        );
        let remote = plugins
            .list()
            .into_iter()
            .find(|p| !p.device.is_empty())
            .unwrap();
        assert_eq!(
            (remote.id.as_str(), remote.device.as_str()),
            ("tel1/iqos", "Mi teléfono")
        );
        assert!(plugins.local().iter().all(|p| p.device.is_empty()));
        assert!(plugins.set_enabled("tel1/iqos", false).is_err());
        plugins.forget_remote("tel1");
        assert!(plugins.list().iter().all(|p| p.device.is_empty()));

        // Desinstalado: desaparece de la lista.
        std::fs::remove_dir_all(&dir).unwrap();
        plugins.rescan();
        assert!(plugins.list().is_empty());
    }
}
