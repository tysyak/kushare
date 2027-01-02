//! Sin motor de notificaciones propio (macOS por ahora): se escriben en el
//! registro y se dan por mostradas, para que el daemon funcione igual.

use super::{MirrorNotification, NotifierEvent};
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU32, Ordering};

pub struct Notifier<'a> {
    next: AtomicU32,
    _life: PhantomData<&'a ()>,
}

impl Notifier<'static> {
    pub async fn connect() -> anyhow::Result<Self> {
        Ok(Self {
            next: AtomicU32::new(1),
            _life: PhantomData,
        })
    }

    pub async fn events(&self) -> anyhow::Result<tokio::sync::mpsc::Receiver<NotifierEvent>> {
        // Nadie manda eventos: el emisor se guarda para que el canal no se
        // cierre (un canal cerrado pararía el bucle del daemon).
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        std::mem::forget(tx);
        Ok(rx)
    }
}

impl Notifier<'_> {
    pub fn unique_name(&self) -> Option<String> {
        None
    }

    pub async fn capabilities(&self) -> Vec<String> {
        vec!["body".into()]
    }

    pub async fn notify_full(&self, n: &MirrorNotification) -> anyhow::Result<u32> {
        tracing::info!(summary = %n.summary, body = %n.body, "notificación");
        Ok(if n.replaces_id != 0 {
            n.replaces_id
        } else {
            self.next.fetch_add(1, Ordering::Relaxed)
        })
    }

    pub async fn close(&self, _id: u32) -> anyhow::Result<()> {
        Ok(())
    }

    pub async fn notify(&self, summary: &str, body: &str) -> anyhow::Result<u32> {
        self.notify_full(&MirrorNotification {
            summary: summary.into(),
            body: body.into(),
            ..Default::default()
        })
        .await
    }
}
