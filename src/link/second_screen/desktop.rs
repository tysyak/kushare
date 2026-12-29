//! Qué escritorio hay y cómo crear (y quitar) un monitor virtual en él.

use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Hyprland,
    Sway,
    Gnome,
    Kde,
    Niri,
    /// Otro compositor wlroots (solo espejo).
    Other,
}

impl Kind {
    pub fn can_create_output(&self) -> bool {
        matches!(self, Kind::Hyprland | Kind::Sway)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Kind::Hyprland => "hyprland",
            Kind::Sway => "sway",
            Kind::Gnome => "gnome",
            Kind::Kde => "kde",
            Kind::Niri => "niri",
            Kind::Other => "wayland",
        }
    }
}

pub fn detect() -> Kind {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        return Kind::Hyprland;
    }
    if std::env::var_os("SWAYSOCK").is_some() {
        return Kind::Sway;
    }
    if std::env::var_os("NIRI_SOCKET").is_some() {
        return Kind::Niri;
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    for d in desktop.split(':') {
        match d.to_ascii_lowercase().as_str() {
            "gnome" => return Kind::Gnome,
            "kde" => return Kind::Kde,
            "hyprland" => return Kind::Hyprland,
            "sway" => return Kind::Sway,
            "niri" => return Kind::Niri,
            _ => {}
        }
    }
    Kind::Other
}

/// Descripción para `kushare doctor`.
pub fn describe() -> String {
    match detect() {
        Kind::Hyprland => "Hyprland: monitor virtual extendido".into(),
        Kind::Sway => "sway: monitor virtual extendido".into(),
        Kind::Gnome => "GNOME: monitor virtual extendido (portal)".into(),
        Kind::Kde => {
            "KDE Plasma: monitor virtual extendido (portal; pide permiso la primera vez)".into()
        }
        Kind::Niri => "niri: no crea monitores virtuales; el teléfono refleja una pantalla".into(),
        Kind::Other => {
            "compositor sin monitores virtuales conocidos: espejo de una pantalla".into()
        }
    }
}

fn run(cmd: &str, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new(cmd).args(args).output()?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        // hyprctl escribe sus errores en la salida normal, no en la de errores.
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = [stderr.trim(), stdout.trim()]
            .into_iter()
            .find(|s| !s.is_empty())
            .map_or_else(|| out.status.to_string(), str::to_string);
        anyhow::bail!("{cmd} {}: {detail}", args.join(" "));
    }
    Ok(stdout)
}

fn output_names() -> Vec<String> {
    super::super::screen::outputs()
        .map(|o| o.into_iter().map(|o| o.name).collect())
        .unwrap_or_default()
}

/// Monitor virtual creado por nosotros (se quita al terminar).
pub struct VirtualOutput {
    pub name: String,
    kind: Kind,
}

impl VirtualOutput {
    pub fn create(kind: &Kind, w: u32, h: u32, scale: f64) -> anyhow::Result<Self> {
        let before = output_names();
        match kind {
            Kind::Hyprland => {
                run("hyprctl", &["output", "create", "headless"])?;
            }
            Kind::Sway => {
                run("swaymsg", &["create_output"])?;
            }
            _ => anyhow::bail!("este escritorio no crea monitores virtuales"),
        }
        // La salida nueva tarda un momento en anunciarse.
        let mut name = None;
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if let Some(n) = output_names().into_iter().find(|n| !before.contains(n)) {
                name = Some(n);
                break;
            }
        }
        let name = name.ok_or_else(|| anyhow::anyhow!("no apareció el monitor virtual"))?;
        let out = Self {
            name: name.clone(),
            kind: kind.clone(),
        };
        let mode = format!("{w}x{h}@60");
        let configured = match kind {
            Kind::Hyprland => {
                // Hyprland ≥ 0.55 con configuración en Lua; antes, `keyword monitor`.
                let pos = hyprland_position(&name);
                let lua = format!(
                    "hl.monitor({{ output = \"{name}\", mode = \"{mode}\", position = \"{pos}\", scale = {scale} }})"
                );
                run("hyprctl", &["eval", &lua])
                    .ok()
                    .filter(|o| o.trim() == "ok")
                    .map(|_| ())
                    .or_else(|| {
                        run(
                            "hyprctl",
                            &[
                                "keyword",
                                "monitor",
                                &format!("{name},{mode},{pos},{scale}"),
                            ],
                        )
                        .ok()
                        .map(|_| ())
                    })
                    .ok_or_else(|| anyhow::anyhow!("Hyprland no aceptó el modo {mode}"))
            }
            Kind::Sway => run(
                "swaymsg",
                &[
                    "output",
                    &name,
                    "mode",
                    &format!("{w}x{h}@60Hz"),
                    "scale",
                    &scale.to_string(),
                ],
            )
            .map(|_| ()),
            _ => Ok(()),
        };
        if let Err(e) = configured {
            let mut out = out;
            super::Teardown::teardown(&mut out);
            return Err(e);
        }
        // Que el compositor aplique el modo antes de capturar.
        std::thread::sleep(std::time::Duration::from_millis(300));
        tracing::info!(%name, %mode, scale, "monitor virtual creado");
        Ok(out)
    }
}

impl super::Teardown for VirtualOutput {
    fn teardown(&mut self) {
        let result = match self.kind {
            Kind::Hyprland => run("hyprctl", &["output", "remove", &self.name]),
            Kind::Sway => run("swaymsg", &["output", &self.name, "unplug"]),
            _ => Ok(String::new()),
        };
        match result {
            Ok(_) => tracing::info!(name = %self.name, "monitor virtual quitado"),
            Err(err) => tracing::warn!(%err, "no se pudo quitar el monitor virtual"),
        }
    }
}

/// A la derecha de la pantalla con el foco y a su altura, para pasar el
/// ratón de una a otra («auto-right» la pone a la derecha de todo, a y = 0).
fn hyprland_position(new: &str) -> String {
    let Ok(json) = run("hyprctl", &["-j", "monitors"]) else {
        return "auto-right".into();
    };
    let Ok(serde_json::Value::Array(list)) = serde_json::from_str(&json) else {
        return "auto-right".into();
    };
    let real: Vec<_> = list
        .iter()
        .filter(|m| m["name"].as_str() != Some(new))
        .collect();
    let Some(focused) = real
        .iter()
        .find(|m| m["focused"].as_bool() == Some(true))
        .or(real.first())
    else {
        return "auto-right".into();
    };
    let num = |m: &serde_json::Value, k: &str| m[k].as_f64().unwrap_or(0.0);
    // Borde derecho de todas (en píxeles lógicos), para no solaparse.
    let right = real
        .iter()
        .map(|m| num(m, "x") + num(m, "width") / num(m, "scale").max(0.1))
        .fold(0.0, f64::max);
    format!("{}x{}", right.round() as i64, num(focused, "y") as i64)
}

/// Pantalla a reflejar si no se puede crear una: la que tiene el foco (niri)
/// o la primera.
pub fn mirror_output() -> anyhow::Result<String> {
    if detect() == Kind::Niri
        && let Ok(json) = run("niri", &["msg", "-j", "focused-output"])
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&json)
        && let Some(name) = v.get("name").and_then(|n| n.as_str())
    {
        return Ok(name.to_string());
    }
    output_names()
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("no hay pantallas que reflejar"))
}
