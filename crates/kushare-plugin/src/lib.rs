//! Plugins de kushare: funciones que **no** vienen en la instalación base.
//!
//! Un plugin es un ejecutable aparte con un manifiesto `plugin.toml` en su
//! carpeta (`/usr/lib/kushare/plugins/<id>/` o
//! `~/.local/share/kushare/plugins/<id>/`). El daemon lo arranca y habla con
//! él por **JSON, un mensaje por línea**: el plugin escribe [`FromPlugin`] en
//! su stdout y lee [`ToPlugin`] de su stdin. Lo que escribe en stderr va al
//! registro del daemon.
//!
//! La interfaz es declarativa: el plugin describe [`Card`]s con unos pocos
//! tipos de [`Widget`] y cada frontend (GUI, TUI, CLI, teléfono) los dibuja,
//! sin código propio de cada plugin.
//!
//! Para escribir un plugin basta [`Host`]:
//!
//! ```no_run
//! use kushare_plugin::{Card, Host, ToPlugin, Widget};
//! let host = Host::new();
//! let actions = host.messages();
//! host.state(&[Card::new("demo", "Demo").widget(Widget::value("Hola", "mundo"))]);
//! while let Ok(msg) = actions.recv() {
//!     if matches!(msg, ToPlugin::Shutdown) { break; }
//! }
//! ```

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};

use serde::{Deserialize, Serialize};

/// Versión del protocolo que habla este crate.
pub const PROTOCOL: u32 = 1;

/// Nombre del manifiesto en la carpeta de cada plugin.
pub const MANIFEST: &str = "plugin.toml";

/// Variable de entorno con una carpeta propia del plugin para guardar datos.
pub const DATA_DIR_ENV: &str = "KUSHARE_PLUGIN_DATA";

/// `plugin.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    /// Identificador corto (`[a-z0-9-]`), igual que el nombre de la carpeta.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Nombre de icono (de los de la GUI) o vacío.
    #[serde(default)]
    pub icon: String,
    /// Ejecutable, relativo a la carpeta del plugin o absoluto.
    pub exec: String,
    /// Protocolo que habla el plugin.
    #[serde(default = "default_protocol")]
    pub protocol: u32,
    /// Activado al instalarlo, sin tener que encenderlo a mano.
    #[serde(default = "default_true")]
    pub enabled_by_default: bool,
}

fn default_protocol() -> u32 {
    PROTOCOL
}

fn default_true() -> bool {
    true
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, String> {
        let m: Manifest = toml::from_str(text).map_err(|e| e.to_string())?;
        if m.id.is_empty()
            || !m
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(format!("id no válido: {:?}", m.id));
        }
        if m.exec.is_empty() {
            return Err("falta exec".into());
        }
        Ok(m)
    }

    /// Ruta del ejecutable para un plugin instalado en `dir`.
    pub fn exec_path(&self, dir: &Path) -> PathBuf {
        let exec = Path::new(&self.exec);
        if exec.is_absolute() {
            exec.to_path_buf()
        } else {
            dir.join(exec)
        }
    }
}

/// Una tarjeta de estado.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Card {
    /// Único dentro del plugin (las acciones lo llevan).
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subtitle: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// `false` = el dispositivo no está (la tarjeta se ve atenuada).
    #[serde(default = "default_true")]
    pub available: bool,
    #[serde(default)]
    pub widgets: Vec<Widget>,
}

impl Card {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Card {
            id: id.into(),
            title: title.into(),
            available: true,
            ..Default::default()
        }
    }

    pub fn subtitle(mut self, s: impl Into<String>) -> Self {
        self.subtitle = s.into();
        self
    }

    pub fn icon(mut self, s: impl Into<String>) -> Self {
        self.icon = s.into();
        self
    }

    pub fn available(mut self, on: bool) -> Self {
        self.available = on;
        self
    }

    pub fn widget(mut self, w: Widget) -> Self {
        self.widgets.push(w);
        self
    }
}

/// Lo que puede llevar una tarjeta. Los frontends que no conozcan un tipo
/// nuevo lo ignoran ([`Widget::Unknown`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Widget {
    /// Una línea «etiqueta: valor».
    Value { label: String, text: String },
    /// Barra de 0 a 100 (batería…), con texto opcional.
    Gauge {
        label: String,
        percent: u8,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
    },
    /// Estado sí/no (verde/rojo) con texto.
    Status {
        label: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
    },
    /// Botón: al pulsarlo llega [`ToPlugin::Action`] con su `id`.
    Button { id: String, label: String },
    #[serde(other)]
    Unknown,
}

impl Widget {
    pub fn value(label: impl Into<String>, text: impl Into<String>) -> Self {
        Widget::Value {
            label: label.into(),
            text: text.into(),
        }
    }

    pub fn gauge(label: impl Into<String>, percent: u8, text: impl Into<String>) -> Self {
        Widget::Gauge {
            label: label.into(),
            percent: percent.min(100),
            text: text.into(),
        }
    }

    pub fn status(label: impl Into<String>, ok: bool, text: impl Into<String>) -> Self {
        Widget::Status {
            label: label.into(),
            ok,
            text: text.into(),
        }
    }

    pub fn button(id: impl Into<String>, label: impl Into<String>) -> Self {
        Widget::Button {
            id: id.into(),
            label: label.into(),
        }
    }
}

/// Plugin → daemon.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "msg", rename_all = "snake_case")]
pub enum FromPlugin {
    Hello {
        protocol: u32,
    },
    /// Sustituye todas las tarjetas del plugin.
    State {
        cards: Vec<Card>,
    },
    Log {
        level: LogLevel,
        text: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

/// Daemon → plugin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "msg", rename_all = "snake_case")]
pub enum ToPlugin {
    Action {
        card: String,
        action: String,
    },
    /// Termina: el daemon cierra después stdin y lo mata si no sale.
    Shutdown,
}

/// Estado de un plugin tal como lo da el daemon (D-Bus `plugins()` en JSON).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: String,
    pub enabled: bool,
    pub running: bool,
    /// Último error (no arranca, se cayó…), vacío si va bien.
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub cards: Vec<Card>,
    /// Plugin de otro dispositivo (el teléfono): su nombre. Vacío = de este
    /// equipo. Los remotos se activan allí; sus botones viajan por el enlace.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
}

impl PluginInfo {
    /// Id de un plugin remoto en la lista del daemon: `<dispositivo>/<id>`.
    pub fn remote_id(device_id: &str, id: &str) -> String {
        format!("{device_id}/{id}")
    }

    /// `(id del dispositivo, id del plugin)` si es remoto.
    pub fn split_remote(id: &str) -> Option<(&str, &str)> {
        id.split_once('/')
    }
}

/// Lado del plugin: escribe mensajes al daemon y recibe los suyos.
pub struct Host {
    out: Mutex<std::io::Stdout>,
}

impl Default for Host {
    fn default() -> Self {
        Self::new()
    }
}

impl Host {
    /// Se presenta al daemon.
    pub fn new() -> Self {
        let host = Host {
            out: Mutex::new(std::io::stdout()),
        };
        host.send(&FromPlugin::Hello { protocol: PROTOCOL });
        host
    }

    pub fn send(&self, msg: &FromPlugin) {
        let Ok(line) = serde_json::to_string(msg) else {
            return;
        };
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        // Si el daemon ya no está, no hay a quién avisar.
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    pub fn state(&self, cards: &[Card]) {
        self.send(&FromPlugin::State {
            cards: cards.to_vec(),
        });
    }

    pub fn log(&self, level: LogLevel, text: impl Into<String>) {
        self.send(&FromPlugin::Log {
            level,
            text: text.into(),
        });
    }

    /// Mensajes del daemon (en un hilo que lee stdin). Al cerrarse stdin
    /// llega [`ToPlugin::Shutdown`].
    pub fn messages(&self) -> mpsc::Receiver<ToPlugin> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                if let Ok(msg) = serde_json::from_str::<ToPlugin>(&line)
                    && tx.send(msg).is_err()
                {
                    return;
                }
            }
            let _ = tx.send(ToPlugin::Shutdown);
        });
        rx
    }

    /// Carpeta de datos propia del plugin (la crea).
    pub fn data_dir() -> Option<PathBuf> {
        let dir = PathBuf::from(std::env::var_os(DATA_DIR_ENV)?);
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_is_checked() {
        let m = Manifest::parse("id = \"iqos\"\nname = \"IQOS\"\nexec = \"kushare-plugin-iqos\"\n")
            .unwrap();
        assert_eq!(m.protocol, PROTOCOL);
        assert!(m.enabled_by_default);
        assert_eq!(
            m.exec_path(Path::new("/usr/lib/kushare/plugins/iqos")),
            PathBuf::from("/usr/lib/kushare/plugins/iqos/kushare-plugin-iqos")
        );
        assert!(Manifest::parse("id = \"Mal Id\"\nname = \"x\"\nexec = \"x\"\n").is_err());
        assert!(Manifest::parse("id = \"x\"\nname = \"x\"\n").is_err());
    }

    #[test]
    fn messages_round_trip() {
        let card = Card::new("dev", "Dispositivo")
            .subtitle("conectado")
            .widget(Widget::gauge("Batería", 140, "4,1 V"))
            .widget(Widget::status("Cargando", true, ""))
            .widget(Widget::button("pair", "Vincular"));
        let msg = FromPlugin::State { cards: vec![card] };
        let line = serde_json::to_string(&msg).unwrap();
        assert!(line.contains("\"msg\":\"state\"") && line.contains("\"type\":\"gauge\""));
        let back: FromPlugin = serde_json::from_str(&line).unwrap();
        let FromPlugin::State { cards } = &back else {
            panic!()
        };
        assert_eq!(cards[0].widgets[0], Widget::gauge("Batería", 100, "4,1 V"));
        assert_eq!(back, msg);
        let action: ToPlugin =
            serde_json::from_str(r#"{"msg":"action","card":"dev","action":"pair"}"#).unwrap();
        assert_eq!(
            action,
            ToPlugin::Action {
                card: "dev".into(),
                action: "pair".into()
            }
        );
    }

    #[test]
    fn unknown_widgets_are_tolerated() {
        let card: Card = serde_json::from_str(
            r#"{"id":"a","title":"A","widgets":[{"type":"chart","points":[1,2]},{"type":"value","label":"x","text":"y"}]}"#,
        )
        .unwrap();
        assert_eq!(card.widgets[0], Widget::Unknown);
        assert!(card.available);
    }
}
