//! Permiso para que un teléfono controle este PC (touchpad, teclado y
//! segunda pantalla). La primera vez en cada conexión se pregunta con una
//! notificación: *Permitir* (hasta que el teléfono se desconecte),
//! *Permitir siempre* (`screen.toml`, lista `remote`) o *Rechazar* (no se
//! vuelve a preguntar en [`DENY_QUIET`]). Bloquear el PC no lo necesita.

use super::screen::{self, Scope, Screens};
use kushare_i18n::{t, tf};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Tras un «Rechazar» (o sin respuesta), lo que llegue se ignora sin
/// volver a preguntar durante este tiempo.
pub const DENY_QUIET: Duration = Duration::from_secs(5 * 60);

#[derive(Clone)]
enum State {
    /// Esperando respuesta: el canal avisa al terminar.
    Asking(watch::Receiver<Option<bool>>),
    Allowed,
    Denied(Instant),
}

pub struct RemotePermission {
    screens: Screens,
    state: Mutex<HashMap<String, State>>,
}

impl RemotePermission {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            screens: Screens::new(),
            state: Mutex::new(HashMap::new()),
        })
    }

    /// Sin esperar: `true` si ya hay permiso. Si no se ha preguntado, lanza
    /// la pregunta (lo que llega mientras tanto se descarta).
    pub fn check(self: &Arc<Self>, peer: &str, name: &str) -> bool {
        match self.lookup(peer) {
            Some(answer) => answer,
            None => {
                let (this, peer, name) = (self.clone(), peer.to_string(), name.to_string());
                tokio::spawn(async move { this.ask(&peer, &name).await });
                false
            }
        }
    }

    /// Espera la respuesta (preguntando si hace falta).
    pub async fn ask(self: &Arc<Self>, peer: &str, name: &str) -> bool {
        if let Some(answer) = self.lookup(peer) {
            return answer;
        }
        // ¿Ya se está preguntando? Esperar a esa pregunta.
        let waiting = match self.state.lock().expect("mutex envenenado").get(peer) {
            Some(State::Asking(rx)) => Some(rx.clone()),
            _ => None,
        };
        if let Some(mut rx) = waiting {
            let _ = rx.wait_for(|v| v.is_some()).await;
            return self.lookup(peer).unwrap_or(false);
        }
        let (tx, rx) = watch::channel(None);
        self.state
            .lock()
            .expect("mutex envenenado")
            .insert(peer.to_string(), State::Asking(rx));
        let allowed = self
            .screens
            .ask_with(
                peer,
                tf("daemon.remote_ask", &[("name", &name)]),
                t("daemon.remote_ask_detail").into(),
                Scope::Remote,
            )
            .await;
        tracing::info!(%peer, allowed, "permiso de control remoto");
        self.state.lock().expect("mutex envenenado").insert(
            peer.to_string(),
            if allowed {
                State::Allowed
            } else {
                State::Denied(Instant::now())
            },
        );
        let _ = tx.send(Some(allowed));
        allowed
    }

    /// `Some(respuesta)` si ya se sabe; `None` si hay que preguntar (o se
    /// está preguntando: entonces `Some(false)` para no repetir).
    fn lookup(&self, peer: &str) -> Option<bool> {
        if screen::remote_always_allowed(peer) {
            return Some(true);
        }
        match self.state.lock().expect("mutex envenenado").get(peer) {
            Some(State::Allowed) => Some(true),
            Some(State::Asking(_)) => Some(false),
            Some(State::Denied(t)) if t.elapsed() < DENY_QUIET => Some(false),
            _ => None,
        }
    }

    /// Permiso dado desde este PC (p. ej. al ofrecer la segunda pantalla).
    pub fn grant(&self, peer: &str) {
        self.state
            .lock()
            .expect("mutex envenenado")
            .insert(peer.to_string(), State::Allowed);
    }

    /// Retira el permiso (también el «siempre»): la próxima vez se pregunta.
    pub fn forget(&self, peer: &str) -> anyhow::Result<()> {
        self.state.lock().expect("mutex envenenado").remove(peer);
        screen::set_remote_always(peer, false)
    }

    /// Al desconectarse se olvida el «Permitir» (no el «siempre» ni un rechazo reciente).
    pub fn peer_gone(&self, peer: &str) {
        let mut state = self.state.lock().expect("mutex envenenado");
        if matches!(state.get(peer), Some(State::Allowed | State::Asking(_))) {
            state.remove(peer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER: &str = "telefono-de-prueba-sin-permiso-permanente";

    #[test]
    fn grant_lasts_until_disconnect() {
        let p = RemotePermission::new();
        assert_eq!(p.lookup(PEER), None, "sin preguntar todavía");
        p.grant(PEER);
        assert_eq!(p.lookup(PEER), Some(true));
        p.peer_gone(PEER);
        assert_eq!(p.lookup(PEER), None, "al desconectar se vuelve a preguntar");
    }

    #[test]
    fn denial_is_quiet_and_survives_disconnect() {
        let p = RemotePermission::new();
        p.state
            .lock()
            .unwrap()
            .insert(PEER.into(), State::Denied(Instant::now()));
        assert_eq!(p.lookup(PEER), Some(false));
        p.peer_gone(PEER);
        assert_eq!(
            p.lookup(PEER),
            Some(false),
            "reconectar no salta el rechazo"
        );
        p.state.lock().unwrap().insert(
            PEER.into(),
            State::Denied(Instant::now() - DENY_QUIET - Duration::from_secs(1)),
        );
        assert_eq!(
            p.lookup(PEER),
            None,
            "pasado el plazo se puede volver a preguntar"
        );
    }

    #[test]
    fn asking_drops_input_without_asking_again() {
        let p = RemotePermission::new();
        let (_tx, rx) = watch::channel(None);
        p.state
            .lock()
            .unwrap()
            .insert(PEER.into(), State::Asking(rx));
        assert_eq!(p.lookup(PEER), Some(false));
    }
}
