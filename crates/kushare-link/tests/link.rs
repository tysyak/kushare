//! Tests de extremo a extremo del enlace entre dos `LinkManager` reales,
//! conectados por streams en memoria a través de un proxy que permite
//! cortar la conexión (EOF) o congelarla (sin EOF, como un peer colgado).

use kushare_link::{
    ConnectIntent, Direction, LinkConfig, LinkEvent, LinkManager, LocalDevice, NotificationAction,
    NotificationData, Transport,
};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::mpsc::UnboundedReceiver;

const WAIT: Duration = Duration::from_secs(5);

fn fast_config() -> LinkConfig {
    LinkConfig {
        handshake_timeout: Duration::from_secs(3),
        pairing_timeout: Duration::from_secs(3),
        ping_interval: Duration::from_millis(100),
        idle_timeout: Duration::from_millis(500),
        bt_ping_interval: Duration::from_millis(100),
        bt_idle_timeout: Duration::from_millis(500),
        write_timeout: Duration::from_secs(2),
        reconnect_min: Duration::from_millis(50),
        reconnect_max: Duration::from_millis(200),
        bulk_idle: Duration::from_millis(400),
    }
}

struct Node {
    mgr: LinkManager,
    events: UnboundedReceiver<LinkEvent>,
}

fn node(dir: &Path, name: &str) -> Node {
    let (mgr, events) = LinkManager::open(
        &dir.join(name).join("config"),
        &dir.join(name).join("cache"),
        LocalDevice {
            name: name.to_string(),
            kind: "test".into(),
            bt_address: None,
            capabilities: vec!["notifications".into()],
        },
        fast_config(),
    )
    .unwrap();
    Node { mgr, events }
}

impl Node {
    /// Siguiente evento que cumpla `pred` (descarta los demás).
    async fn wait_for(&mut self, what: &str, pred: impl Fn(&LinkEvent) -> bool) -> LinkEvent {
        tokio::time::timeout(WAIT, async {
            loop {
                let event = self.events.recv().await.expect("canal de eventos cerrado");
                if pred(&event) {
                    return event;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no llegó el evento esperado: {what}"))
    }

    async fn next_notification(&mut self) -> kushare_link::RemoteNotification {
        match self
            .wait_for("NotificationPosted", |e| {
                matches!(e, LinkEvent::NotificationPosted { .. })
            })
            .await
        {
            LinkEvent::NotificationPosted { notification, .. } => notification,
            _ => unreachable!(),
        }
    }
}

/// Proxy entre los dos extremos.
#[derive(Clone)]
struct Proxy {
    frozen: Arc<AtomicBool>,
    tasks: Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>>,
}

impl Proxy {
    fn new() -> (Self, DuplexStream, DuplexStream) {
        let (a, proxy_a) = tokio::io::duplex(1 << 20);
        let (proxy_b, b) = tokio::io::duplex(1 << 20);
        let proxy = Self {
            frozen: Arc::default(),
            tasks: Arc::default(),
        };
        let (ra, wa) = tokio::io::split(proxy_a);
        let (rb, wb) = tokio::io::split(proxy_b);
        let t1 = tokio::spawn(pump(ra, wb, proxy.frozen.clone()));
        let t2 = tokio::spawn(pump(rb, wa, proxy.frozen.clone()));
        proxy
            .tasks
            .lock()
            .unwrap()
            .extend([t1.abort_handle(), t2.abort_handle()]);
        (proxy, a, b)
    }

    /// Deja de reenviar datos sin cerrar nada.
    fn freeze(&self) {
        self.frozen.store(true, Ordering::SeqCst);
    }

    /// Cierra ambos lados (los extremos ven EOF).
    fn cut(&self) {
        for task in self.tasks.lock().unwrap().drain(..) {
            task.abort();
        }
    }
}

async fn pump(
    mut r: tokio::io::ReadHalf<DuplexStream>,
    mut w: tokio::io::WriteHalf<DuplexStream>,
    frozen: Arc<AtomicBool>,
) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let Ok(n) = r.read(&mut buf).await else {
            return;
        };
        if n == 0 {
            return;
        }
        while frozen.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        if w.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

/// Espera a que `cond` se cumpla (p. ej. que un cambio de configuración
/// hecho en el otro lado haya llegado). No sirve esperar a `ConfigChanged`:
/// también se emite por los cambios locales.
async fn eventually(what: &str, cond: impl Fn() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !cond() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no se cumplió: {what}"));
}

fn test_transport() -> Transport {
    Transport::Other("test".into())
}

/// `a` conecta a `b` (b acepta) con `intent`, sin intervenir en el PIN.
async fn link(
    a: &Node,
    b: &Node,
    intent: ConnectIntent,
) -> (Proxy, anyhow::Result<String>, anyhow::Result<String>) {
    let (proxy, sa, sb) = Proxy::new();
    let (ra, rb) = tokio::join!(
        a.mgr.connect(sa, test_transport(), intent),
        b.mgr.accept(sb, test_transport()),
    );
    (proxy, ra, rb)
}

/// Empareja `a` con `b` respondiendo `accept_a`/`accept_b` al PIN.
/// Devuelve los PIN que vio cada lado y los resultados de conexión.
async fn pair(
    a: &mut Node,
    b: &mut Node,
    accept_a: bool,
    accept_b: bool,
) -> (
    Proxy,
    String,
    String,
    anyhow::Result<String>,
    anyhow::Result<String>,
) {
    let (proxy, sa, sb) = Proxy::new();
    let (mgr_a, mgr_b) = (a.mgr.clone(), b.mgr.clone());
    let task_a = tokio::spawn(async move {
        mgr_a
            .connect(sa, test_transport(), ConnectIntent::Pair)
            .await
    });
    let task_b = tokio::spawn(async move { mgr_b.accept(sb, test_transport()).await });

    let mut pins = Vec::new();
    for (n, accept) in [(&mut *a, accept_a), (&mut *b, accept_b)] {
        let LinkEvent::PairingRequested { device_id, pin, .. } = n
            .wait_for("PairingRequested", |e| {
                matches!(e, LinkEvent::PairingRequested { .. })
            })
            .await
        else {
            unreachable!()
        };
        assert!(n.mgr.respond_pairing(&device_id, accept));
        pins.push(pin);
    }
    let (ra, rb) = (task_a.await.unwrap(), task_b.await.unwrap());
    (proxy, pins.remove(0), pins.remove(0), ra, rb)
}

async fn paired(dir: &Path) -> (Node, Node, Proxy) {
    let mut a = node(dir, "a");
    let mut b = node(dir, "b");
    let (proxy, _, _, ra, rb) = pair(&mut a, &mut b, true, true).await;
    ra.unwrap();
    rb.unwrap();
    for n in [&mut a, &mut b] {
        n.wait_for("PeerConnected", |e| {
            matches!(e, LinkEvent::PeerConnected { .. })
        })
        .await;
    }
    (a, b, proxy)
}

fn notification(key: &str, app: &str) -> NotificationData {
    NotificationData {
        key: key.into(),
        app_id: app.into(),
        app_name: app.to_uppercase(),
        title: format!("título {key}"),
        text: format!("texto {key}"),
        timestamp_ms: 1_700_000_000_000,
        icon_png: Some(format!("png de {app}").into_bytes()),
        actions: vec![
            NotificationAction {
                id: "read".into(),
                label: "Marcar como leído".into(),
                is_reply: false,
            },
            NotificationAction {
                id: "reply".into(),
                label: "Responder".into(),
                is_reply: true,
            },
        ],
    }
}

#[tokio::test]
async fn pairing_with_matching_pin_links_both_sides() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = node(dir.path(), "a");
    let mut b = node(dir.path(), "b");

    let (_proxy, pin_a, pin_b, ra, rb) = pair(&mut a, &mut b, true, true).await;
    assert_eq!(pin_a, pin_b, "ambos lados deben mostrar el mismo PIN");
    assert_eq!(ra.unwrap(), b.mgr.device_id());
    assert_eq!(rb.unwrap(), a.mgr.device_id());

    let peers_a = a.mgr.peers();
    assert_eq!(peers_a.len(), 1);
    assert_eq!(peers_a[0].device_name, "b");
    assert!(peers_a[0].connected);
    assert!(peers_a[0].outgoing_enabled && peers_a[0].incoming_enabled);
    assert!(b.mgr.is_connected(a.mgr.device_id()));
}

#[tokio::test]
async fn pairing_rejected_on_one_side_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = node(dir.path(), "a");
    let mut b = node(dir.path(), "b");

    let (_proxy, _, _, ra, rb) = pair(&mut a, &mut b, true, false).await;
    assert!(ra.is_err() && rb.is_err());
    for n in [&mut a, &mut b] {
        let finished = n
            .wait_for("PairingFinished", |e| {
                matches!(e, LinkEvent::PairingFinished { .. })
            })
            .await;
        assert!(matches!(
            finished,
            LinkEvent::PairingFinished {
                accepted: false,
                ..
            }
        ));
        assert!(n.mgr.peers().is_empty());
    }
}

#[tokio::test]
async fn reconnect_after_restart_needs_no_pin() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b, proxy) = paired(dir.path()).await;
    let (id_a, id_b) = (a.mgr.device_id().to_string(), b.mgr.device_id().to_string());
    proxy.cut();
    drop((a, b));

    // "Reinicio": gestores nuevos leyendo la misma identidad y peers.toml.
    let mut a = node(dir.path(), "a");
    let mut b = node(dir.path(), "b");
    assert_eq!(a.mgr.device_id(), id_a);
    let (_proxy, ra, rb) = link(&a, &b, ConnectIntent::Reconnect).await;
    assert_eq!(ra.unwrap(), id_b);
    assert_eq!(rb.unwrap(), id_a);

    let first = a
        .wait_for("PeerConnected", |e| {
            matches!(
                e,
                LinkEvent::PeerConnected { .. } | LinkEvent::PairingRequested { .. }
            )
        })
        .await;
    assert!(
        matches!(first, LinkEvent::PeerConnected { .. }),
        "no debe pedir PIN: {first:?}"
    );
    b.wait_for("PeerConnected", |e| {
        matches!(e, LinkEvent::PeerConnected { .. })
    })
    .await;
}

#[tokio::test]
async fn unknown_device_cannot_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let (_a, b, _proxy) = paired(dir.path()).await;
    let stranger = node(dir.path(), "intruso");

    let (_proxy, r_stranger, r_b) = link(&stranger, &b, ConnectIntent::Reconnect).await;
    assert!(r_stranger.is_err());
    assert!(r_b.is_err());
    assert_eq!(
        b.mgr.peers().len(),
        1,
        "B no debe aprender nada del intruso"
    );
}

#[tokio::test]
async fn notifications_respect_direction_and_app_filter_set_from_either_side() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b, _proxy) = paired(dir.path()).await;
    let id_a = a.mgr.device_id().to_string();
    let id_b = b.mgr.device_id().to_string();

    // Llega con su icono, guardado en caché.
    a.mgr.post_local_notification(notification("1", "chat"));
    let got = b.next_notification().await;
    assert_eq!(got.key, "1");
    assert_eq!(got.title, "título 1");
    assert_eq!(got.actions.len(), 2);
    let icon = got.icon_path.expect("icono en caché");
    assert_eq!(std::fs::read(icon).unwrap(), b"png de chat");

    // El icono no se reenvía, pero el receptor lo sigue resolviendo.
    a.mgr.post_local_notification(notification("2", "chat"));
    assert!(b.next_notification().await.icon_path.is_some());

    // B (receptor) bloquea la app "chat"; A (emisor) se entera.
    b.mgr
        .set_app_blocked(&id_a, Direction::Incoming, "chat", true)
        .unwrap();
    eventually("A ve el bloqueo hecho en B", || {
        a.mgr.peers()[0].outgoing_blocked == ["chat"]
    })
    .await;
    a.mgr.post_local_notification(notification("3", "chat"));
    a.mgr.post_local_notification(notification("4", "mail"));
    assert_eq!(
        b.next_notification().await.key,
        "4",
        "la de 'chat' debe filtrarse"
    );
    // B ya conoce ambas apps de A para su UI de filtro.
    let apps: Vec<String> = b.mgr.peers()[0]
        .peer_apps
        .iter()
        .map(|(id, _)| id.clone())
        .collect();
    assert_eq!(apps, ["chat", "mail"]);

    // A (emisor) desactiva desde su lado la dirección A→B; B lo ve.
    a.mgr
        .set_direction(&id_b, Direction::Outgoing, false)
        .unwrap();
    eventually("B ve A→B apagada", || !b.mgr.peers()[0].incoming_enabled).await;

    // B la reactiva desde el otro lado; A lo ve y vuelve a enviar.
    b.mgr
        .set_direction(&id_a, Direction::Incoming, true)
        .unwrap();
    eventually("A ve A→B encendida de nuevo", || {
        a.mgr.peers()[0].outgoing_enabled
    })
    .await;
    a.mgr.post_local_notification(notification("5", "mail"));
    assert_eq!(b.next_notification().await.key, "5");

    // La otra dirección es independiente: B→A sigue activa.
    b.mgr.post_local_notification(notification("b1", "sms"));
    assert_eq!(a.next_notification().await.key, "b1");
}

#[tokio::test]
async fn dismissals_actions_and_replies_reach_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b, _proxy) = paired(dir.path()).await;
    let id_a = a.mgr.device_id().to_string();

    a.mgr.post_local_notification(notification("k", "chat"));
    b.next_notification().await;

    b.mgr.invoke_remote_action(&id_a, "k", "read");
    assert_eq!(
        a.wait_for("ActionRequested", |e| matches!(
            e,
            LinkEvent::ActionRequested { .. }
        ))
        .await,
        LinkEvent::ActionRequested {
            device_id: b.mgr.device_id().into(),
            key: "k".into(),
            action_id: "read".into()
        }
    );

    b.mgr.reply_remote(&id_a, "k", "reply", "¡hola!");
    let LinkEvent::ReplyRequested { text, .. } = a
        .wait_for("ReplyRequested", |e| {
            matches!(e, LinkEvent::ReplyRequested { .. })
        })
        .await
    else {
        unreachable!()
    };
    assert_eq!(text, "¡hola!");

    // Descartar el espejo en B pide a A cancelar la original…
    b.mgr.dismiss_remote_notification(&id_a, "k");
    let dismiss = a
        .wait_for("DismissLocal", |e| {
            matches!(e, LinkEvent::DismissLocal { .. })
        })
        .await;
    assert!(matches!(dismiss, LinkEvent::DismissLocal { key, .. } if key == "k"));

    // …y cuando la original desaparece en A, B cierra su espejo.
    a.mgr.remove_local_notification("k");
    let removed = b
        .wait_for("NotificationRemoved", |e| {
            matches!(e, LinkEvent::NotificationRemoved { .. })
        })
        .await;
    assert!(matches!(removed, LinkEvent::NotificationRemoved { key, .. } if key == "k"));
}

#[tokio::test]
async fn unpair_propagates_to_the_other_side() {
    let dir = tempfile::tempdir().unwrap();
    let (a, mut b, _proxy) = paired(dir.path()).await;

    a.mgr.unpair(b.mgr.device_id()).unwrap();
    b.wait_for("PeerUnpaired", |e| {
        matches!(e, LinkEvent::PeerUnpaired { .. })
    })
    .await;
    assert!(a.mgr.peers().is_empty());
    assert!(b.mgr.peers().is_empty());
}

#[tokio::test]
async fn frozen_peer_is_dropped_by_keepalive() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b, proxy) = paired(dir.path()).await;

    proxy.freeze();
    for n in [&mut a, &mut b] {
        n.wait_for("PeerDisconnected", |e| {
            matches!(e, LinkEvent::PeerDisconnected { .. })
        })
        .await;
        assert!(!n.mgr.peers()[0].connected);
    }
}

/// Sin tráfico, los pings (que cada lado omite si acaba de recibir algo)
/// bastan para que ninguno de los dos dé el enlace por muerto.
#[tokio::test]
async fn idle_link_survives_on_keepalive_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b, _proxy) = paired(dir.path()).await;

    // Cuatro veces el `idle_timeout` de `fast_config`.
    tokio::time::sleep(Duration::from_secs(2)).await;
    for n in [&mut a, &mut b] {
        assert!(n.mgr.peers()[0].connected);
        while let Ok(event) = n.events.try_recv() {
            assert!(
                !matches!(event, LinkEvent::PeerDisconnected { .. }),
                "el enlace no debe cerrarse por inactividad"
            );
        }
    }
}

#[tokio::test]
async fn duplicate_links_resolve_to_a_single_working_one() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b, _proxy1) = paired(dir.path()).await;

    // B marca también hacia A mientras el primer enlace sigue vivo.
    let (_proxy2, _, _) = link(&b, &a, ConnectIntent::Reconnect).await;

    assert!(a.mgr.is_connected(b.mgr.device_id()));
    assert!(b.mgr.is_connected(a.mgr.device_id()));
    // Ambos lados deben haberse quedado con EL MISMO enlace: si no, esto
    // se perdería por el camino.
    a.mgr.post_local_notification(notification("d1", "chat"));
    assert_eq!(b.next_notification().await.key, "d1");
    b.mgr.post_local_notification(notification("d2", "chat"));
    assert_eq!(a.next_notification().await.key, "d2");
}

#[tokio::test]
async fn config_changed_while_offline_converges_on_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b, proxy) = paired(dir.path()).await;
    let (id_a, id_b) = (a.mgr.device_id().to_string(), b.mgr.device_id().to_string());
    proxy.cut();
    drop((a, b));

    let a = node(dir.path(), "a");
    let b = node(dir.path(), "b");
    // Sin enlace: A apaga A→B una vez; B la apaga y la vuelve a encender
    // (versión mayor) → al reconectar debe ganar "encendida" en ambos.
    a.mgr
        .set_direction(&id_b, Direction::Outgoing, false)
        .unwrap();
    b.mgr
        .set_direction(&id_a, Direction::Incoming, false)
        .unwrap();
    b.mgr
        .set_direction(&id_a, Direction::Incoming, true)
        .unwrap();
    // Y B bloquea una app de A sin que A lo sepa todavía.
    b.mgr
        .set_app_blocked(&id_a, Direction::Incoming, "juego", true)
        .unwrap();

    let (_proxy, ra, rb) = link(&a, &b, ConnectIntent::Reconnect).await;
    ra.unwrap();
    rb.unwrap();

    eventually("la configuración converge", || {
        let pa = &a.mgr.peers()[0];
        let pb = &b.mgr.peers()[0];
        pa.outgoing_enabled && pb.incoming_enabled && pa.outgoing_blocked == ["juego"]
    })
    .await;
}

/// Dialer de prueba: cada intento crea un proxy nuevo y hace que `target`
/// acepte el otro extremo.
struct TestDialer {
    target: LinkManager,
    attempts: Arc<std::sync::atomic::AtomicUsize>,
}

impl kushare_link::Dialer for TestDialer {
    fn dial(&self, _peer: kushare_link::PeerRecord) -> kushare_link::DialFuture {
        let target = self.target.clone();
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let (proxy, ours, theirs) = Proxy::new();
            tokio::spawn(async move {
                let _keep = proxy;
                let _ = target.accept(theirs, test_transport()).await;
                std::future::pending::<()>().await;
            });
            Ok((
                Box::new(ours) as Box<dyn kushare_link::LinkStream>,
                test_transport(),
            ))
        })
    }
}

#[tokio::test]
async fn reconnect_loop_restores_a_dropped_link() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b, proxy) = paired(dir.path()).await;
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dialer = TestDialer {
        target: b.mgr.clone(),
        attempts: attempts.clone(),
    };
    let mgr = a.mgr.clone();
    let reconnect = tokio::spawn(async move { mgr.run_reconnect(dialer).await });

    // Mientras el enlace está vivo, el bucle no marca a nadie.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(attempts.load(Ordering::SeqCst), 0);

    proxy.cut();
    a.wait_for("PeerDisconnected", |e| {
        matches!(e, LinkEvent::PeerDisconnected { .. })
    })
    .await;
    a.wait_for("PeerConnected", |e| {
        matches!(e, LinkEvent::PeerConnected { .. })
    })
    .await;
    eventually("B también reconectado", || {
        b.mgr.is_connected(a.mgr.device_id())
    })
    .await;

    a.mgr.post_local_notification(notification("r", "chat"));
    assert_eq!(b.next_notification().await.key, "r");
    reconnect.abort();
}

/// Dialer cuya «dirección de B» la tiene ahora C (DHCP la reasignó).
struct StaleAddressDialer {
    c: LinkManager,
    addr: std::net::SocketAddr,
    attempts: Arc<std::sync::atomic::AtomicUsize>,
}

impl kushare_link::Dialer for StaleAddressDialer {
    fn dial(&self, _peer: kushare_link::PeerRecord) -> kushare_link::DialFuture {
        let (c, addr) = (self.c.clone(), self.addr);
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let (proxy, ours, theirs) = Proxy::new();
            tokio::spawn(async move {
                let _keep = proxy;
                let _ = c.accept(theirs, test_transport()).await;
                std::future::pending::<()>().await;
            });
            Ok((
                Box::new(ours) as Box<dyn kushare_link::LinkStream>,
                Transport::Tcp(addr),
            ))
        })
    }
}

#[tokio::test]
async fn reconnect_forgets_an_address_now_owned_by_another_peer() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, b, proxy_ab) = paired(dir.path()).await;
    let mut c = node(dir.path(), "c");
    let (_proxy_ac, _, _, ra, rc) = pair(&mut a, &mut c, true, true).await;
    ra.unwrap();
    rc.unwrap();
    let b_id = b.mgr.device_id().to_string();
    let addr: std::net::SocketAddr = "192.168.0.15:47816".parse().unwrap();
    a.mgr.note_sighting(&b_id, addr);
    proxy_ab.cut();
    eventually("A ve caer a B", || !a.mgr.is_connected(&b_id)).await;

    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dialer = StaleAddressDialer {
        c: c.mgr.clone(),
        addr,
        attempts: attempts.clone(),
    };
    let mgr = a.mgr.clone();
    let reconnect = tokio::spawn(async move { mgr.run_reconnect(dialer).await });
    eventually("A olvida la dirección de B", || {
        a.mgr
            .peers()
            .iter()
            .any(|p| p.device_id == b_id && p.last_tcp_addr.is_none())
    })
    .await;
    assert!(!a.mgr.is_connected(&b_id), "C no se hace pasar por B");
    assert!(
        a.mgr.is_connected(c.mgr.device_id()),
        "el enlace con C sigue"
    );
    reconnect.abort();
}

#[tokio::test]
async fn echoes_of_own_mirrors_are_not_forwarded() {
    let dir = tempfile::tempdir().unwrap();
    let (a, mut b, _proxy) = paired(dir.path()).await;

    // Otro puente (p. ej. KDE Connect) devuelve a A el espejo que B hizo de
    // una notificación de A: lleva "· a" (el nombre de A) en el título.
    let mut echo = notification("eco", "kdeconnect");
    echo.title = "chat · a".into();
    a.mgr.post_local_notification(echo);
    a.mgr.post_local_notification(notification("real", "chat"));
    assert_eq!(
        b.next_notification().await.key,
        "real",
        "el eco no debe reenviarse"
    );
}

#[tokio::test]
async fn wifi_address_is_learned_from_hello_without_scanning() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b, proxy) = paired(dir.path()).await;
    proxy.cut();
    // A escucha el enlace en 47816 y reconecta a B "desde" 10.0.0.5.
    a.mgr.set_tcp_port(47816);
    let (_proxy, sa, sb) = Proxy::new();
    let from_a: std::net::SocketAddr = "10.0.0.5:39999".parse().unwrap();
    let (ra, rb) = tokio::join!(
        a.mgr
            .connect(sa, test_transport(), ConnectIntent::Reconnect),
        b.mgr.accept(sb, Transport::Tcp(from_a)),
    );
    ra.unwrap();
    rb.unwrap();
    let peers_toml = std::fs::read_to_string(dir.path().join("b/config/peers.toml")).unwrap();
    assert!(
        peers_toml.contains("last_tcp_addr = \"10.0.0.5:47816\""),
        "B debe recordar la IP de origen con el puerto anunciado:\n{peers_toml}"
    );
}

#[tokio::test]
async fn disconnect_all_closes_links_but_keeps_pairing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b, _proxy) = paired(dir.path()).await;

    a.mgr.disconnect_all();
    a.wait_for("PeerDisconnected", |e| {
        matches!(e, LinkEvent::PeerDisconnected { .. })
    })
    .await;
    // El otro lado nota el cierre del stream.
    b.wait_for("PeerDisconnected", |e| {
        matches!(e, LinkEvent::PeerDisconnected { .. })
    })
    .await;
    assert!(!a.mgr.is_connected(b.mgr.device_id()));
    assert_eq!(a.mgr.peers().len(), 1, "sigue emparejado");
}

#[tokio::test]
async fn features_pass_through_to_the_peer() {
    use kushare_link::pb::{self, feature::Kind as F};
    let dir = tempfile::tempdir().unwrap();
    let (a, mut b, _proxy) = paired(dir.path()).await;
    let id_a = a.mgr.device_id().to_string();

    a.mgr.broadcast_feature(pb::Feature {
        kind: Some(F::Battery(pb::BatteryStatus {
            present: true,
            percent: 42,
            charging: true,
        })),
    });
    let LinkEvent::Feature { device_id, feature } = b
        .wait_for("Feature", |e| matches!(e, LinkEvent::Feature { .. }))
        .await
    else {
        unreachable!()
    };
    assert_eq!(device_id, id_a);
    assert_eq!(
        feature.kind,
        Some(F::Battery(pb::BatteryStatus {
            present: true,
            percent: 42,
            charging: true
        }))
    );
}

fn photo_list(request_id: u64) -> kushare_link::pb::Feature {
    use kushare_link::pb::{self, feature::Kind as F};
    pb::Feature {
        kind: Some(F::PhotoList(pb::PhotoList {
            request_id,
            total: 1,
            photos: Vec::new(),
        })),
    }
}

#[tokio::test]
async fn bulk_lane_carries_heavy_traffic_even_if_control_stalls() {
    use kushare_link::pb::feature::Kind as F;
    let dir = tempfile::tempdir().unwrap();
    let (mut a, mut b, control) = paired(dir.path()).await;
    let (id_a, id_b) = (a.mgr.device_id().to_string(), b.mgr.device_id().to_string());

    // a abre el enlace de datos; no cuenta como una conexión nueva.
    let (_bulk, ra, rb) = link(&a, &b, ConnectIntent::Bulk).await;
    assert_eq!(ra.unwrap(), id_b);
    assert_eq!(rb.unwrap(), id_a);
    eventually("enlace de datos en ambos lados", || {
        a.mgr.has_bulk(&id_b) && b.mgr.has_bulk(&id_a)
    })
    .await;
    assert!(b.mgr.peers()[0].bulk_transport.is_some());

    // Con el control congelado, lo pesado sigue llegando (va por datos).
    control.freeze();
    b.mgr.send_feature(&id_a, photo_list(7));
    let LinkEvent::Feature { feature, .. } = a
        .wait_for("PhotoList por el enlace de datos", |e| {
            matches!(e, LinkEvent::Feature { .. })
        })
        .await
    else {
        unreachable!()
    };
    assert!(matches!(feature.kind, Some(F::PhotoList(l)) if l.request_id == 7));
    let _ = &mut b;
}

#[tokio::test]
async fn bulk_lane_closes_after_idle_and_control_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b, _control) = paired(dir.path()).await;
    let id_b = b.mgr.device_id().to_string();
    let (_bulk, ra, _) = link(&a, &b, ConnectIntent::Bulk).await;
    ra.unwrap();
    eventually("enlace de datos abierto", || a.mgr.has_bulk(&id_b)).await;
    // Sin tráfico se cierra solo; el de control sigue.
    eventually("enlace de datos cerrado por inactividad", || {
        !a.mgr.has_bulk(&id_b)
    })
    .await;
    assert!(a.mgr.is_connected(&id_b));
}

#[tokio::test]
async fn unknown_device_cannot_open_a_bulk_lane() {
    let dir = tempfile::tempdir().unwrap();
    let (_a, b, _control) = paired(dir.path()).await;
    let stranger = node(dir.path(), "c");
    let (_p, rc, rb) = link(&stranger, &b, ConnectIntent::Bulk).await;
    assert!(rc.is_err());
    assert!(rb.is_err());
    assert!(!b.mgr.has_bulk(stranger.mgr.device_id()));
}

#[tokio::test]
async fn bluetooth_control_link_replaces_a_wifi_one() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b, _first) = paired(dir.path()).await; // transporte de prueba ("test")
    let id_b = b.mgr.device_id().to_string();
    // Un segundo enlace de control por "Bluetooth": debe quedarse ese, en
    // los dos lados, aunque lo inicie cualquiera.
    let (_bt, sa, sb) = Proxy::new();
    let bt = || Transport::Bluetooth("AA:BB:CC:DD:EE:FF".into());
    let (ra, rb) = tokio::join!(
        b.mgr.connect(sb, bt(), ConnectIntent::Reconnect),
        a.mgr.accept(sa, bt()),
    );
    ra.unwrap();
    rb.unwrap();
    eventually("control por Bluetooth en ambos lados", || {
        a.mgr
            .control_transport(&id_b)
            .is_some_and(|t| t.starts_with("bluetooth"))
            && b.mgr
                .control_transport(a.mgr.device_id())
                .is_some_and(|t| t.starts_with("bluetooth"))
    })
    .await;
    // Y un enlace por Wi-Fi posterior no lo desplaza.
    let (_wifi, sa, sb) = Proxy::new();
    let (ra, _) = tokio::join!(
        a.mgr
            .connect(sa, test_transport(), ConnectIntent::Reconnect),
        b.mgr.accept(sb, test_transport()),
    );
    assert!(
        ra.is_err()
            || a.mgr
                .control_transport(&id_b)
                .unwrap()
                .starts_with("bluetooth")
    );
    assert!(
        a.mgr
            .control_transport(&id_b)
            .unwrap()
            .starts_with("bluetooth")
    );
}

/// Explorador de archivos: `a` hace de PC y `b` de teléfono con `FsServer`.
#[tokio::test]
async fn file_browser_lists_uploads_and_downloads_inside_the_root() {
    use kushare_link::files::{FileReceiver, FileSender, SendOptions, done_feature};
    use kushare_link::fs::FsServer;
    use kushare_link::pb::{self, feature::Kind as F};

    let dir = tempfile::tempdir().unwrap();
    let (a, b, _proxy) = paired(dir.path()).await;
    let phone_id = b.mgr.device_id().to_string();
    let root = dir.path().join("almacenamiento");
    std::fs::create_dir_all(root.join("DCIM")).unwrap();
    std::fs::write(root.join("b.txt"), b"hola desde el telefono").unwrap();
    std::fs::write(dir.path().join("secreto"), b"no").unwrap();
    let pc_downloads = dir.path().join("descargas");

    // Teléfono: el bucle de eventos de la app.
    let phone_sender = Arc::new(FileSender::new());
    let fs = Arc::new(FsServer::new(phone_sender.clone()));
    let (uploaded_tx, mut uploaded) = tokio::sync::mpsc::unbounded_channel();
    {
        let (fs, mgr, mut events) = (fs.clone(), b.mgr.clone(), b.events);
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                if let LinkEvent::Feature {
                    device_id,
                    feature: pb::Feature { kind: Some(kind) },
                } = event
                {
                    if let F::FileDone(d) = &kind {
                        phone_sender.on_done(d);
                    } else if let Some(Some(r)) = fs.on_feature(&mgr, &device_id, &kind).await {
                        let _ = uploaded_tx.send(r.path);
                    }
                }
            }
        });
    }
    // PC: recibe descargas, confirma subidas y entrega las respuestas.
    let pc_sender = Arc::new(FileSender::new());
    let (replies_tx, mut replies) = tokio::sync::mpsc::unbounded_channel();
    {
        let (sender, mgr, mut events, downloads) = (
            pc_sender.clone(),
            a.mgr.clone(),
            a.events,
            pc_downloads.clone(),
        );
        tokio::spawn(async move {
            let mut receiver = FileReceiver::new();
            while let Some(event) = events.recv().await {
                let LinkEvent::Feature {
                    device_id,
                    feature: pb::Feature { kind: Some(kind) },
                } = event
                else {
                    continue;
                };
                match kind {
                    F::FileDone(d) => {
                        sender.on_done(&d);
                    }
                    F::FileChunk(c) => {
                        let dl = downloads.clone();
                        if let Some(r) =
                            receiver.on_chunk(&device_id, &c, |_| Ok(dl)).await.unwrap()
                        {
                            mgr.send_feature(
                                &device_id,
                                done_feature(c.transfer_id, Ok(&r.saved_as)),
                            );
                        }
                    }
                    other => {
                        let _ = replies_tx.send(other);
                    }
                }
            }
        });
    }
    let ask = |kind: F| {
        a.mgr
            .send_feature(&phone_id, pb::Feature { kind: Some(kind) });
    };
    let mut reply = async || {
        tokio::time::timeout(WAIT, replies.recv())
            .await
            .expect("sin respuesta del teléfono")
            .unwrap()
    };

    // Apagado por defecto.
    ask(F::FsListRequest(pb::FsListRequest {
        request_id: 1,
        path: String::new(),
    }));
    match reply().await {
        F::FsList(l) => assert_eq!(l.error, kushare_link::fs::DISABLED),
        other => panic!("{other:?}"),
    }

    fs.set_root(Some(&root)).unwrap();
    ask(F::FsListRequest(pb::FsListRequest {
        request_id: 2,
        path: String::new(),
    }));
    match reply().await {
        F::FsList(l) => {
            assert_eq!(l.request_id, 2);
            let names: Vec<_> = l.entries.iter().map(|e| (e.name.as_str(), e.dir)).collect();
            assert_eq!(names, [("DCIM", true), ("b.txt", false)]);
        }
        other => panic!("{other:?}"),
    }
    ask(F::FsListRequest(pb::FsListRequest {
        request_id: 3,
        path: "../".into(),
    }));
    match reply().await {
        F::FsList(l) => assert!(!l.error.is_empty()),
        other => panic!("{other:?}"),
    }

    ask(F::FsMkdir(pb::FsMkdir {
        request_id: 4,
        path: "DCIM/Nueva".into(),
    }));
    match reply().await {
        F::FsResult(r) => assert!(r.ok, "{}", r.error),
        other => panic!("{other:?}"),
    }
    assert!(root.join("DCIM/Nueva").is_dir());

    // Subida a una carpeta (más de un trozo).
    let local = dir.path().join("subir.bin");
    let data: Vec<u8> = (0..600_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&local, &data).unwrap();
    let opts = SendOptions {
        dest_dir: "DCIM/Nueva",
        ..Default::default()
    };
    let saved = pc_sender
        .send_path(&a.mgr, &phone_id, &local, &opts, |_, _| {})
        .await
        .unwrap();
    assert_eq!(saved, "subir.bin");
    assert_eq!(
        std::fs::read(root.join("DCIM/Nueva/subir.bin")).unwrap(),
        data
    );
    let got = tokio::time::timeout(WAIT, uploaded.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(got.ends_with("DCIM/Nueva/subir.bin"));
    // Fuera de la raíz: rechazado.
    let opts = SendOptions {
        dest_dir: "../",
        ..Default::default()
    };
    assert!(
        pc_sender
            .send_path(&a.mgr, &phone_id, &local, &opts, |_, _| {})
            .await
            .is_err()
    );
    assert!(!dir.path().join("subir.bin (1)").exists());

    // Descarga: llega a Descargas del PC y luego el FsResult.
    ask(F::FsGet(pb::FsGet {
        request_id: 5,
        paths: vec!["b.txt".into()],
    }));
    match reply().await {
        F::FsResult(r) => assert!(r.ok, "{}", r.error),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        std::fs::read(pc_downloads.join("b.txt")).unwrap(),
        b"hola desde el telefono"
    );
    ask(F::FsGet(pb::FsGet {
        request_id: 6,
        paths: vec!["../secreto".into()],
    }));
    match reply().await {
        F::FsResult(r) => assert!(!r.ok),
        other => panic!("{other:?}"),
    }
    assert!(!pc_downloads.join("secreto").exists());
}
