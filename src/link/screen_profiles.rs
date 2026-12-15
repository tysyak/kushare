//! Perfil de pantalla remota guardado por PC (`screen.toml`, tabla
//! `profiles`), compartido por la GUI y la TUI (con `#[path]`); el daemon y la
//! CLI usan el mismo archivo desde `link::screen`.

use std::collections::HashMap;

/// Perfiles de rendimiento (como `kushare screen --profile`).
pub const PROFILES: [&str; 3] = ["calidad", "equilibrado", "velocidad"];

/// `screen.toml` (lo comparte con el daemon y la CLI).
pub fn screen_toml() -> std::path::PathBuf {
    directories::ProjectDirs::from("", "", "kushare")
        .map(|d| d.config_dir().join("screen.toml"))
        .unwrap_or_else(|| "screen.toml".into())
}

pub fn load_profiles() -> HashMap<String, String> {
    std::fs::read_to_string(screen_toml())
        .ok()
        .and_then(|s| s.parse::<toml::Table>().ok())
        .and_then(|t| t.get("profiles").and_then(|p| p.as_table()).cloned())
        .map(|t| {
            t.into_iter()
                .filter_map(|(k, v)| Some((k, v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// Guarda el perfil de un PC sin tocar el resto del archivo.
pub fn save_profile(peer: &str, profile: &str) {
    let path = screen_toml();
    let mut table = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| s.parse::<toml::Table>().ok())
        .unwrap_or_default();
    let profiles = table
        .entry("profiles")
        .or_insert_with(|| toml::Value::Table(Default::default()));
    if let Some(p) = profiles.as_table_mut() {
        p.insert(peer.to_string(), toml::Value::String(profile.to_string()));
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, toml::to_string(&table).unwrap_or_default());
}
