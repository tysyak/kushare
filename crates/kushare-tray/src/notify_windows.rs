//! Notificaciones en Windows: toasts nativos (WinRT
//! `Windows.UI.Notifications`) con botones y campo de respuesta.
//!
//! Una app sin paquete MSIX necesita un AppUserModelID registrado para que
//! Windows muestre sus toasts con su nombre: se crea al conectar en
//! `HKCU\Software\Classes\AppUserModelId\org.kushare.Kushare` (sin
//! permisos de administrador). Los clics llegan por el evento `Activated`
//! mientras el daemon corre; cada toast lleva como etiqueta su id, así se
//! puede reemplazar o cerrar como en freedesktop.

use super::{INLINE_REPLY_ACTION, MirrorNotification, NotifierEvent};
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::{IReference, TypedEventHandler};
use windows::UI::Notifications::{
    ToastActivatedEventArgs, ToastDismissalReason, ToastDismissedEventArgs, ToastNotification,
    ToastNotificationManager, ToastNotifier,
};
use windows::core::{HSTRING, IInspectable, Interface};

/// AppUserModelID de kushare.
pub const AUMID: &str = "org.kushare.Kushare";
const GROUP: &str = "kushare";
/// Id del campo de respuesta en el XML del toast.
const REPLY_INPUT: &str = "reply";

type Listeners = Arc<Mutex<Vec<mpsc::Sender<NotifierEvent>>>>;

pub struct Notifier<'a> {
    toasts: ToastNotifier,
    next: AtomicU32,
    listeners: Listeners,
    _life: PhantomData<&'a ()>,
}

// SAFETY: los objetos WinRT de notificaciones son ágiles (se pueden usar
// desde cualquier hilo).
unsafe impl Send for Notifier<'_> {}
unsafe impl Sync for Notifier<'_> {}

impl Notifier<'static> {
    pub async fn connect() -> anyhow::Result<Self> {
        if let Err(err) = register_aumid() {
            tracing::warn!(%err, "no se pudo registrar el AppUserModelID de kushare");
        }
        let toasts = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?;
        Ok(Self {
            toasts,
            next: AtomicU32::new(1),
            listeners: Arc::default(),
            _life: PhantomData,
        })
    }

    pub async fn events(&self) -> anyhow::Result<mpsc::Receiver<NotifierEvent>> {
        let (tx, rx) = mpsc::channel(64);
        self.listeners.lock().expect("mutex envenenado").push(tx);
        Ok(rx)
    }
}

impl Notifier<'_> {
    pub fn unique_name(&self) -> Option<String> {
        None
    }

    pub async fn capabilities(&self) -> Vec<String> {
        ["actions", "body", "inline-reply", "persistence"]
            .map(String::from)
            .to_vec()
    }

    pub async fn notify_full(&self, n: &MirrorNotification) -> anyhow::Result<u32> {
        let id = if n.replaces_id != 0 {
            n.replaces_id
        } else {
            self.next.fetch_add(1, Ordering::Relaxed)
        };
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(toast_xml(n)))?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        toast.SetTag(&HSTRING::from(id.to_string()))?;
        toast.SetGroup(&HSTRING::from(GROUP))?;

        let listeners = self.listeners.clone();
        toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, args| {
                let Some(args) = args.as_ref() else {
                    return Ok(());
                };
                let args: ToastActivatedEventArgs = args.cast()?;
                let action = args.Arguments()?.to_string();
                let event = if action == INLINE_REPLY_ACTION {
                    let text = args
                        .UserInput()
                        .and_then(|input| input.Lookup(&HSTRING::from(REPLY_INPUT)))
                        .and_then(|v| v.cast::<IReference<HSTRING>>()?.Value())
                        .map(|h| h.to_string())
                        .unwrap_or_default();
                    NotifierEvent::Replied { id, text }
                } else {
                    NotifierEvent::ActionInvoked { id, action }
                };
                send(&listeners, event);
                Ok(())
            },
        ))?;
        let listeners = self.listeners.clone();
        toast.Dismissed(&TypedEventHandler::<
            ToastNotification,
            ToastDismissedEventArgs,
        >::new(move |_, args| {
            let by_user = args
                .as_ref()
                .and_then(|a| a.Reason().ok())
                .is_some_and(|r| r == ToastDismissalReason::UserCanceled);
            send(&listeners, NotifierEvent::Closed { id, by_user });
            Ok(())
        }))?;
        self.toasts.Show(&toast)?;
        Ok(id)
    }

    /// Quita el toast de la pantalla y del centro de actividades.
    pub async fn close(&self, id: u32) -> anyhow::Result<()> {
        ToastNotificationManager::History()?.RemoveGroupedTagWithId(
            &HSTRING::from(id.to_string()),
            &HSTRING::from(GROUP),
            &HSTRING::from(AUMID),
        )?;
        Ok(())
    }

    pub async fn notify(&self, summary: &str, body: &str) -> anyhow::Result<u32> {
        self.notify_full(&MirrorNotification {
            app_name: "kushare".into(),
            summary: summary.into(),
            body: body.into(),
            ..Default::default()
        })
        .await
    }
}

fn send(listeners: &Listeners, event: NotifierEvent) {
    let mut list = listeners.lock().expect("mutex envenenado");
    list.retain(|tx| !tx.is_closed());
    for tx in list.iter() {
        let _ = tx.try_send(event.clone());
    }
}

/// XML del toast (esquema `ToastGeneric`).
fn toast_xml(n: &MirrorNotification) -> String {
    let mut xml = String::from(r#"<toast launch="default""#);
    // Persistente (PIN, llamadas…): «reminder» no se va solo, pero necesita
    // al menos un botón; si no hay, se queda el tiempo largo.
    if n.persistent {
        if n.actions.is_empty() && n.inline_reply_placeholder.is_none() {
            xml.push_str(r#" duration="long""#);
        } else {
            xml.push_str(r#" scenario="reminder""#);
        }
    }
    xml.push_str(r#"><visual><binding template="ToastGeneric">"#);
    xml.push_str(&format!("<text>{}</text>", escape(&n.summary)));
    if !n.body.is_empty() {
        xml.push_str(&format!("<text>{}</text>", escape(&n.body)));
    }
    if !n.app_name.is_empty() && n.app_name != "kushare" {
        xml.push_str(&format!(
            r#"<text placement="attribution">{}</text>"#,
            escape(&n.app_name)
        ));
    }
    if let Some(icon) = &n.icon_path {
        xml.push_str(&format!(
            r#"<image placement="appLogoOverride" src="{}"/>"#,
            escape(&icon.to_string_lossy())
        ));
    }
    xml.push_str("</binding></visual>");
    if !n.actions.is_empty() || n.inline_reply_placeholder.is_some() {
        xml.push_str("<actions>");
        if let Some(placeholder) = &n.inline_reply_placeholder {
            xml.push_str(&format!(
                r#"<input id="{REPLY_INPUT}" type="text" placeHolderContent="{}"/>"#,
                escape(placeholder)
            ));
        }
        // Windows admite como mucho 5 botones.
        for (key, label) in n.actions.iter().filter(|(k, _)| k != "default").take(5) {
            xml.push_str(&format!(
                r#"<action content="{}" arguments="{}" activationType="foreground"/>"#,
                escape(label),
                escape(key)
            ));
        }
        if n.inline_reply_placeholder.is_some() {
            xml.push_str(&format!(
                r#"<action content="Responder" arguments="{INLINE_REPLY_ACTION}" hint-inputId="{REPLY_INPUT}" activationType="foreground"/>"#
            ));
        }
        xml.push_str("</actions>");
    }
    xml.push_str("</toast>");
    xml
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Registra el AppUserModelID con su nombre (y el icono junto al ejecutable,
/// si lo hay).
fn register_aumid() -> windows::core::Result<()> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    let path = HSTRING::from(format!(r"Software\Classes\AppUserModelId\{AUMID}"));
    let mut key = HKEY::default();
    // SAFETY: llamadas al registro con cadenas terminadas en cero que viven
    // durante la llamada; la clave se cierra al final.
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &path,
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let set = |name: &str, value: &str| {
            let wide: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2);
            let _ = RegSetValueExW(key, &HSTRING::from(name), None, REG_SZ, Some(bytes));
        };
        set("DisplayName", "kushare");
        if let Some(icon) = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join("kushare.png")))
            .filter(|p| p.is_file())
        {
            set("IconUri", &icon.to_string_lossy());
        }
        let _ = RegCloseKey(key);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escapes_and_adds_buttons() {
        let xml = toast_xml(&MirrorNotification {
            summary: "Ana <3".into(),
            body: "¿vienes & traes \"pan\"?".into(),
            actions: vec![
                ("ok".into(), "Sí".into()),
                ("default".into(), String::new()),
            ],
            inline_reply_placeholder: Some("Escribe…".into()),
            ..Default::default()
        });
        assert!(xml.contains("<text>Ana &lt;3</text>"));
        assert!(xml.contains("&amp; traes &quot;pan&quot;"));
        assert!(xml.contains(r#"arguments="ok""#));
        assert!(!xml.contains(r#"arguments="default""#));
        assert!(xml.contains(r#"hint-inputId="reply""#));
        assert!(
            XmlDocument::new()
                .unwrap()
                .LoadXml(&HSTRING::from(xml))
                .is_ok()
        );
    }
}
