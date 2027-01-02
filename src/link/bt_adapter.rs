//! Qué adaptador Bluetooth usa kushare cuando el PC tiene más de uno (p. ej.
//! el integrado y un dongle USB).
//!
//! Se elige por la **MAC** del adaptador (ajuste `bt_adapter` de
//! `daemon.toml`; vacío = automático, el `hci0` de siempre): el nombre
//! `hciN` cambia según el orden en que el kernel encuentre los adaptadores.
//! La elección vale para todo el proceso (ver
//! [`kushare_transfer::bt::set_preferred_adapter`]): conexiones RFCOMM
//! salientes, audio del teléfono, BLE, `doctor` y la lista de vinculados de
//! la GUI. Los perfiles RFCOMM de BlueZ son de todo el sistema, así que las
//! conexiones entrantes llegan por cualquier adaptador.

use kushare_transfer::bt::Address;
use std::path::Path;

/// Un adaptador Bluetooth del PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtAdapter {
    /// `hci0`, `hci1`…
    pub name: String,
    pub address: String,
    /// «CSR8510 A10 (USB)», «Intel (integrado)».
    pub label: String,
    /// Extraíble (dongle USB) o fijo (integrado).
    pub removable: bool,
    pub powered: bool,
    /// Es el que usa kushare ahora.
    pub in_use: bool,
}

/// Aplica el ajuste guardado (`""` = automático) en este proceso.
pub fn apply(setting: &str) {
    let address = setting.trim().parse::<Address>().ok();
    kushare_transfer::bt::set_preferred_adapter(address);
}

/// Para procesos que no son el daemon (CLI, GUI): lee el ajuste de
/// `~/.config/kushare/daemon.toml` y lo aplica.
// Solo lo usa `kushare doctor`, y fuera de Linux no mira el Bluetooth (aún).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn apply_from_config() {
    if let Some(dirs) = directories::ProjectDirs::from("", "", "kushare") {
        let settings = super::settings::SettingsStore::open(dirs.config_dir());
        apply(&settings.get().bt_adapter);
    }
}

/// Los adaptadores Bluetooth del PC (ordenados por nombre).
pub async fn list() -> Vec<BtAdapter> {
    let Ok(session) = kushare_transfer::bt::Session::new().await else {
        return Vec::new();
    };
    let in_use = match kushare_transfer::bt::adapter(&session).await {
        Ok(a) => a.address().await.ok(),
        Err(_) => None,
    };
    let mut names = session.adapter_names().await.unwrap_or_default();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let Ok(adapter) = session.adapter(&name) else {
            continue;
        };
        let Ok(address) = adapter.address().await else {
            continue;
        };
        let (label, removable) = describe(&name);
        out.push(BtAdapter {
            label,
            removable,
            powered: adapter.is_powered().await.unwrap_or(false),
            in_use: in_use == Some(address),
            address: address.to_string(),
            name,
        });
    }
    out
}

/// Nombre legible y si es extraíble, desde sysfs.
fn describe(name: &str) -> (String, bool) {
    let device = std::fs::canonicalize(Path::new("/sys/class/bluetooth").join(name).join("device"))
        .unwrap_or_default();
    let usb = device.join("..");
    let read = |f: &str| {
        std::fs::read_to_string(usb.join(f))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let removable = read("removable") == "removable";
    let product = read("product");
    let vendor = read("idVendor");
    let chip = if !product.is_empty() {
        product
    } else {
        match vendor.as_str() {
            "8087" => "Intel".to_string(),
            "0bda" => "Realtek".to_string(),
            "0a12" => "CSR".to_string(),
            "0cf3" | "13d3" => "Qualcomm/Atheros".to_string(),
            "0489" => "MediaTek".to_string(),
            _ => "Bluetooth".to_string(),
        }
    };
    let kind = if removable { "USB" } else { "integrado" };
    (format!("{chip} ({kind})"), removable)
}

/// El adaptador que describe `spec`: `auto` (→ `None`), la MAC, `hciN` o
/// parte de su nombre.
pub fn pick(adapters: &[BtAdapter], spec: &str) -> anyhow::Result<Option<BtAdapter>> {
    let spec = spec.trim();
    if spec.is_empty() || spec.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    let lower = spec.to_lowercase();
    adapters
        .iter()
        .find(|a| a.address.eq_ignore_ascii_case(spec) || a.name == lower)
        .or_else(|| {
            adapters
                .iter()
                .find(|a| a.label.to_lowercase().contains(&lower))
        })
        .cloned()
        .map(Some)
        .ok_or_else(|| anyhow::anyhow!("no hay ningún adaptador Bluetooth «{spec}»"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(name: &str, address: &str, label: &str) -> BtAdapter {
        BtAdapter {
            name: name.into(),
            address: address.into(),
            label: label.into(),
            removable: label.contains("USB"),
            powered: true,
            in_use: false,
        }
    }

    #[test]
    fn adapters_are_picked_by_mac_name_or_label() {
        let list = [
            adapter("hci0", "C8:15:4E:22:89:53", "Intel (integrado)"),
            adapter("hci1", "00:1A:7D:DA:71:11", "CSR8510 A10 (USB)"),
        ];
        assert_eq!(pick(&list, "auto").unwrap(), None);
        assert_eq!(pick(&list, "").unwrap(), None);
        assert_eq!(
            pick(&list, "00:1a:7d:da:71:11").unwrap().unwrap().name,
            "hci1"
        );
        assert_eq!(pick(&list, "hci0").unwrap().unwrap().name, "hci0");
        assert_eq!(pick(&list, "usb").unwrap().unwrap().name, "hci1");
        assert!(pick(&list, "hci7").is_err());
    }
}
