# Changelog

Todos los cambios notables de kushare (cliente de escritorio). Formato basado en
[Keep a Changelog](https://keepachangelog.com/es-ES/1.1.0/); versionado
[SemVer](https://semver.org/lang/es/).

## [Sin publicar]

### Añadido
- **Windows y macOS** (en pruebas): el daemon, la CLI, la GUI y la TUI compilan y funcionan por Wi-Fi. La API del daemon va por un socket local (tubería con nombre en Windows) en vez de D-Bus; notificaciones nativas con botones y respuesta en Windows. Aún sin Bluetooth ni las funciones propias de Linux (segunda pantalla, webcam virtual, compartir internet…).
- `kushare pair IP:PUERTO`: emparejar por dirección, sin mDNS (redes que lo bloquean, VPN).

### Cambiado
- El estilo predeterminado es el del sistema operativo: *Adwaita* en Linux (antes Expressive), *Fluent* en Windows y *Linear* en macOS. Quien ya lo eligió en la bienvenida lo conserva.

## [0.12.0] - 2026-12-29

### Añadido
- **Estilos de la ventana**: además de Material 3 Expressive (el de siempre, igual que la app del teléfono), *Linear* (sobrio, bordes finos, estilo Raycast), *Adwaita* (como las apps de GNOME) y *Fluent* (como Windows 11). Cambian formas, bordes, botones y letra (Inter, Adwaita Sans o la del sistema), al momento y sin reiniciar; fuera de Expressive no quedan los rasgos de Material (iconos en formas orgánicas, tarjetas de color tonal, titulares enormes). Independientes de claro/oscuro/OLED.
- **Color de acento** elegible: el del estilo, el violeta de kushare o el del escritorio (portal `org.freedesktop.appearance`; sigue sus cambios en caliente, y si el escritorio no lo da se usa el del estilo). Los demás colores se derivan del acento con contraste suficiente (WCAG 4,5:1, comprobado en un test para todos los estilos).
- **Iconos en lugar de «Bluetooth» / «Wi-Fi»** en la GUI (el nombre sale al pasar el ratón), y en *Inicio* los dispositivos conectados salen como **etiquetas** en vez de una línea de texto. En *Dispositivos*, los botones de cada tarjeta bajan de línea si la ventana es estrecha (antes «Desemparejar» se salía).
- **Bienvenida** la primera vez que se abre la ventana: pregunta el estilo, claro u oscuro y el acento, con la vista previa al momento detrás, y luego recuerda dónde cambiarlo (*Ajustes → Tema*, marcado en el menú). No vuelve a salir, tampoco tras actualizar.

## [0.11.0] - 2026-12-28

### Añadido
- **Compartir internet: dispositivos conectados y filtro por MAC.** Con la red encendida se ve quién está conectado: nombre (el de kushare si es un dispositivo emparejado, si no el que dio al pedir IP), IP, MAC, fabricante («MAC privada» si es aleatoria), señal y tiempo. Lista negra (entran todos menos los bloqueados) o lista blanca (solo entran los permitidos; al activarla se añaden los conectados), en caliente: bloquear a alguien conectado lo echa al momento. GUI (tarjeta *Compartir internet*), CLI (`kushare hotspot clients|filter|block|allow|unlist`) y TUI (`F`, `B`, `K`, `X`). Requiere el ayudante `kushare-hotspot` nuevo (viene en el paquete).
- **Explorar los archivos del teléfono** desde el PC: listar el almacenamiento interno, descargar a Descargas, subir a la carpeta abierta y crear carpetas (no se puede borrar). GUI página *Archivos*, CLI `kushare phone-files <teléfono> [ls|get|put|mkdir]`, TUI pestaña *Archivos*, D-Bus `phone_files*`. Va cifrado por el enlace (Wi-Fi si hay red común, si no Bluetooth). Hay que activarlo en el teléfono (*Ajustes → Explorar archivos desde el PC*, apagado por defecto). Protocolo: `Feature` 73–77 (`FsListRequest/FsList/FsGet/FsMkdir/FsResult`) y `FileChunk.dest_dir`; el lado que comparte vive en `kushare-link::fs` (encerrado en la raíz, sin `..` ni enlaces que salgan).
- CI con GitHub Actions: formato, clippy y tests, y que el crate de la app de Android siga compilando.

### Seguridad
- **El control desde el teléfono pide permiso.** La primera vez que un teléfono usa el touchpad, el teclado o la segunda pantalla en cada conexión, el PC pregunta con una notificación (*Permitir* hasta que se desconecte, *Permitir siempre*, *Rechazar*); hasta entonces no llega nada. Sin respuesta en 60 s se rechaza, y tras un rechazo no se vuelve a preguntar en 5 minutos. «Siempre» se guarda en `~/.config/kushare/screen.toml` (lista `remote`) y se retira con `kushare remote-forget <teléfono>`, con *Ajustes → Volver a preguntar* o al desemparejar (que también retira el «siempre» de la pantalla remota entre PCs). Bloquear el PC sigue sin pedir permiso, y la segunda pantalla ofrecida desde el PC cuenta como permitida. Antes bastaba con estar emparejado.

### Cambiado
- El envío de archivos por el enlace (`FileChunk`) vive ahora en `kushare-link::files`, compartido con la app de Android, que lo usa para *Compartir → Enviar al PC*.

### Corregido
- Segunda pantalla: al cerrar el daemon con la segunda pantalla abierta, el monitor virtual se quedaba en el escritorio; ahora se quita antes de salir.
- Compartir internet: si al apagar el PC no se podía devolver la Wi-Fi a su antena (polkit ya cerrándose), el perfil se quedaba fijado a la otra antena para siempre; ahora se reintenta al arrancar.
- Segunda pantalla: cuando el teléfono pierde algo y pide un fotograma clave, el PC reinicia el codificador (en Hyprland, sway y niri) y la imagen se recupera al momento, en vez de esperar hasta 2 s al siguiente.
- Compartir internet: el cambio automático de antena prueba hasta tres (primero 5 GHz y las del mismo router), junta varios escaneos (cada uno ve solo parte de las antenas) y, si ninguna acepta al PC (redes en malla o con *band steering*), lo explica en vez de mostrar «The Wi-Fi network could not be found».
- Las preguntas de permiso (pantalla remota y control) se cierran al responder: con algunos servidores de notificaciones, como mako, se quedaban abiertas.
- Segunda pantalla en GNOME: ahora pasa por el portal del escritorio (`xdg-desktop-portal-gnome`, el mismo camino que KDE). La primera vez GNOME pregunta qué compartir y se recuerda. Las APIs directas de Mutter quedan de respaldo, con un límite de 5 s, porque GNOME puede no contestar a programas que no sean el portal. Probado en GNOME 48 (Debian 13).
- El permiso del portal no se guardaba si `~/.config/kushare` aún no existía, y el diálogo salía cada vez.
- Si el portal no encuentra el backend del escritorio, kushare deja de esperar a los 20 s en lugar de quedarse colgado.
- Segunda pantalla y webcam más fluidas por Wi-Fi: las confirmaciones de fotogramas y los toques sobre el vídeo volvían por Bluetooth (unos 100 ms de ida y vuelta), lo que dejaba la segunda pantalla en unos 30 fps aunque el teléfono pidiera 60. Ahora van por el enlace de datos cuando está abierto: medido en Hyprland, de 20–27 a 51–55 fps. Requiere actualizar la app (el PC también, para los toques).
- Segunda pantalla: tras un error, volver a lanzarla desde el PC se quedaba en el mensaje de error del teléfono; ahora reintenta. Y pedirla otra vez con el vídeo en marcha la cerraba (la sesión anterior, al terminar, cerraba también la nueva).
- Los errores de `hyprctl` salían vacíos («hyprctl output create headless:»): ahora se ve el motivo.

## [0.10.0] - 2026-12-15

### Añadido
- **Enlace entre PCs** (primera parte): dos PCs con kushare se emparejan igual que con el teléfono (*Dispositivos → Buscar*, o `kushare pair`) y comparten estado, reproductores, salidas de audio y, si se activan, notificaciones. Las funciones de teléfono (SMS, fotos, llamadas, cámara…) contestan al momento «es un PC» en vez de esperar.
- **Diagnóstico de red entre PCs**: `kushare doctor --pcs` y el botón *Diagnóstico de red* de *Dispositivos* dicen si el otro PC se ve en la red, si está en la misma subred, si su puerto es alcanzable (con la latencia) y qué herramientas faltan para archivos y pantalla remota. `kushare doctor` lo incluye al final.
- El anuncio mDNS del enlace lleva el tipo de dispositivo (TXT `k`: `desktop`/`android`).
- **Archivos entre PCs**: `kushare send-to <PC> <archivos…>`, *Enviar archivos* en la tarjeta del PC (*Dispositivos*), `e` en la pestaña *Dispositivos* de la TUI y *Enviar archivo…* de la bandeja. Van por el enlace ya abierto (cifrado y autenticado: no se confirma en el otro PC y basta con que uno de los dos pueda conectar con el otro), en trozos de 256 KiB, y el receptor comprueba el SHA-256 antes de dejarlos en Descargas (« (1)» si el nombre existe). Aviso al terminar en los dos PCs, con *Abrir* y *Mostrar carpeta*. Medido: ~15–18 MiB/s por Wi-Fi entre dos PCs.
- **Carpetas entre PCs**: `kushare share add <carpeta> [--rw]` elige qué ve el otro PC (solo eso, servido con `sftp-server`/`rsync` dentro de una jaula de bubblewrap; de solo lectura salvo `--rw`). `kushare mount <PC>` monta sus carpetas con sshfs en `~/kushare/<nombre>` (se desmonta al desconectar o cerrar el daemon) y `kushare sync add|run|remove` guarda pares de carpetas que se copian con rsync en un sentido u otro (`--pull`, `--delete`); `kushare rsh` es la «shell remota» de rsync por el enlace, solo para `rsync --server`. En la GUI, página nueva *Carpetas* (sale con un PC emparejado: montar y abrir, compartir, sincronizar con aviso al terminar); en la TUI, pestaña *Carpetas*. Si el rsync del otro PC falla, el error y su código llegan a este lado.
- **Pantalla de otro PC**: `kushare screen <PC> [--output X|all] [--view-only] [--list]`, la fila *Pantalla* de la tarjeta del PC en *Dispositivos* (principal, todas o una de la lista, y *Solo ver*) y `v`/`V` en la TUI. Abre un visor VNC (TigerVNC, Remmina o KRDC; `KUSHARE_VNC_VIEWER` para otro) que va por el enlace hasta un `wayvnc` que el otro PC arranca solo para esa conexión. Allí se pide permiso con una notificación (*Permitir*, *Permitir siempre*, *Rechazar*) y, mientras dura, un aviso fijo deja *Cortar*. Las pantallas se listan por Wayland, así que vale igual en Hyprland, niri o sway. En la GUI los monitores del otro PC salen dibujados como están colocados y a escala (se detectan solos al conectarse): un clic abre ese monitor y, con la ventana abierta, un clic en otro la **cambia en caliente** sin reconectar (también `kushare screen <PC> --switch <pantalla|next>` y `o` en la TUI); el aviso del otro PC dice qué pantalla se ve.
- **Perfiles de rendimiento** para la pantalla remota, como en AnyDesk: *Calidad* (imagen sin pérdidas, hasta 60 fps; ~3,7 MiB/s medidos con vídeo en movimiento), *Equilibrado* (el visor se ajusta a la red, 30 fps; ~1 MiB/s) y *Velocidad* (JPEG bajo y más compresión, 20 fps; ~0,3 MiB/s). Botones en la fila *Pantallas* de la GUI (con la ventana abierta, se reabre sola con el perfil nuevo y sin volver a pedir permiso: el otro PC no pregunta otra vez durante 20 s tras una sesión permitida, salvo si se pulsó *Cortar* o se pide controlar tras haber dado solo «ver»), `kushare screen --profile`, `p` en la TUI. Se recuerda por PC. H.264 por GPU (`wayvnc --gpu`) se probó y se descartó: con NVIDIA wayvnc se cae y neatvnc acababa mandando la imagen sin comprimir.
- Paquetes: rsync, sshfs, bubblewrap, el `sftp-server` de OpenSSH, wayvnc y TigerVNC pasan a ser dependencias (se instalan solos).
- **El teléfono como touchpad y teclado** (pantalla *Touchpad* de la app): mueve el ratón, hace clic, desplaza y escribe en el PC, también por Bluetooth. Ratón y teclas especiales con `/dev/uinput` (el paquete trae la regla udev y carga el módulo `uinput`); el texto va por el teclado virtual de Wayland con su propia distribución, así que la ñ, los acentos y los emojis salen bien con cualquier teclado. En GNOME se usa su API RemoteDesktop. Se apaga con el ajuste *Control desde el teléfono* (`remote-input`). `kushare doctor` comprueba el acceso a `/dev/uinput`.
- **Bloquear** en los dos sentidos: `kushare lock <dispositivo>`, el botón *Bloquear* de la página *Teléfono* y `L` en la TUI bloquean el teléfono (con el servicio de accesibilidad de la app); desde el teléfono se bloquea el PC (`loginctl lock-session`).
- `kushare type <dispositivo> [texto] [--key K]` escribe o pulsa teclas en el teléfono.
- **Ver y controlar la pantalla del teléfono**, como scrcpy: `kushare phone-screen <teléfono> [--profile]`, *Ver pantalla* en la página *Teléfono*, `W` en la TUI. Vídeo H.264 por Wi-Fi (perfiles *Calidad*, *Equilibrado*, *Velocidad*), clic y arrastre = toques, clic derecho = atrás, rueda = desplazar, el teclado escribe; botones Atrás, Inicio, Recientes y Bloquear.
- **El teléfono como segunda pantalla**: desde la app (*Usar como segunda pantalla* en la tarjeta del PC) o desde el PC (`kushare second-screen <teléfono>`, *Segunda pantalla* en la página *Teléfono*, `Y` en la TUI). En Hyprland y sway se crea un monitor virtual del tamaño del teléfono, que se quita al cerrar; en GNOME, con Mutter (`RecordVirtual`); en KDE Plasma, con el portal de captura (pregunta la primera vez y lo recuerda); en niri y otros el teléfono refleja una pantalla (`--mirror`). Los toques son el ratón en esa pantalla (mantener = clic derecho, dos dedos = desplazar). Vídeo H.264 con `x264enc` (`KUSHARE_H264_ENCODER` para otro), solo por Wi-Fi; si el teléfono se atrasa no se captura hasta que se pone al día. `kushare doctor` dice qué hará en tu escritorio.

### Cambiado
- Entre dos PCs las notificaciones empiezan apagadas (saldrían repetidas); se encienden en *Dispositivos*.
- Nuevo `LinkManager::send_feature_paced` para flujos largos: deja pocos mensajes por delante en la cola, así que una notificación no espera a un archivo entero.
- El daemon sigue funcionando sin bandeja del sistema (antes se cerraba si el escritorio no tenía StatusNotifierWatcher).

### Corregido
- Aceptar un emparejado por D-Bus/CLI fallaba si el otro dispositivo no había salido en un escaneo propio.
- El enlace podía guardar como dirección de un PC una IPv6 de enlace local (`fe80::…`) sin interfaz, con la que no se puede conectar: tras reiniciar no volvía a enlazar hasta buscar a mano. Se ignoran.

## [0.9.1] - 2026-12-11

### Cambiado
- **Tarjetas de plugins en la GUI** más vistosas: porcentajes en anillos, valores cortos en baldosas grandes y estados como etiquetas.

## [0.9.0] - 2026-12-11

### Añadido
- **Plugins**: funciones que no vienen en la instalación base. Un plugin del PC es un programa aparte con un manifiesto `plugin.toml`, en `/usr/lib/kushare/plugins/<id>/` o `~/.local/share/kushare/plugins/<id>/`, que habla con el daemon por JSON (crate `kushare-plugin`) y describe tarjetas con valores, barras, estados y botones; el daemon lo arranca, lo vuelve a arrancar si se cae y guarda si está activado (`~/.config/kushare/plugins.toml`). Se ven y se controlan con `kushare plugins [list|show|on|off|action]`, la página *Plugins* de la GUI y la pestaña *Plugins* de la TUI (solo salen si hay alguno instalado). Ejemplo para quien quiera escribir uno: `plugins/demo`.
- **Plugins del teléfono**: los plugins de la app de Android llegan por el enlace y se ven en la página *Teléfono* de la GUI (y en la pestaña *Teléfono* de la TUI, y en `kushare plugins` con id `<teléfono>/<id>`); sus botones se mandan al teléfono. El primero es el **IQOS ILUMA**: batería del cargador y del holder, voltaje, usos, días de uso, firmware, modelo, ajustes y «Buscar mi IQOS». Necesita kushare-android 0.9.0.
- Los plugins del PC también se ven en el teléfono (*Dispositivos → Del PC*).

## [0.8.8] - 2026-12-08

### Añadido
- **Adaptador Bluetooth seleccionable** (el integrado y un dongle USB): `kushare bt-adapter [hciN|MAC|usb|auto]` y *Ajustes → Adaptador Bluetooth* en la GUI. Se guarda por MAC (ajuste `bt_adapter` de `daemon.toml`) y vale al momento para las conexiones nuevas; también lo usan el audio del teléfono, el BLE, `doctor` y la lista de vinculados de la GUI.
- **Compartir internet con un adaptador Wi-Fi USB**: si hay uno libre que admita punto de acceso, la red va entera en él, en su propio canal (5 GHz si la radio puede; si hostapd falla ahí, 2,4 GHz), sin depender del canal de la Wi-Fi del PC ni cambiar de antena, y con canal ancho (80 MHz si la radio y los 4 canales del bloque lo permiten; si no 40 o 20); al apagarla vuelve a NetworkManager. Medido con un RTL8822BU: ~26 MiB/s entre el teléfono y el PC (9–11 a 20 MHz; la Wi-Fi integrada daba ~2,6). Se elige con `kushare hotspot adapter [interfaz|usb|auto]` o la lista *Adaptador Wi-Fi* de la tarjeta (automático = uno libre si lo hay). El estado dice qué adaptador lleva la red.

### Corregido
- **Compartir internet** con varias tarjetas Wi-Fi: la comprobación de canales «no IR» leía todas las radios a la vez y podía confundirlas; ahora mira solo la del adaptador.

## [0.8.7] - 2026-11-30

### Añadido
- **Reproductores del teléfono en el escritorio (MPRIS)**: mientras la música del teléfono suena en el PC por Bluetooth (`kushare phone-audio … on`), cada reproductor del teléfono aparece como `org.mpris.MediaPlayer2.kushare.<App>_<id>` con título, artista, álbum, carátula y posición. Se controla como cualquier otro: teclas multimedia, `playerctl`, la barra o el widget del escritorio; las órdenes van al teléfono. Al desconectar el audio, o el teléfono, desaparece. Ajuste `phone-mpris` (activado por defecto; interruptor en Ajustes). Estos reproductores no se devuelven al teléfono como «reproductores del PC».

## [0.8.6] - 2026-11-25

### Cambiado
- **Compartir internet**: si el canal de la Wi-Fi del PC no sirve para crear la red y la misma red tiene otra antena que sí, kushare se pasa a ella **solo** al encenderla (antes había que pulsar un botón) y avisa de en qué antena quedó; al apagar vuelve a la de antes. Ajuste `hotspot-auto-antenna` (activado por defecto; interruptor en la tarjeta *Compartir internet*). Con el ajuste apagado el error es más corto y el botón ofrece el cambio.

## [0.8.5] - 2026-11-25

### Añadido
- Páginas de manual en inglés y español: `man kushare` (todas las órdenes, archivos, variables de entorno y ejemplos), `man kushare-tui` (pestañas y teclas) y `man kushare-gui`. Con el sistema en español se ven en español; con cualquier otro idioma, en inglés (`man -L es` o `man -L en` para elegir). Se instalan con los paquetes de Arch, Debian y Fedora.
- `kushare-gui --help` y `--version` (antes abrían la ventana).
- **Compartir internet**: el PC crea una red Wi-Fi propia para el teléfono sin desconectarse de la suya (interfaz virtual en modo punto de acceso + `hostapd`, en el mismo canal; DHCP y NAT con NetworkManager). Nombre y clave elegibles, con clave aleatoria por defecto; QR para conectarse con la cámara y botón «Enviar al teléfono» por el enlace (mensaje `WifiNetwork`, 53). En la GUI (Ajustes), la CLI (`kushare hotspot on|off|status|qr|config|send`) y la TUI (Dispositivos). La parte con root la hace el ayudante `/usr/lib/kushare/kushare-hotspot`, lanzado con `pkexec` (regla de polkit `org.kushare.hotspot`); se apaga solo al cerrar el daemon. `kushare doctor` comprueba la tarjeta, el canal, `hostapd` y polkit. Si la Wi-Fi del PC está en un canal en el que la tarjeta no puede emitir («no IR») y la misma red tiene otra antena en uno válido, se ofrece pasarse a ella mientras la red esté encendida (se restaura al apagar, o al arrancar si el daemon se cerró de golpe). Con firewalld, mientras la red está encendida se abren (solo en tiempo de ejecución) el puerto del enlace y mDNS en la zona del puente, para que el teléfono también pueda conectarse al PC por ella. Medido: ~2,6 MiB/s en el teléfono.
- **Compartir internet por cable USB** (avanzado): `kushare usb-internet on|off|status`, interruptor en la GUI y `u` en la TUI. El teléfono abre una VPN y su tráfico llega por `adb reverse` a un túnel `kshusb0` que NetworkManager crea a nombre del usuario con NAT y DNS: sin root ni ayudante. Mensajes `UsbTether`/`UsbTetherStop`/`UsbTetherState` (54–56). ~1,3–2 MiB/s.

## [0.8.4] - 2026-11-19

### Añadido
- El teléfono puede cambiar el **volumen** y el silencio de la salida de audio del PC (`pactl`). Las salidas de audio llevan ahora su volumen y si están silenciadas, y hay una orden nueva `SetAudioVolume` en el protocolo (compatible con versiones anteriores).

## [0.8.3] - 2026-11-17

### Cambiado
- Menos batería en el modo Bluetooth: la lista de reproductores ya no se reenvía cuando solo avanza la posición
  (el receptor la extrapola; los saltos, pausas y cambios de canción sí se mandan) y, al conectar, se manda con
  la posición puesta al día.
- Keepalive: cada lado omite su ping si acaba de recibir tráfico, así que casi solo uno de los dos los manda.
- Binarios con LTO y una sola unidad de código: un 20–26 % más pequeños (daemon 20→15 MB, GUI 26→21 MB,
  TUI 5,8→4,3 MB).
- Documentación de `cargo doc` sin avisos.

## [0.8.2] - 2026-11-16

### Añadido
- **Ventana propia para responder** a una notificación del teléfono
  (`kushare-gui --reply`): el mensaje y un cuadro de texto de varias líneas,
  Enviar (Ctrl+Enter) y Cancelar (Esc), con el tema de kushare. Se usa antes que
  zenity/kdialog. Su `app_id` es `org.kushare.reply` (para dejarla flotando en
  Hyprland y otros).

### Rendimiento
- **GUI**: con un teléfono conectado redibujaba a 25 fps para girar el icono de
  «Conectado» (≈2,6 % de CPU y ~400 despertares/s con la ventana quieta). Ahora
  solo anima lo pasajero (buscar, emparejar, fotos nuevas, webcam/micrófono):
  0 % y ~12 despertares/s.
- **Portapapeles por eventos** en Wayland (`zwlr_data_control`): antes leía el
  portapapeles entero cada segundo (despertando también a la app dueña); ahora
  no hace nada hasta que algo cambia. X11 y compositores sin data-control
  siguen sondeando.
- El daemon usa 4 hilos de trabajo en lugar de uno por núcleo (25 → 13 hilos);
  la TUI, uno.
- **Límites de caché** para miniaturas (64 MB), iconos, carátulas y fotos de
  contacto (32 MB cada una), además de las fotos (400 MB); se recorta al
  arrancar y tras cada precarga.

### Interno
- `link/features.rs` (2 900 líneas) partido en `features/{mod,hardware,
  phone_data,photos,local_audio,phone_audio}.rs`, y las vistas de la GUI en
  `home`, `phone`, `gallery`, `settings` y `dialogs`. Sin cambios de
  comportamiento.

## [0.8.1] - 2026-11-16

### Añadido
- **Barra de llamada en curso** arriba en todas las páginas de la GUI: quién
  llama (foto o iniciales), estado y tiempo de llamada («En llamada · 3:25»),
  silenciar el micrófono, teclado de tonos y **Colgar**; si está sonando,
  *Contestar* y *Rechazar*. Sustituye a la franja de llamada del panel del
  teléfono. En la TUI, la misma barra en todas las pestañas con `H` (colgar o
  rechazar), `A` (contestar) y `M` (silenciar) desde cualquier pestaña.

## [0.8.0] - 2026-11-16

### Añadido
- **El teléfono como micrófono del PC**: aparece la entrada «Micrófono de
  <teléfono>» (`kushare_mic`, con `module-pipe-source` de pipewire-pulse) que
  pueden usar todas las apps; opcionalmente como entrada predeterminada
  mientras dure. Por Wi-Fi va en PCM de 48 kHz; solo con Bluetooth, en
  IMA-ADPCM de 16 kHz (≈ 8 KB/s), y si se pierde la Wi-Fi el teléfono pasa
  solo a Bluetooth. GUI (tarjeta con medidor de nivel en *Cámara y micrófono*
  y botón en el panel del teléfono), CLI (`kushare mic start|stop|status`) y
  TUI (teclas `m` y `d`). Protocolo: `Feature.mic_*`.
- **Webcam sin v4l2loopback**: cámara virtual de **PipeWire** (`Video/Source`,
  sin módulo del kernel ni root) con GStreamer (`gst-plugin-pipewire` y
  `rawvideoparse` de gst-plugins-bad) como subproceso. Motor automático
  (v4l2loopback si está; si no, PipeWire) o elegido: GUI (selector «Motor»),
  CLI (`kushare webcam start --backend auto|v4l2|pipewire`) y TUI (tecla `p`).
  `kushare doctor` revisa ambos motores.
- **Tonos DTMF durante una llamada** (menús de voz, extensiones): el teclado de
  la página *Llamadas* manda tonos mientras hay una llamada en curso (botón
  «Teclado» en el panel), `kushare dtmf <disp> <dígitos>` y la TUI (cifras en
  la pestaña Llamadas). Van por Bluetooth manos libres (`AT+VTS` con la API
  `org.pipewire.Telephony` de PipeWire) y, si no se puede, como sonido por el
  audio de la llamada cuando se oye en el PC. Límite conocido: Android corta
  los tonos de Bluetooth a ~5 ms y algunos menús (p. ej. buzones en VoLTE) no
  los reconocen.
- Código de audio compartido PC/teléfono en `kushare-core::audio` (IMA-ADPCM,
  remuestreo, tonos DTMF) con tests.

## [0.7.0] - 2026-11-13

### Añadido
- **Encontrar teléfono**: lo hace sonar a todo volumen aunque esté en silencio,
  vibración o No molestar, con la linterna parpadeando, hasta que se silencie
  en su pantalla o pasen 5 min. GUI (panel del teléfono y página *Teléfono*),
  CLI (`kushare find <disp>` / `--stop`) y TUI (tecla `f`). Protocolo:
  `Feature.find_phone`.
- **Lo que suena en el teléfono** con su carátula, título, artista, controles y
  barra de progreso: en el panel del teléfono de la GUI, en la TUI y en
  `kushare status`. Protocolo: `MediaPlayer.art/position_ms/duration_ms`.
- **TUI nueva, parecida a la GUI**: ahora controla al daemon por D-Bus, con
  pestañas (Inicio, Teléfono, Mensajes, Llamadas, Notificaciones, Portapapeles,
  Dispositivos, Enviar) y, si la terminal es ancha, el panel del teléfono con su
  estado, lo que suena y sus notificaciones. Sustituye a la TUI antigua de
  Quick Share (que tenía su propio receptor).
- **El teléfono como webcam del PC**: se elige cualquiera de sus cámaras
  (frontal, traseras, teleobjetivo, multicámara, visión nocturna…) y aparece
  como una webcam más (navegador, OBS, videollamadas) a través de
  **v4l2loopback** (cualquier variante, también la de DroidCam). El vídeo va
  en JPEG por el enlace de datos Wi-Fi cifrado y se descodifica en Rust puro;
  si el PC se retrasa se descartan fotogramas en vez de acumular retraso. GUI
  (página *Cámara* y botón en el panel), CLI (`kushare webcam
  cameras|start|stop|status`) y TUI (pestaña 9). Necesita la misma Wi-Fi.
- **Escáner de QR y códigos de barras** del teléfono: lo leído llega al PC
  con un aviso según lo que sea (web: *Abrir en el navegador* / *Copiar*;
  Wi-Fi: red y *Copiar contraseña*; texto: *Copiar* / *Guardar*) y queda en
  un historial (`~/.local/share/kushare/qr.json`, solo para tu usuario). Solo
  se abren webs http/https y siempre con un clic. GUI (página *Cámara* y
  botón en el panel), CLI (`kushare qr scan|list|open|copy|save|forget`) y TUI
  (pestaña 0).
- Protocolo: `Feature` 38–46 (cámaras, webcam, QR).

## [0.6.1] - 2026-11-13

### Corregido
- Las fotos de los contactos no se veían en *Llamadas*: se guardaban con la
  extensión `.img` y el visor deduce el formato por ella. Ahora se guardan
  como `.jpg` o `.png` según su contenido (las de la 0.6.0 se vuelven a pedir).

## [0.6.0] - 2026-11-13

### Añadido
- **Disposición adaptativa** en la GUI: usa todo el ancho de la ventana (antes
  920 px como mucho) y, si es ancha, muestra el **panel del teléfono** al lado
  de la página, como Enlace Móvil: miniatura con su fondo de pantalla, nombre,
  Bluetooth/Wi-Fi, batería, «Conectado», timbre (normal / vibrar / silencio),
  llamada en curso y sus **notificaciones siempre a la vista**. En ventanas
  estrechas queda una franja de estado arriba (con cuántas notificaciones hay),
  los títulos y márgenes se reducen y las columnas se apilan.
  *Ajustes → Apariencia → Mostrar panel del teléfono* lo oculta.
- **Menú de pestañas a elegir**: izquierda (como antes), arriba (como Enlace
  Móvil), abajo o derecha (*Ajustes → Apariencia*).
- **Fotos de los contactos** en *Llamadas* (o sus iniciales en un círculo de
  color si no tienen) y el tipo de llamada (perdida, saliente…) bajo el nombre.
  El PC las guarda en `~/.cache/kushare/contacts` y solo pide las que faltan.
  Protocolo: `CallLogEntry.photo_key`, `Contact.photo_key` y
  `Feature.contact_photos_request/contact_photos` (por el enlace de datos Wi-Fi
  si lo hay). Con un teléfono 0.5.x salen las iniciales.

### Cambiado
- *Llamadas* como en Enlace Móvil: los recientes a la izquierda ocupando todo
  el alto y el teclado a la derecha. *Mensajes* y *Notificaciones* también
  llenan el alto de la ventana; la galería pone más columnas cuanto más ancha.
- *Mensajes*: avatares con iniciales; en ventanas estrechas se ve la lista o la
  conversación (con «←» para volver).
- D-Bus: `CallLog` y `Contacts` devuelven también la ruta de la foto.

### Corregido
- Sin Wi-Fi común con el teléfono (otra red o aislamiento de clientes), cada
  petición pesada esperaba 2 s intentando abrir el enlace de datos: ahora, si
  la última prueba dijo que no llega, va directa por Bluetooth (se vuelve a
  probar al cambiar de red).
- La precarga de fotos solo se hace por Wi-Fi: por Bluetooth ocupaba el enlace
  varios minutos al arrancar y retrasaba SMS, llamadas y notificaciones.

## [0.5.2] - 2026-11-11

### Cambiado
- GUI con animaciones en lugar de cambios bruscos (se desactivan con
  *Ajustes → Animaciones*):
  - Notificaciones: al descartar una, sale deslizándose hacia la derecha y el
    hueco se cierra; con *Descartar todas* salen en cascada. Las que se quitan
    en el teléfono también se van así, y las nuevas entran deslizándose.
  - Las páginas entran con un leve desplazamiento al navegar.
  - El aviso emergente de abajo entra y sale deslizándose y se cierra solo a
    los 5 s (antes se quedaba hasta pulsarlo).
- La página *Avisos* pasa a llamarse *Notificaciones*.

## [0.5.1] - 2026-11-10

### Cambiado
- La conexión híbrida se ve sola: al conectar y en cada cambio de red (del
  teléfono o del PC) el PC comprueba si alcanza al teléfono por Wi-Fi, y la
  GUI, `kushare devices` («+ datos wifi listo») y el teléfono muestran
  «Bluetooth + Wi-Fi» sin tener que abrir fotos. Al salir de la red vuelve a
  «Bluetooth» en ~2 s; al entrar, «Bluetooth + Wi-Fi» en ~6 s.
- Protocolo: `Feature.lan_status` (el PC le dice al teléfono si el Wi-Fi funciona).

## [0.5.0] - 2026-11-07

### Añadido
- **Conexión híbrida** (por defecto), como Enlace Móvil: el enlace de
  control (notificaciones, llamadas, multimedia, timbre, portapapeles,
  proximidad) va por **Bluetooth**, que en reposo apenas gasta; lo pesado
  (fotos, galería, SMS, contactos, registro de llamadas, avisos, fondo de
  pantalla) abre **a demanda** un enlace de datos por **Wi-Fi** con el
  teléfono, autenticado y cifrado igual, que se cierra solo tras 30 s sin
  uso (la radio Wi-Fi vuelve a ahorro de energía). El teléfono dice su IP
  por Bluetooth: no hace falta escanear la red.
  En casa: 30 miniaturas en 0,5 s (antes ~6 s) y una foto de 3 MB en 0,5 s
  (antes ~70 s). Sin Wi-Fi común, todo sigue por Bluetooth como antes.
- Modo **Solo Bluetooth** (el de la 0.4): `kushare setting hybrid off` o
  *Ajustes → Funciones*.
- **Bloqueo dinámico** (desactivado por defecto): si el teléfono se aleja
  (se pierde su Bluetooth ~30 s), el PC avisa con *Cancelar* y bloquea la
  sesión (`loginctl lock-session`). `kushare setting dynamic-lock on`.
- `kushare devices` muestra el enlace de datos: «conectado por bluetooth +
  datos wifi (…)».

### Cambiado
- El enlace de control se reconecta **primero por Bluetooth** y solo usa
  Wi-Fi si no hay Bluetooth; si quedó por Wi-Fi, vuelve a Bluetooth en
  cuanto se puede (un enlace por Bluetooth siempre sustituye a uno por Wi-Fi).

## [0.4.1] - 2026-11-07

### Añadido
- **Aviso de foto nueva**: cuando el teléfono tiene una foto o captura nueva,
  una notificación del escritorio con la miniatura y los botones *Ver* (la
  original, ya precargada), *Copiar* y *Galería*. Se apaga en *Ajustes →
  Funciones* (`photo-notify`). No avisa de las que ya había al conectar.

### Cambiado
- PKGBUILD sin LTO (`ring` no enlazaba con el LTO de makepkg).

## [0.4.0] - 2026-11-07

"Enlace Móvil" para Linux: el teléfono entero desde el PC.

### Añadido
- **Mensajes (SMS)**: conversaciones del teléfono en la GUI (con búsqueda),
  el hilo en burbujas, responder y empezar conversaciones nuevas; se
  refresca solo al llegar un SMS. CLI: `kushare sms`.
- **Llamadas**: marcador con teclado de teléfono que admite letras
  (1-800-FLORES) y busca contactos por nombre, número o teclas (T9);
  registro de llamadas recientes con volver a llamar o mandar SMS. La
  llamada la hace el teléfono. CLI: `kushare dial`, `calls`, `contacts`.
- **Notificaciones del teléfono** (página *Avisos*): todas las que hay
  ahora en el teléfono, con sus acciones, respuesta rápida y descartar (una
  o todas). CLI: `kushare phone-notifs`.
- **Portapapeles compartido** en ambos sentidos (Wayland con
  *data-control*; X11 como respaldo), con **historial opcional**
  (desactivado por defecto, guardado solo para el usuario). Lo que un gestor
  de contraseñas marca como secreto no se comparte. CLI: `kushare clipboard`.
- **Visor de fotos propio**: la miniatura se agranda al instante y la
  sustituye la original al llegar; abrir con el visor del sistema, copiar
  (como imagen y como archivo), guardar como… y eliminar del teléfono (con
  confirmación). ←/→ y Esc.
- **Fotos por Bluetooth sin esperas**: las miniaturas se guardan en caché y
  el teléfono no las vuelve a mandar; la galería se enseña al instante
  (también sin conexión); las 6 fotos más recientes se **precargan** en
  segundo plano a baja prioridad (trozos pequeños que no frenan las
  notificaciones). Se puede desactivar en *Ajustes*.
- **Fondo de pantalla** del teléfono en la tarjeta de *Teléfono* (o un
  degradado con sus colores si Android no deja leer la imagen).
- **Audio de este PC**: elegir salida y entrada (micrófono, p. ej. para las
  llamadas) desde la GUI. CLI: `kushare pc-audio`.
- **Actualizaciones**: el daemon mira una vez al día si hay versión nueva
  en GitHub y avisa; en *Ajustes → Actualizaciones* se descarga el paquete
  de tu sistema (Arch, Debian o Fedora), se comprueba su SHA-256 contra el
  `SHA256SUMS` del release y se instala con `pkexec`. CLI: `kushare update`.
- **Inglés**: `locales/en.json` (GUI, bandeja y avisos). Selector de idioma
  en *Ajustes* (Sistema, Español, English).
- Ajustes del daemon (`~/.config/kushare/daemon.toml`):
  `clipboard-sync`, `clipboard-history`, `photo-prefetch`, `update-check`.
  CLI: `kushare setting`.
- `scripts/bump-version.sh X.Y.Z`: sube la versión en todos los sitios de
  los dos proyectos.
- Protocolo: mensajes de portapapeles, SMS, registro de llamadas, contactos,
  marcar, notificaciones activas, fondo de pantalla, borrar fotos y
  `CommandResult` (retrocompatible); `have_thumbnails` y descargas de fondo
  en las fotos.

### Cambiado
- La foto original se descarga a la caché de kushare (`~/.cache/kushare/
  photos`, máx. 400 MB); *Guardar como…* o `kushare photos --download`
  la copian donde quieras.
- Miniaturas, fotos, fondos e historial se guardan con permisos 0600/0700.
- Menú lateral más compacto para las páginas nuevas.

### Corregido
- La versión de la 0.3.1 se quedó en 0.3.0 en la GUI y en los nombres del
  `.deb`/`.rpm` (el `Cargo.toml` no se había actualizado).

## [0.3.1] - 2026-11-07

### Añadido
- Fotos en vivo: el teléfono avisa al instante de las nuevas
  (`PhotosChanged`) y aparecen al principio del mosaico con una animación,
  sin recargarlo.
- Traducciones en JSON (`crates/kushare-i18n`, `locales/es.json`).
- FAQ de audio (dirección del audio y códecs Bluetooth).

### Corregido
- Elegir la salida de audio del PC desde el teléfono no hacía nada con
  salidas no disponibles (HDMI sin nada): se ocultan y se comprueba el cambio.
- Procesos `pactl subscribe` huérfanos al cerrar el daemon.
- Menú lateral desalineado en *Dispositivos*; más iconos en la GUI.

## [0.3.0] - 2026-11-06

### Añadido
- **Batería**: la del teléfono se ve en la bandeja, la GUI y `kushare status`,
  con aviso al bajar del 15 %; la del portátil se manda al teléfono (en un
  sobremesa no se manda nada).
- **Multimedia**: los reproductores del teléfono (sesiones de Android:
  YouTube, TIDAL, Spotify…) se controlan desde el PC, y los del PC (MPRIS:
  mpd, navegadores, clientes de música…) desde el teléfono; anterior,
  reproducir/pausar, siguiente y *Pausar todo*.
- **Salida de audio**: el teléfono ve y elige la salida del PC
  (PipeWire/PulseAudio vía `pactl`, mueve también lo que ya suena); el PC ve
  la salida del teléfono.
- **Modo de timbre** del teléfono (sonido, vibración, silencio) desde el PC.
- **Llamadas**: aviso de llamada entrante con *Contestar*/*Rechazar*, y
  *Colgar*/*Silenciar micrófono* durante la llamada; **audio del teléfono en
  el PC** (Bluetooth HFP + A2DP: el PC hace de manos libres y de altavoz).
- **Fotos**: galería del teléfono en la GUI (miniaturas por páginas) y
  descarga del original a *Descargas*; también `kushare photos`.
- GUI: páginas *Teléfono* y *Fotos*. Bandeja: batería, multimedia, salida de
  audio y timbre por dispositivo.
- CLI: `status`, `media`, `audio`, `ringer`, `call`, `phone-audio`, `photos`.
- API D-Bus: `PeerState`, `MediaCommand`, `SetAudioOutput`, `SetRinger`,
  `CallCommand`, `PhoneAudio`, `Photos`, `FetchPhoto` y la señal
  `PeerStateChanged`.
- Protocolo: mensaje `Feature` en `kushare_link.proto` (compatible: los
  peers antiguos lo ignoran).

### Cambiado
- **Esquema de colores** violeta (#9d06d8) con acento rosa, igual en la GUI y
  en Android; OLED con negro puro.
- **Icono de bandeja** propio (el mismo dibujo que el de la app Android), en
  vez del cuadrado azul provisional.
- Los dispositivos también se pueden indicar con una parte del nombre
  (`kushare status armor`).

## [0.2.0] - 2026-11-05

### Añadido
- **`kushare-gui`**: interfaz gráfica (iced) con estado del enlace,
  dispositivos (emparejar por red o Bluetooth con PIN, direcciones de
  notificaciones, filtro por app, enviar archivos), ajustes de tema (Sistema,
  Claro, Oscuro, OLED) y diagnóstico. Controla al daemon por D-Bus.
- **`kushare doctor`**: diagnóstico de puerto, firewall (firewalld y ufw),
  mDNS, Bluetooth, servidor de notificaciones y otros puentes, con el comando
  exacto para arreglar cada problema.
- **FAQ** con los problemas comunes (firewall, redes que aíslan dispositivos,
  KDE Connect, arranque automático…).
- Los paquetes instalan la GUI, su lanzador, el **autoarranque del daemon** al
  iniciar sesión (`/etc/xdg/autostart`) y un servicio de usuario de systemd
  opcional.
- Crate `kushare-dbus` con el contrato D-Bus compartido por CLI y GUI.
- **Enlace persistente con kushare-android** (crate `kushare-link`): identidad
  Ed25519 por dispositivo, emparejado con PIN de 6 dígitos confirmado en ambos
  lados, reconexión automática autenticada sin PIN, keepalive y resolución de
  conexiones duplicadas. Protocolo propio (`_kushare-link._tcp`, puerto 47816,
  RFCOMM `6f3a2d10-…`), separado de Quick Share.
- **Notificaciones sincronizadas** en ambas direcciones: captura de las del
  escritorio (D-Bus `BecomeMonitor`, cualquier servidor de notificaciones),
  espejos de las del teléfono con icono, acciones y respuesta (inline en KDE,
  diálogo zenity/kdialog en el resto), descartar sincronizado, filtro por app y
  cada dirección activable desde cualquiera de los dos lados.
- Emparejado y enlace **por Bluetooth** para redes que aíslan a los clientes.
- API D-Bus `org.kushare.Daemon` y subcomandos `devices`, `scan`, `pair`,
  `unpair`, `notif`, `apps`, `block`, `unblock`, `quit`.
- Submenú *Dispositivos* en la bandeja (direcciones, emparejar, desemparejar,
  buscar, enviar archivo por Bluetooth).
- `send-bt` recuperado: delega en el daemon por D-Bus si está corriendo.
- El daemon recibe archivos también por Bluetooth RFCOMM.

### Cambiado
- Si el puerto 47816 está ocupado, el daemon usa otro libre en vez de fallar
  (propiedad D-Bus `LinkPort`).
- Sin escaneo de red continuo: solo bajo demanda (`kushare scan`).
- Keepalive por Bluetooth de 4 min y reconexión que duerme hasta el próximo
  intento, para gastar menos.
- `SecureChannel` admite secuencia estricta (rechaza mensajes repetidos).
- mDNS genérico por tipo de servicio y nombres de host DNS válidos.

### Corregido
- `make clean` borraba `src/` (el código del binario); `package-arch` ya no
  corre `makepkg` en la raíz del repo ni hace `chown` sobre él.
- Interbloqueo en `BtService` entre la aceptación y `connect()` en el mismo
  proceso.
- Bucle infinito de notificaciones al usar kushare junto a KDE Connect.

## [0.1.0] - 2026-09-22

### Añadido
- Implementación inicial: protocolo Quick Share (UKEY2, SecureMessage),
  transferencia de archivos por TCP y por Bluetooth RFCOMM, descubrimiento por
  mDNS y BLE, icono de bandeja con notificaciones D-Bus, `kushare-tui` y
  empaquetado para Arch, Debian y Fedora vía podman.

[Sin publicar]: https://github.com/tysyak/kushare/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/tysyak/kushare/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/tysyak/kushare/releases/tag/v0.2.0
[0.1.0]: https://github.com/tysyak/kushare/commit/cc5ac03
