# kushare

Cliente nativo open-source del protocolo Quick Share (antes Nearby Share) para Linux, escrito en Rust, que va creciendo hacia algo al estilo de KDE Connect: además de transferir archivos, mantiene un **enlace persistente** con la app [`kushare-android`](https://github.com/tysyak/kushare-android) para **sincronizar notificaciones** en ambas direcciones (ver [Enlace persistente y notificaciones](#enlace-persistente-y-notificaciones)).

¿Problemas? Ejecuta `kushare doctor` y mira el [FAQ](./FAQ.md) (firewall, redes que aíslan dispositivos, KDE Connect, arranque automático…). Cambios por versión en el [CHANGELOG](./CHANGELOG.md). Referencia completa: `man kushare`, `man kushare-tui` y `man kushare-gui` (en inglés y español según el idioma del sistema; fuentes en [`packaging/man/`](./packaging/man/)).

## Capturas

![Inicio con el panel del teléfono: estado, lo que suena, timbre, accesos rápidos y notificaciones](docs/capturas/pc-inicio.png)

| | |
|---|---|
| ![Página Teléfono: fondo de pantalla, batería, timbre, multimedia y audio](docs/capturas/pc-telefono.png) | ![Llamadas: recientes y teclado (también con letras)](docs/capturas/pc-llamadas.png) |
| ![Mensajes (SMS) del teléfono](docs/capturas/pc-mensajes.png) | ![Fotos del teléfono](docs/capturas/pc-fotos.png) |
| ![Cámara y micrófono: el teléfono como webcam (v4l2loopback o PipeWire), micrófono y escáner de QR](docs/capturas/pc-camara-microfono.png) | ![TUI en la terminal](docs/capturas/tui-camera.png) |

Con la app [`kushare-android`](https://github.com/tysyak/kushare-android):

![App de Android: inicio, menú y dispositivos](docs/capturas/android-inicio-menu-dispositivos.png)

<sub>Los datos personales de las capturas (números, mensajes, contactos y fotos) están difuminados.</sub>

## Instalar

Los paquetes (Arch `.pkg.tar.zst`, Debian/Ubuntu `.deb`, Fedora `.rpm`) están en los [releases](https://github.com/tysyak/kushare/releases) e instalan:

- `kushare` (daemon + CLI), `kushare-gui` (interfaz gráfica) y `kushare-tui`;
- el lanzador **kushare** en el menú de aplicaciones (abre la GUI);
- el **daemon arranca solo al iniciar sesión** (`/etc/xdg/autostart/kushare.desktop`). En Hyprland/Sway sin uwsm: `exec-once = kushare`, o el servicio de usuario `systemctl --user enable --now kushare` (ver [FAQ](./FAQ.md#el-daemon-de-kushare-no-está-corriendo)).

Después de instalar, abre los puertos del enlace en el firewall si tienes uno (`kushare doctor` te da el comando exacto).

## Interfaz gráfica

`kushare-gui` es un "Enlace Móvil" para Linux. No hace red por su cuenta: controla al daemon por D-Bus.

Se adapta al tamaño de la ventana y usa todo su ancho. Si la ventana es ancha, el **panel del teléfono** (miniatura con su fondo de pantalla, conexión, batería, timbre, llamada en curso y sus notificaciones) se ve siempre al lado de la página; si es estrecha, queda una franja de estado arriba y las columnas se apilan. Las pestañas del menú pueden ir a la izquierda, arriba, abajo o a la derecha (*Ajustes → Apariencia*). Páginas:

- **Teléfono**: fondo de pantalla, batería, timbre, llamada en curso, multimedia, audio del teléfono en el PC, y la salida/entrada de audio de este PC.
- **Mensajes**: los SMS del teléfono (buscar, leer, responder, nuevos).
- **Llamadas**: llamadas recientes con la foto del contacto (o sus iniciales) y marcador con letras (busca contactos por nombre, número o teclas T9).
- **Fotos**: galería al instante (con caché), visor propio (abrir, copiar, guardar como, eliminar). Cuando el teléfono tiene una foto nueva, el escritorio avisa con su miniatura (*Ver*, *Copiar*, *Galería*).
- **Notificaciones**: las notificaciones que hay en el teléfono, con acciones, respuesta y descartar.
- **Portapapeles**: compartido con el teléfono, con historial opcional.
- **Enviar**, **Dispositivos** (emparejar, notificaciones por dirección, filtro por app) y **Ajustes** (tema claro/oscuro/OLED, estilo Expressive, Linear, Adwaita o Fluent con su color de acento, idioma, funciones, actualizaciones, diagnóstico).

`KUSHARE_GUI_SCREEN=messages kushare-gui` abre directamente una página (`phone`, `messages`, `calls`, `photos`, `notifications`, `clipboard`, `devices`, `settings`).

## Estado

Scaffold inicial funcional:

- **`crates/kushare-proto`** — mensajes Protocol Buffers del protocolo, vendorizados desde `google/nearby` y `google/ukey2` (ver [`NOTICE`](./NOTICE)).
- **`crates/kushare-crypto`** — handshake UKEY2 y cifrado por mensaje (SecureMessage/D2D), implementado sobre RustCrypto puro Rust.
- **`crates/kushare-core`** — tipos compartidos (`Device`, `TransferEvent`, `Settings`, ...).
- **`crates/kushare-discovery`** — descubrimiento por mDNS (funcional) y BLE real (`bluer`, feature `ble`): anuncia y escanea kushare-a-kushare, y **detecta** un Android real con Quick Share abierto (UUID `0xFEF3`, confirmado con captura real — ver `crates/kushare-discovery/src/ble.rs`). Lo que no logra es lo inverso: un Android real no reconoce el anuncio de kushare como un peer válido (se intentó imitar el formato capturado y falló — ver `examples/android_mimicry_advertise.rs`).
- **`crates/kushare-transfer`** — framing, sesión con handshake UKEY2, envío (TX) y recepción (RX) de archivos, genérico sobre el transporte: TCP (`Receiver`/`Sender`) y Bluetooth RFCOMM clásico (`bt::BtService`, feature `bluetooth`, con `bluer`) comparten el mismo código. El transporte RFCOMM es interoperable con una app Android real (ver [`kushare-android`](https://github.com/tysyak/kushare-android), que implementa el mismo protocolo sobre `BluetoothSocket` nativo) — probado en ambos sentidos con hash SHA-256 idéntico.
- **`crates/kushare-tray`** — icono de bandeja (`tray-icon` con backend `ksni`, sin GTK) y notificaciones D-Bus (`zbus`): mostrar con acciones/icono/respuesta, y **capturar** las de otras apps (`monitor.rs`, vía `BecomeMonitor`).
- **`crates/kushare-dbus`** — cliente D-Bus del daemon (`org.kushare.Daemon`), compartido por la CLI y la GUI.
- **`kushare-gui`** (`src/bin/kushare-gui/`) — interfaz gráfica (iced).
- **`crates/kushare-link`** — enlace persistente kushare ⇄ kushare: identidad Ed25519, emparejado con PIN, reconexión automática, notificaciones, filtros por app y configuración sincronizada. Sin dependencias de Linux de escritorio: lo usa también la app Android.
- **`kushare-tui`** (`src/bin/kushare-tui/`) — interfaz de terminal parecida a la GUI, que controla al daemon (ver más abajo).

Varias partes del protocolo (ver comentarios `TODO(android-validation)` en el código) se basan en documentación pública de implementaciones de referencia (`Martichou/rquickshare`, `grishka/NearDrop`) y en capturas propias contra un Android real, pero no están completamente confirmadas byte a byte.

## Compilar y probar

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Todos los tests (incluyendo un test de integración de extremo a extremo que hace un handshake UKEY2 real y transfiere un archivo por loopback TCP) pasan sin necesitar hardware Android.

## Correr

```sh
cargo run -- --device-name "mi-portátil"
```

Esto levanta el icono de bandeja, empieza a escuchar transferencias entrantes y se anuncia por mDNS como `_FC9F5ED42C8A._tcp.local.`. También abre el [enlace persistente](#enlace-persistente-y-notificaciones) (TCP 47816 y RFCOMM) y reconecta solo con los dispositivos emparejados. Solo puede correr un daemon por sesión (el segundo falla al registrar `org.kushare.Daemon` en D-Bus).

También hay un modo de envío directo por CLI, sin GUI, útil para probar dos instancias entre sí:

```sh
cargo run -- send archivo.txt 127.0.0.1:PUERTO   # el puerto lo imprime la instancia receptora al arrancar
```

## Bluetooth (RFCOMM)

Transporte alternativo a TCP/mDNS, útil cuando los dos dispositivos no tienen conectividad IP entre sí (aislamiento de clientes en WiFi, hotspots que bloquean multicast, firewalls...). Usa el mismo handshake UKEY2 y framing, solo cambia el transporte (ver `crates/kushare-transfer/src/bt.rs`). Requiere que los dispositivos ya estén **emparejados** por Bluetooth de antemano (`bluetoothctl pair <MAC>`).

El modo normal (`cargo run`, sin subcomando) ya escucha por Bluetooth además de TCP, sin nada extra que hacer. Para enviar:

```sh
cargo run -- send-bt archivo.txt AA:BB:CC:DD:EE:FF   # dirección Bluetooth (MAC) del receptor
```

**Varios adaptadores Bluetooth** (el integrado y un dongle USB): `kushare bt-adapter` los lista y `kushare bt-adapter usb` (o `hciN`, la MAC, `auto`) elige el que usa kushare; en la GUI, *Ajustes → Adaptador Bluetooth*. Se guarda por MAC (el número `hciN` puede cambiar al reiniciar) y vale al momento para las conexiones nuevas. El teléfono tiene que estar vinculado por Bluetooth **con ese adaptador**.

BlueZ solo admite **un** registro del perfil RFCOMM de kushare por equipo (`org.bluez.Error.AlreadyExists: UUID already registered` si se intenta un segundo). Por eso, si el daemon está corriendo, `send-bt` no registra nada: le pide el envío por D-Bus y el daemon lo hace con su perfil (el resultado llega como notificación). Sin daemon, `send-bt` registra el perfil él mismo y muestra el progreso. El perfil de transferencias y el del [enlace persistente](#enlace-persistente-y-notificaciones) tienen UUID distintos y conviven: se puede enviar un archivo mientras el enlace de notificaciones sigue activo por Bluetooth.

Es interoperable con [`kushare-android`](https://github.com/tysyak/kushare-android): la app Android implementa el mismo UUID de servicio (`b4ac1500-6c92-4e64-8f1e-7e1a0cd4f6a1`) sobre `BluetoothSocket` nativo.

## Enlace persistente y notificaciones

El daemon (`kushare` sin subcomando) mantiene un enlace con los dispositivos emparejados (hoy, la app Android) y sincroniza sus notificaciones:

- **Ambas direcciones**, cada una activable por separado (*recibir sus notificaciones* / *enviarle las mías*) **desde cualquiera de los dos lados**: el cambio se sincroniza.
- **Filtro por app** en cada dirección.
- **Descartar sincronizado**: cerrar una notificación en un lado la quita del otro.
- **Acciones y respuesta** sobre las notificaciones del teléfono (p. ej. responder un mensaje desde el PC). Si el servidor de notificaciones tiene `inline-reply` (KDE) se responde dentro de la notificación; si no (GNOME, mako, dunst, quickshell…), el botón abre un diálogo de `zenity` o `kdialog`. En sentido contrario no es posible: en Linux un proceso no puede pulsar los botones de la notificación de otra app.
- **Iconos** de la app (o la foto del contacto) en ambos sentidos.

### Emparejar

```sh
kushare scan                 # busca dispositivos kushare en la red (15 s; no hay escaneo continuo)
kushare pair <id|nombre>     # empareja con uno encontrado: ambos lados muestran un PIN de 6 dígitos
kushare pair AA:BB:CC:DD:EE:FF   # o por Bluetooth, con un dispositivo ya vinculado (bluetoothctl pair)
```

El PIN aparece también como notificación con *Aceptar*/*Rechazar*, y en el teléfono como diálogo. Hay que confirmarlo en **los dos** lados. Desde el teléfono se puede emparejar igual (pantalla *Dispositivos*).

Si la red Wi-Fi **aísla a los clientes** entre sí (habitual en redes de oficina, universidades, hoteles, o en routers Meraki en modo NAT: los dispositivos no se alcanzan ni con `ping`), el escaneo no encuentra nada: hay que emparejar por **Bluetooth**.

### Controlar

```sh
kushare devices                        # emparejados (y por dónde están conectados) y los del último escaneo
kushare notif on|off <dispositivo> [in|out|both]   # in = recibir sus notificaciones, out = enviarle las mías
kushare apps <dispositivo>             # apps vistas y cuáles están bloqueadas
kushare block|unblock <dispositivo> in|out <app>
kushare unpair <dispositivo>           # se olvida en ambos lados
kushare quit                           # cierra el daemon
kushare doctor                         # diagnóstico: puerto, firewall, mDNS, Bluetooth, notificaciones
```

### Teléfono: batería, multimedia, audio, timbre, llamadas y fotos

```sh
kushare status <dispositivo>           # batería, timbre, llamada, reproductores y salidas de audio
kushare media <dispositivo> play-pause|play|pause|next|previous|stop [reproductor]
kushare media <dispositivo> pause      # sin reproductor: pausar todo
kushare audio <dispositivo> [salida]   # listar / elegir su salida de audio
kushare ringer <dispositivo> normal|vibrate|silent
kushare call <dispositivo> answer|reject|hangup|mute|unmute
kushare phone-audio <dispositivo> on|off   # oír en el PC su música y sus llamadas (Bluetooth)
kushare photos <dispositivo> [--offset N --limit N] [--download <id>] [--delete <id>]
kushare sms <dispositivo> [--thread <id>] | --to <número> "texto"
kushare calls <dispositivo>            # registro de llamadas
kushare contacts <dispositivo> [búsqueda]
kushare dial <dispositivo> <número>    # llama desde el teléfono (admite letras: 1-800-FLORES)
kushare phone-notifs <dispositivo> [--dismiss <key>]
kushare clipboard [--copy N | --clear] # historial del portapapeles
kushare pc-audio [--output X | --input X]   # salida y micrófono de este PC
kushare setting [nombre on|off]        # clipboard-sync, clipboard-history, photo-prefetch, photo-notify, update-check, receive-confirm, hybrid, dynamic-lock, hotspot-auto-antenna, phone-mpris
kushare update [--download]            # ¿hay versión nueva? (descarga verificada con SHA-256)
```

Lo mismo está en la GUI (páginas *Teléfono* y *Fotos*) y en la bandeja. En sentido contrario, el teléfono ve la batería del portátil y controla sus reproductores (MPRIS), su salida de audio y su volumen (`pactl`). Una llamada entrante aparece como notificación con *Contestar*/*Rechazar*.

- **Audio del teléfono en el PC**: el PC hace de manos libres (HFP) y de altavoz (A2DP) del teléfono por Bluetooth. Necesita que PipeWire/WirePlumber tenga los roles `hfp_hf` y `a2dp_sink` (vienen activados por defecto) y, en el teléfono, *Llamadas* y *Audio multimedia* activados para este PC en los ajustes de Bluetooth.
- **Fotos**: solo del teléfono al PC. Las miniaturas se guardan en `~/.cache/kushare/thumbs/` y el teléfono no las vuelve a mandar; las originales van a `~/.cache/kushare/photos/` (máx. 400 MB). Las 6 más recientes se precargan en segundo plano, a baja prioridad, para que abrirlas sea instantáneo aunque el enlace vaya por Bluetooth (una foto de 1 MB tarda unos 25 s).
- **Portapapeles**: del PC al teléfono al instante; del teléfono al PC cuando abres kushare en el teléfono o pulsas *Enviar portapapeles* (Android no deja leer el portapapeles en segundo plano). Necesita un compositor con *data-control* (Hyprland, KDE, Sway…); en GNOME usa X11.
- **SMS, llamadas y contactos**: se piden al teléfono cada vez, no se guardan en el PC. Ver [SECURITY.md](./SECURITY.md).
- Android no deja a una app cambiar la salida de audio de las demás: desde el PC solo se ve; en el teléfono, *Ajustes → Elegir salida de audio*.

`<dispositivo>` acepta el id, un prefijo del id o el nombre. Todo esto también está en el menú del icono de bandeja (*Dispositivos*). Los subcomandos hablan con el daemon por D-Bus (`org.kushare.Daemon` en el bus de sesión), igual que cualquier otra interfaz que se quiera construir.

### ¿Por dónde va cada cosa? (conexión híbrida)

| Qué | Por dónde | Por qué |
|---|---|---|
| Notificaciones, llamadas, multimedia, timbre, portapapeles, batería, proximidad | **Bluetooth** (enlace de control, siempre abierto) | En reposo apenas gasta (*sniff mode*, un ping cada 4 min). |
| Fotos, galería, SMS, contactos, registro de llamadas, avisos, fondo de pantalla | **Wi-Fi** (enlace de datos, a demanda) | ~100 veces más rápido; la radio termina en segundos y se cierra a los 30 s sin uso. |

Igual que Enlace Móvil (Bluetooth para llamadas y presencia, Wi-Fi local para
lo demás), sin nube. El teléfono le dice al PC su IP por Bluetooth: no hay
escaneo. Sin Wi-Fi común (o con `kushare setting hybrid off`, o en el teléfono
*Ajustes → Conexión híbrida* apagado) todo va por Bluetooth.

**Bloqueo dinámico** (`kushare setting dynamic-lock on`): si el teléfono se
aleja y se pierde su Bluetooth ~30 s, el PC avisa (con *Cancelar*) y bloquea
la sesión con `loginctl lock-session` (lo atienden hypridle, GNOME, KDE…).

**Reproductores del teléfono en el escritorio** (`kushare setting phone-mpris`,
activado): mientras la música del teléfono suena en el PC por Bluetooth
(`kushare phone-audio <dispositivo> on`), sus reproductores aparecen como
reproductores MPRIS más (`playerctl -l` → `kushare.TIDAL_…`), con carátula y
posición, y se controlan con las teclas multimedia o la barra del escritorio.
No hace falta `mpris-proxy` de BlueZ (si lo usas, verás el reproductor dos veces).

### Cómo funciona

- **Protocolo propio**, separado de Quick Share ([`kushare_link.proto`](crates/kushare-proto/proto/kushare_link.proto)): servicio mDNS `_kushare-link._tcp.local.` en el puerto TCP **47816**, y RFCOMM con el UUID `6f3a2d10-8c4e-4b7a-9e21-5d0c7b3e9a42` (canal 20). Va sobre el mismo canal cifrado UKEY2 + SecureMessage que las transferencias, con números de secuencia estrictos (se rechazan mensajes repetidos o reordenados).
- **Identidad y emparejado**: cada dispositivo tiene una clave Ed25519 (`~/.config/kushare/identity.key`, permisos 0600) y su `device_id` se deriva de ella. Al emparejar, el PIN sale del secreto de la sesión UKEY2: si hubiera un intermediario, cada lado vería un PIN distinto. Al reconectar no hay PIN: cada lado firma el secreto de la sesión con su clave y el otro lo verifica contra la guardada (`~/.config/kushare/peers.toml`).
- **Configuración sincronizada**: cada dirección y cada filtro llevan un número de versión; gana el cambio más reciente (y en empate, el del `device_id` menor), así ambos lados convergen al reconectar aunque se cambie algo sin conexión.
- **Reconexión**: automática, por Wi-Fi a la última dirección conocida (se aprende en cada conexión, sin escanear) y si no por Bluetooth, con reintentos cada vez más espaciados.
- **Bajo consumo**: no hay escaneo continuo; el keepalive por Bluetooth es de 4 min (la propia pila Bluetooth detecta si el otro dispositivo se aleja).
- **Convivencia con KDE Connect / GSConnect**: sus notificaciones no se reenvían (son las del propio teléfono, o ecos), y kushare nunca reenvía una notificación que lleve la firma de uno de sus espejos. Usar ambos a la vez provocaba un bucle infinito antes de estas dos protecciones; aun así, si los dos sincronizan notificaciones verás cada una duplicada.

## Entre dos PCs

Dos PCs con kushare se emparejan igual que con el teléfono (*Dispositivos → Buscar* o `kushare pair`). Todo va por el
enlace ya abierto, cifrado y autenticado, así que basta con que **uno** de los dos pueda conectar con el otro
(`kushare doctor --pcs` dice si se ven, la latencia y qué falta).

```sh
kushare send-to REIMU9 foto.jpg video.mp4      # archivos (llegan a Descargas, SHA-256 comprobado)
kushare share add ~/Fotos                      # lo que ve el otro PC (solo lectura; --rw para escribir)
kushare mount REIMU9                           # sus carpetas en ~/kushare/REIMU9 (sshfs)
kushare sync add REIMU9 ~/fotos Fotos --pull   # par de carpetas con rsync; luego: kushare sync run
kushare screen REIMU9 --output all             # ver y controlar sus pantallas (VNC; allí se pide permiso)
kushare screen REIMU9 --switch next            # la ventana abierta pasa a su siguiente pantalla
kushare screen REIMU9 --profile velocidad      # calidad | equilibrado | velocidad (se recuerda por PC)
```

- El otro PC solo ve las carpetas compartidas, servidas con `sftp-server` o `rsync --server` dentro de una jaula de
  bubblewrap; no hay shell remota.
- La pantalla usa `wayvnc` en el PC controlado (uno por conexión, solo mientras dura) y un visor VNC en el otro
  (TigerVNC, Remmina o KRDC; `KUSHARE_VNC_VIEWER="visor … {port}"` para otro). Cada vez se pide permiso con una
  notificación, salvo «Permitir siempre» (`~/.config/kushare/screen.toml`), y mientras dura hay un aviso con *Cortar*.
  `--view-only` no manda teclado ni ratón. Perfiles: *Calidad* (sin pérdidas, 60 fps, ~4 MiB/s con movimiento),
  *Equilibrado* (automático, 30 fps, ~1 MiB/s) y *Velocidad* (JPEG bajo, 20 fps, ~0,3 MiB/s).
- En la GUI, la tarjeta del PC dibuja sus monitores como están colocados: un clic abre uno y, con la ventana
  abierta, un clic en otro la cambia en caliente.
- En la GUI: *Enviar archivos* y la fila *Pantallas* en la tarjeta del PC, y la página *Carpetas*. En la TUI: `e`,
  `v`/`V` en *Dispositivos* y la pestaña *Carpetas*.

## Teléfono como touchpad, pantalla del teléfono y segunda pantalla

- **Touchpad y teclado**: la pantalla *Touchpad* de la app mueve el ratón y escribe en el PC (también por
  Bluetooth). El PC usa `/dev/uinput` (regla udev `70-kushare-uinput.rules` del paquete; tras instalar, vuelve a
  entrar en la sesión) y el teclado virtual de Wayland para el texto; en GNOME, su API RemoteDesktop. La primera vez
  en cada conexión el PC pregunta (*Permitir*, *Permitir siempre*, *Rechazar*; `kushare remote-forget` lo retira).
  Ajuste *Control desde el teléfono* (`remote-input`).
- **Archivos del teléfono**: explorar su almacenamiento interno, descargar, subir y crear carpetas (página *Archivos*,
  `kushare phone-files`). Se activa en el teléfono: *Ajustes → Explorar archivos desde el PC*.
- **Bloquear**: `kushare lock <dispositivo>` (o *Bloquear* en la página *Teléfono*); desde la app se bloquea el PC.
- **Ver el teléfono** (como scrcpy): `kushare phone-screen <teléfono> [--profile calidad|equilibrado|velocidad]`.
  Para controlarlo hay que activar el servicio de accesibilidad de kushare en el teléfono.
- **Segunda pantalla**: `kushare second-screen <teléfono> [--mirror SALIDA] [--stop]`, o desde la app.

| Escritorio | Qué ve el teléfono |
|---|---|
| Hyprland, sway | un monitor virtual nuevo del tamaño del teléfono (se quita al cerrar) |
| GNOME, KDE Plasma 6 | un monitor virtual del portal del escritorio (pregunta la primera vez y lo recuerda) |
| niri y otros | una pantalla real reflejada |

Todo el vídeo es H.264 por Wi-Fi y necesita GStreamer (`x264enc` para codificar, `avdec_h264` para ver el teléfono;
`KUSHARE_H264_ENCODER` cambia el codificador, p. ej. `vah264enc`).

## Compartir internet (red Wi-Fi para el teléfono)

El PC puede crear su propia red Wi-Fi y compartir su internet con el teléfono **sin desconectarse de su red**:

```sh
kushare hotspot config --ssid MiRed --random   # nombre y clave (o --password …)
kushare hotspot on                             # la enciende y muestra el QR
kushare hotspot send <teléfono>                # o se la manda por el enlace, sin escanear
kushare hotspot clients                        # quién está conectado (nombre, IP, MAC, fabricante)
kushare hotspot filter deny|allow|off          # lista negra, lista blanca o sin filtro
kushare hotspot block <MAC>                    # (allow <MAC>, unlist <MAC>)
kushare hotspot off
```

En la GUI está en *Ajustes → Compartir internet* (con el QR, «Enviar al teléfono», los conectados y el filtro) y en la TUI en *Dispositivos* (`i`, `N`, `P`, `G`, `E`; filtro `F`, `B`, `K`, `X`).

- **Quién está conectado y filtro por MAC**: nombre (el de kushare si es un dispositivo emparejado, si no el que dio al pedir IP), IP, MAC, fabricante y señal. Lista negra (entran todos menos los bloqueados) o blanca (solo entran los permitidos; al activarla se añaden los que ya estén conectados). Se aplica en caliente por el socket de control de `hostapd`: bloquear a alguien conectado lo echa al momento; solo pasar de lista blanca a otro modo (o al revés) reinicia la red unos segundos. Los teléfonos usan una MAC privada distinta en cada red, pero fija en esta, así que la lista sigue valiendo (el fabricante, eso sí, no se puede saber).

- Necesita `hostapd`, `iw` y NetworkManager. La parte con root (interfaz virtual en modo punto de acceso y `hostapd`) la hace el ayudante `/usr/lib/kushare/kushare-hotspot` con `pkexec`: la primera vez pide tu contraseña de administrador.
- La tarjeta tiene que admitir punto de acceso a la vez que está conectada (casi todas las Intel recientes lo hacen) y ambas redes van en el **mismo canal**. Si la red del PC está en un canal en el que la tarjeta no puede emitir (por ejemplo 36–48 en muchas Intel), kushare pasa sola la Wi-Fi del PC a otra antena de la misma red en un canal válido mientras la red esté encendida (y la deja como estaba al apagarla); con el ajuste `hotspot-auto-antenna` apagado, lo pregunta.
- **Con un adaptador Wi-Fi USB** (o cualquier tarjeta libre que admita punto de acceso) la red va entera en él, en su propio canal (5 GHz si la radio puede), y la Wi-Fi del PC no se toca: no hay restricción de canal ni de antena. En automático se usa un adaptador libre si lo hay; para elegir uno: `kushare hotspot adapter [interfaz|usb|auto]` (sin argumento los lista) o la lista *Adaptador Wi-Fi* de la tarjeta. Usa canal ancho (80 MHz en 5 GHz si se puede). Probado con un RTL8822BU (`rtw88_8822bu`): 5 GHz canal 149 a 80 MHz, ~26 MiB/s entre el teléfono y el PC.
- **Por cable USB** (avanzado): `kushare usb-internet on <teléfono>` (o el interruptor *Por cable USB* en la GUI, `u` en la TUI). El teléfono abre una VPN y su tráfico llega por `adb reverse` a un túnel que crea NetworkManager a tu nombre: no hace falta root. Necesita la depuración USB y `adb`. Medido: ~1,3 MiB/s con servidores lejanos, más de 2 MiB/s con cercanos.
- Con firewalld, mientras la red está encendida se abren en su zona (solo en tiempo de ejecución, sin tocar la configuración permanente) el puerto del enlace y mDNS.
- Compartir la conexión de una red ajena (trabajo, universidad) puede ir contra sus normas: es decisión tuya.

## Plugins

Funciones que **no vienen en la instalación base**:

```sh
kushare plugins                 # lista, con sus tarjetas
kushare plugins show <id>       # tarjetas con los ids de sus botones
kushare plugins on|off <id>
kushare plugins action <id> <tarjeta> <botón>
```

- **Del PC**: un programa aparte por plugin, instalado en `/usr/lib/kushare/plugins/<id>/` (o `~/.local/share/kushare/plugins/<id>/`) con su `plugin.toml`. Habla con el daemon por JSON en stdin/stdout (crate `crates/kushare-plugin`, con un pequeño SDK) y describe tarjetas: valores, barras, estados y botones; GUI (página *Plugins*), TUI, CLI y el teléfono las dibujan sin código propio de cada plugin. Ejemplo: `plugins/demo`. Para probar sin instalar: `KUSHARE_PLUGIN_DIRS=<carpeta>`.
- **Del teléfono**: los plugins de la app (p. ej. el **IQOS ILUMA**, que el teléfono lee por Bluetooth) llegan por el enlace y salen en la página *Teléfono* (id `<teléfono>/<id>` en la CLI). Se activan en el teléfono.

## Traducir

Los textos de la GUI, la bandeja y los avisos del daemon están en
[`crates/kushare-i18n/locales/es.json`](crates/kushare-i18n/locales/es.json)
(español, el idioma de referencia), agrupados por pantalla:

```json
{ "gui": { "nav": { "home": "Inicio" } } }
```

Incluidos: español (`es.json`) e inglés (`en.json`); el idioma se elige en
*Ajustes → Idioma* (o `KUSHARE_LANG`). Para otro idioma, copia `es.json` a
`<idioma>.json` y traduce los valores sin tocar las claves ni los marcadores
`{nombre}`. Sin recompilar:
ponlo en `~/.local/share/kushare/locales/` y arranca con `KUSHARE_LANG=en` (si
no, se usa el idioma de `LANG`). Para incluirlo en el binario, añádelo a
`BUILTIN` en `crates/kushare-i18n/src/lib.rs`. Lo que falte sale en español. Unos
tests comprueban que toda clave usada en el código existe en `es.json` y que
`en.json` tiene las mismas claves y marcadores.

## Firewall

Si el puerto de recepción no es alcanzable desde otro dispositivo (error típico del lado emisor: "No route to host"), casi siempre es el firewall del equipo que corre `kushare`, no el protocolo. Pasa sobre todo con interfaces nuevas (p. ej. tethering USB de un teléfono) que el firewall mete por defecto en una zona/perfil restrictivo.

Hay que abrir el puerto TCP en el que escucha la instancia receptora (lo imprime al arrancar; por defecto el SO elige uno libre, o fija uno con `--port`). Para el enlace persistente, además, el puerto **47816/tcp** (fijo; se cambia con `--link-port`) y **mDNS** (5353/udp) para que `kushare scan` encuentre dispositivos.

**firewalld** (Fedora, y lo que usa este equipo de desarrollo):

```sh
# averiguar en qué zona cayó la interfaz
firewall-cmd --get-active-zones

# abrir el puerto en esa zona (reemplazar <zona> y <puerto>)
sudo firewall-cmd --zone=<zona> --add-port=<puerto>/tcp          # temporal, no sobrevive un reinicio
sudo firewall-cmd --zone=<zona> --add-port=<puerto>/tcp --permanent && sudo firewall-cmd --reload  # persistente

# enlace persistente (cada opción en su propia llamada: algunas versiones no admiten
# --add-service y --add-port juntos)
sudo firewall-cmd --zone=<zona> --permanent --add-service=mdns
sudo firewall-cmd --zone=<zona> --permanent --add-port=47816/tcp
sudo firewall-cmd --reload
```

**ufw** (Debian/Ubuntu):

```sh
sudo ufw allow <puerto>/tcp
sudo ufw allow 47816/tcp && sudo ufw allow 5353/udp   # enlace persistente
```

## `kushare-tui`

El "Enlace Móvil" en la terminal, como la GUI: controla al daemon por D-Bus (tiene que estar corriendo). Pestañas arriba (Inicio, Teléfono, Mensajes, Llamadas, Notificaciones, Portapapeles, Dispositivos, Enviar) y, si la terminal es ancha, el panel del teléfono a la izquierda: estado, lo que suena (con su barra de progreso) y sus notificaciones.

```sh
kushare-tui                          # pestaña Inicio
kushare-tui --screen calls           # abre una pestaña (phone, messages, calls, notifications, …)
kushare-tui --send="archivo.txt"     # pestaña Enviar con ese archivo
```

Teclas: `Tab`/`←→` o `1`–`8` cambian de pestaña, `↑↓` (`j k`) se mueven, `Enter` abre o usa, `f` busca el teléfono, `Espacio` reproduce/pausa, `< >` anterior/siguiente, `r` recarga y `q` sale. En cada pestaña, la línea de abajo dice sus teclas (p. ej. en Notificaciones: `x` descartar, `X` todas, `w` responder).

## Empaquetado

```sh
make package-arch   # PKGBUILD, construido dentro de un contenedor archlinux:latest vía podman
make package-deb    # .deb vía cargo-deb, construido dentro de un contenedor Debian vía podman
make package-rpm    # .rpm vía cargo-generate-rpm, construido dentro de un contenedor Fedora vía podman
make package-all    # los tres
```

Ninguno de estos objetivos instala un toolchain de otra distro en el host: cada uno corre dentro de su propio contenedor.

## Validación con un Android real

Los puntos marcados `TODO(android-validation)` en el código son los candidatos más probables a ajustar al probar contra un dispositivo Android real:

```sh
adb logcat | grep -iE "nearby|quickshare"
sudo tcpdump -i any -w captura.pcap port <puerto-anunciado-por-mdns>
cargo run -p kushare-discovery --example ble_dump  # vuelca service_data BLE crudo de dispositivos cercanos
```

Comparar los bytes capturados contra lo que emite/espera este cliente y ajustar los mensajes correspondientes en `kushare-crypto` y `kushare-transfer`.

Ya se hizo una primera ronda contra un Android real (ver `crates/kushare-discovery/src/ble.rs`): se confirmó el UUID de servicio BLE real (`0xFEF3`) y que el nombre visible del dispositivo viaja en claro dentro del `service_data`, pero el resto del payload (probablemente una prueba criptográfica atada a la cuenta de Google) sigue sin descifrarse — sin eso, kushare puede *detectar* un Android real por BLE pero no aparecer en su lista de dispositivos.
