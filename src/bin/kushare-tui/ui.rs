//! Dibujo de la TUI, con la misma organización que la GUI: pestañas arriba,
//! panel del teléfono a la izquierda (si cabe) y la página a la derecha.

use crate::app::{App, InputKind, Tab};
use kushare_i18n::{t, tf};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Borders, LineGauge, List, ListItem, ListState, Paragraph, Tabs, Wrap,
};

/// Violeta de kushare, legible sobre fondo oscuro y claro.
pub const ACCENT: Color = Color::Rgb(0xC7, 0x7D, 0xFF);
pub const DIM: Color = Color::Gray;
const ERROR: Color = Color::Rgb(0xFF, 0x8A, 0x80);
/// Ancho mínimo de la terminal para mostrar el panel del teléfono al lado.
const PANEL_MIN_WIDTH: u16 = 100;
const PANEL_WIDTH: u16 = 40;

pub fn draw(frame: &mut Frame, app: &App) {
    let call = app
        .phone_state()
        .map(|st| &st.2)
        .filter(|c| !c.0.is_empty() && c.0 != "idle");
    let [tabs, bar, body, footer] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(if call.is_some() { 3 } else { 0 }),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    draw_tabs(frame, tabs, app);
    if let Some(call) = call {
        draw_call_bar(frame, bar, app, call);
    }
    if body.width >= PANEL_MIN_WIDTH {
        let [panel, page] =
            Layout::horizontal([Constraint::Length(PANEL_WIDTH), Constraint::Min(40)]).areas(body);
        draw_panel(frame, panel, app);
        draw_page(frame, page, app);
    } else {
        draw_page(frame, body, app);
    }
    draw_footer(frame, footer, app);
}

/// Barra de llamada en curso, en todas las pestañas.
fn draw_call_bar(frame: &mut Frame, area: Rect, app: &App, call: &kushare_dbus::CallRow) {
    let (phase, number, name, muted) = call;
    let who = if name.is_empty() { number } else { name };
    let status = match phase.as_str() {
        "ringing" => t("gui.calls.incoming").to_string(),
        "dialing" => t("gui.calls.dialing").to_string(),
        _ => match app.call_since {
            Some(since) => {
                let s = since.elapsed().as_secs();
                format!("{} · {}:{:02}", t("gui.calls.active"), s / 60, s % 60)
            }
            None => t("gui.calls.active").to_string(),
        },
    };
    let keys = if phase == "ringing" {
        format!("A {} · H {}", t("gui.phone.answer"), t("gui.phone.reject"))
    } else {
        format!(
            "H {} · M {} · 4 → {}",
            t("gui.phone.hangup"),
            if *muted {
                t("gui.phone.unmute")
            } else {
                t("gui.phone.mute")
            },
            t("gui.calls.dtmf_title")
        )
    };
    let line = Line::from(vec![
        Span::styled(
            format!(" ☎ {who} "),
            Style::default().fg(Color::Black).bg(ACCENT).bold(),
        ),
        Span::raw("  "),
        Span::styled(status, Style::default().fg(ACCENT).bold()),
        Span::raw("   "),
        Span::styled(keys, Style::default().fg(DIM)),
    ]);
    frame.render_widget(
        Paragraph::new(line).block(block(t("gui.calls.active"))),
        area,
    );
}

pub fn block(title: &str) -> Block<'_> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(DIM))
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(ACCENT).bold(),
        ))
}

fn draw_tabs(frame: &mut Frame, area: Rect, app: &App) {
    let tabs = app.tabs();
    let titles: Vec<Line> = tabs
        .iter()
        .enumerate()
        .map(|(i, tab)| match tab {
            // Sin número: se llega con Tab/flechas.
            Tab::Plugins | Tab::Folders | Tab::Files => Line::from(tab.label()),
            _ => Line::from(format!("{} {}", (i + 1) % 10, tab.label())),
        })
        .collect();
    let selected = tabs.iter().position(|t| *t == app.tab).unwrap_or(0);
    let tabs = Tabs::new(titles)
        .select(selected)
        .block(block("ku"))
        .style(Style::default().fg(DIM))
        .highlight_style(Style::default().fg(Color::Black).bg(ACCENT).bold())
        .divider(" ");
    frame.render_widget(tabs, area);
}

// --- Panel del teléfono -----------------------------------------------------

fn draw_panel(frame: &mut Frame, area: Rect, app: &App) {
    let status = status_lines(app);
    let media = media_lines(app);
    let status_height = status.len() as u16 + 2;
    let media_height = if media.is_some() { 5 } else { 0 };
    let [st, md, notifs] = Layout::vertical([
        Constraint::Length(status_height),
        Constraint::Length(media_height),
        Constraint::Min(3),
    ])
    .areas(area);
    frame.render_widget(Paragraph::new(status).block(block(t("gui.nav.phone"))), st);
    if let Some((lines, ratio)) = media {
        draw_media(frame, md, lines, ratio);
    }
    draw_notifications(frame, notifs, app, true);
}

/// Estado del teléfono: nombre, conexión, batería, timbre, llamada.
fn status_lines(app: &App) -> Vec<Line<'static>> {
    if !app.connected {
        return vec![
            Line::from(t("tui.daemon_off").to_string()).fg(ERROR),
            Line::from(t("tui.daemon_off_detail").to_string()).fg(DIM),
        ];
    }
    let Some(p) = app.phone() else {
        return vec![
            Line::from(t("gui.panel.disconnected").to_string()).bold(),
            Line::from(t("gui.panel.disconnected_detail").to_string()).fg(DIM),
        ];
    };
    let via = via(&p.4);
    let mut lines = vec![
        Line::from(format!("▯ {}", p.1)).bold(),
        Line::from(vec![
            Span::styled("● ", Style::default().fg(ACCENT)),
            Span::raw(format!("{} · {via}", t("gui.panel.connected"))),
        ]),
    ];
    if let Some(st) = app.phone_state() {
        let (has, pct, charging) = st.0;
        if has {
            let style = if pct <= 15 && !charging {
                Style::default().fg(ERROR)
            } else {
                Style::default()
            };
            lines.push(Line::styled(
                format!("▮ {pct} %{}", if charging { " ⚡" } else { "" }),
                style,
            ));
        }
        if !st.1.is_empty() {
            let ringer = match st.1.as_str() {
                "vibrate" => t("gui.phone.ringer_vibrate"),
                "silent" => t("gui.phone.ringer_silent"),
                _ => t("gui.phone.ringer_normal"),
            };
            lines.push(Line::from(format!("♪ {ringer}")).fg(DIM));
        }
        let call = &st.2;
        if call.0 != "idle" {
            let who = if call.2.is_empty() { &call.1 } else { &call.2 };
            let label = match call.0.as_str() {
                "ringing" => tf("gui.phone.call_incoming", &[("who", who)]),
                "dialing" => tf("gui.phone.call_dialing", &[("who", who)]),
                _ => tf("gui.phone.call_active", &[("who", who)]),
            };
            lines.push(Line::from(format!("☎ {label}")).fg(ACCENT).bold());
        }
        if st.6 {
            lines.push(
                Line::from(format!("◉ {} (f)", t("gui.panel.find_stop")))
                    .fg(Color::Black)
                    .bg(ACCENT),
            );
        }
    }
    lines
}

fn via(transport: &str) -> &'static str {
    if transport.starts_with("bluetooth") && transport.contains("+ datos wifi") {
        "Bluetooth + Wi-Fi"
    } else if transport.starts_with("bluetooth") {
        "Bluetooth"
    } else {
        "Wi-Fi"
    }
}

/// Lo que suena: (líneas, progreso 0–1 y tiempos).
/// Progreso de lo que suena: (fracción 0–1, «1:15 / -4:01»).
type Progress = Option<(f64, String)>;

fn media_lines(app: &App) -> Option<(Vec<Line<'static>>, Progress)> {
    let st = app.phone_state()?;
    let p =
        st.3.iter()
            .find(|p| p.5 == "playing")
            .or_else(|| st.3.iter().find(|p| !p.2.is_empty()))?;
    let playing = p.5 == "playing";
    let title = if p.2.is_empty() { &p.1 } else { &p.2 };
    let artist = if p.3.is_empty() { &p.1 } else { &p.3 };
    let lines = vec![
        Line::from(vec![
            Span::styled(
                if playing { "▶ " } else { "⏸ " },
                Style::default().fg(ACCENT),
            ),
            Span::styled(title.clone(), Style::default().bold()),
        ]),
        Line::from(format!("  {artist}")).fg(DIM),
    ];
    let (_, position, duration, at) = &p.10;
    let progress = (*duration > 0).then(|| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let pos = if playing {
            position + (now - at).max(0)
        } else {
            *position
        }
        .clamp(0, *duration);
        let fmt = |ms: i64| format!("{}:{:02}", ms / 60_000, (ms / 1000) % 60);
        (
            pos as f64 / *duration as f64,
            format!("{} / -{}", fmt(pos), fmt(duration - pos)),
        )
    });
    Some((lines, progress))
}

fn draw_media(frame: &mut Frame, area: Rect, lines: Vec<Line<'static>>, progress: Progress) {
    let outer = block(t("tui.now_playing"));
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    let [text, gauge] =
        Layout::vertical([Constraint::Length(2), Constraint::Length(1)]).areas(inner);
    frame.render_widget(Paragraph::new(lines), text);
    if let Some((ratio, label)) = progress {
        frame.render_widget(
            LineGauge::default()
                .ratio(ratio.clamp(0.0, 1.0))
                .label(label)
                .filled_style(Style::default().fg(ACCENT))
                .unfilled_style(Style::default().fg(Color::DarkGray)),
            gauge,
        );
    }
}

fn draw_notifications(frame: &mut Frame, area: Rect, app: &App, compact: bool) {
    let title = format!("{} ({})", t("gui.nav.notifications"), app.notifs.len());
    let width = area.width.saturating_sub(4) as usize;
    let items: Vec<ListItem> = app
        .notifs
        .iter()
        .map(|n| {
            let mut lines = vec![
                Line::from(format!("{} · {}", n.2, fmt_time(n.5))).fg(DIM),
                Line::from(cut(&n.3, width)).bold(),
            ];
            if !n.4.is_empty() {
                let body_lines = if compact { 2 } else { 4 };
                for l in wrap(&n.4, width).into_iter().take(body_lines) {
                    lines.push(Line::from(l));
                }
            }
            if !compact && !n.7.is_empty() {
                let actions: Vec<String> = n.7.iter().map(|a| format!("[{}]", a.1)).collect();
                lines.push(Line::from(actions.join(" ")).fg(ACCENT));
            }
            lines.push(Line::from(""));
            ListItem::new(Text::from(lines))
        })
        .collect();
    let mut state = ListState::default();
    if app.tab == Tab::Notifications && !app.notifs.is_empty() {
        state.select(Some(app.sel("notifs")));
    }
    let list = List::new(items)
        .block(block(&title))
        .highlight_style(Style::default().bg(Color::Rgb(0x3A, 0x22, 0x4A)));
    frame.render_stateful_widget(list, area, &mut state);
}

// --- Páginas ----------------------------------------------------------------

fn draw_page(frame: &mut Frame, area: Rect, app: &App) {
    if !app.connected {
        let p = Paragraph::new(vec![
            Line::from(t("tui.daemon_off").to_string()).fg(ERROR).bold(),
            Line::from(t("tui.daemon_off_detail").to_string()),
        ])
        .block(block("kushare"))
        .wrap(Wrap { trim: false });
        frame.render_widget(p, area);
        return;
    }
    let needs_phone = !matches!(
        app.tab,
        Tab::Home | Tab::Devices | Tab::Clipboard | Tab::Qr | Tab::Plugins | Tab::Folders
    );
    if needs_phone && app.phone().is_none() {
        let p = Paragraph::new(vec![
            Line::from(t("gui.phone.none").to_string()).bold(),
            Line::from(t("gui.panel.disconnected_detail").to_string()).fg(DIM),
        ])
        .block(block(app.tab.label()));
        frame.render_widget(p, area);
        return;
    }
    match app.tab {
        Tab::Home => draw_home(frame, area, app),
        Tab::Phone => draw_phone(frame, area, app),
        Tab::Messages => draw_messages(frame, area, app),
        Tab::Calls => draw_calls(frame, area, app),
        Tab::Notifications => draw_notifications(frame, area, app, false),
        Tab::Clipboard => draw_clipboard(frame, area, app),
        Tab::Devices => draw_devices(frame, area, app),
        Tab::Send => draw_send(frame, area, app),
        Tab::Camera => draw_camera(frame, area, app),
        Tab::Qr => draw_qr(frame, area, app),
        Tab::Plugins => draw_plugins(frame, area, app),
        Tab::Folders => crate::folders::draw(frame, area, app),
        Tab::Files => crate::phone_files::draw(frame, area, app),
    }
}

fn draw_home(frame: &mut Frame, area: Rect, app: &App) {
    let mut lines = vec![
        Line::from("kushare").fg(ACCENT).bold(),
        Line::from(app.device_name.clone()).fg(DIM),
        Line::from(""),
    ];
    match app.phone() {
        Some(p) => {
            lines.push(Line::from(t("gui.home.connected").to_string()).bold());
            lines.push(Line::from(format!("{} · {}", p.1, via(&p.4))));
        }
        None => {
            lines.push(Line::from(t("gui.home.waiting").to_string()).bold());
            lines.push(Line::from(t("gui.home.waiting_detail").to_string()).fg(DIM));
        }
    }
    lines.push(Line::from(""));
    lines.push(
        Line::from(t("tui.keys_title").to_string())
            .fg(ACCENT)
            .bold(),
    );
    for help in [
        t("tui.keys_tabs"),
        t("tui.keys_move"),
        t("tui.keys_media"),
        t("tui.keys_find"),
        t("tui.keys_screens"),
        t("tui.keys_quit"),
    ] {
        lines.push(Line::from(help.to_string()));
    }
    let p = Paragraph::new(lines)
        .block(block(t("gui.nav.home")))
        .wrap(Wrap { trim: false });
    frame.render_widget(p, area);
}

fn draw_phone(frame: &mut Frame, area: Rect, app: &App) {
    let mut lines = status_lines(app);
    if let Some((media, progress)) = media_lines(app) {
        lines.push(Line::from(""));
        lines.extend(media);
        if let Some((_, label)) = progress {
            lines.push(Line::from(format!("  {label}")).fg(DIM));
        }
    }
    if let Some(st) = app.phone_state()
        && !st.5.is_empty()
    {
        {
            lines.push(Line::from(""));
            lines.push(
                Line::from(t("gui.phone.output").to_string())
                    .fg(ACCENT)
                    .bold(),
            );
            for (_, name, active) in &st.5 {
                lines.push(Line::from(format!(
                    "{} {name}",
                    if *active { "●" } else { "○" }
                )));
            }
        }
    }
    // Plugins del teléfono (p. ej. el IQOS).
    if let Some(phone) = app.phone() {
        let prefix = format!("{}/", phone.0);
        for p in app.plugins.iter().filter(|p| p.id.starts_with(&prefix)) {
            for card in &p.cards {
                lines.push(Line::from(""));
                lines.extend(card_lines(card, &mut Vec::new()));
            }
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(t("tui.keys_phone").to_string()).fg(DIM));
    let p = Paragraph::new(lines)
        .block(block(t("gui.nav.phone")))
        .wrap(Wrap { trim: false });
    frame.render_widget(p, area);
}

fn draw_messages(frame: &mut Frame, area: Rect, app: &App) {
    // Ancha: lista y conversación; estrecha: una u otra.
    let wide = area.width >= 90;
    let (list_area, conv_area) = match (wide, app.conversation.is_some()) {
        (true, _) => {
            let [l, c] =
                Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)])
                    .areas(area);
            (Some(l), Some(c))
        }
        (false, false) => (Some(area), None),
        (false, true) => (None, Some(area)),
    };
    if let Some(area) = list_area {
        let width = area.width.saturating_sub(4) as usize;
        let items: Vec<ListItem> = app
            .threads
            .iter()
            .map(|th| {
                let who = if th.2.is_empty() { &th.1 } else { &th.2 };
                let mut name = Line::from(vec![
                    Span::raw(cut(who, width.saturating_sub(14))),
                    Span::styled(format!("  {}", fmt_time(th.4)), Style::default().fg(DIM)),
                ]);
                if th.5 {
                    name = name.bold();
                }
                let snippet: String = th.3.replace('\n', " ");
                ListItem::new(vec![name, Line::from(cut(&snippet, width)).fg(DIM)])
            })
            .collect();
        let mut state = ListState::default();
        if app.conversation.is_none() && !app.threads.is_empty() {
            state.select(Some(app.sel("threads")));
        }
        let title = if app.loading && app.threads.is_empty() {
            t("gui.common.loading")
        } else {
            t("gui.nav.messages")
        };
        frame.render_stateful_widget(
            List::new(items)
                .block(block(title))
                .highlight_style(Style::default().bg(Color::Rgb(0x3A, 0x22, 0x4A))),
            area,
            &mut state,
        );
    }
    if let Some(area) = conv_area {
        let Some((id, messages)) = &app.conversation else {
            frame.render_widget(
                Paragraph::new(t("gui.sms.pick").to_string())
                    .fg(DIM)
                    .block(block("")),
                area,
            );
            return;
        };
        let th = app.threads.iter().find(|th| th.0 == *id);
        let title = th
            .map(|th| {
                if th.2.is_empty() {
                    th.1.clone()
                } else {
                    th.2.clone()
                }
            })
            .unwrap_or_default();
        let width = area.width.saturating_sub(4) as usize;
        let mut lines = Vec::new();
        for m in messages.iter().rev() {
            let (outgoing, text) = (m.4, &m.2);
            let meta = fmt_time(m.3);
            for l in wrap(text, width.saturating_sub(6)) {
                lines.push(if outgoing {
                    Line::from(l).fg(ACCENT).right_aligned()
                } else {
                    Line::from(l)
                });
            }
            lines.push(if outgoing {
                Line::from(meta).fg(DIM).right_aligned()
            } else {
                Line::from(meta).fg(DIM)
            });
            lines.push(Line::from(""));
        }
        // Lo más reciente abajo, a la vista.
        let inner_height = area.height.saturating_sub(2) as usize;
        let scroll = lines.len().saturating_sub(inner_height) as u16;
        frame.render_widget(
            Paragraph::new(lines)
                .block(block(&format!("{title} · w {}", t("tui.write"))))
                .scroll((scroll, 0)),
            area,
        );
    }
}

fn draw_calls(frame: &mut Frame, area: Rect, app: &App) {
    let width = area.width.saturating_sub(4) as usize;
    let items: Vec<ListItem> = app
        .calls
        .iter()
        .map(|c| {
            let (icon, color, kind) = match c.4.as_str() {
                "outgoing" => ("↗", ACCENT, t("gui.calls.kind_outgoing")),
                "missed" => ("↙", ERROR, t("gui.calls.kind_missed")),
                "rejected" => ("✕", ERROR, t("gui.calls.kind_rejected")),
                "blocked" => ("⊘", ERROR, t("gui.calls.kind_blocked")),
                "voicemail" => ("✉", Color::Cyan, t("gui.calls.kind_voicemail")),
                _ => ("↙", Color::Cyan, t("gui.calls.kind_incoming")),
            };
            let who = if c.1.is_empty() { &c.0 } else { &c.1 };
            let mut detail = format!("{kind} · {}", fmt_time(c.2));
            if c.3 > 0 {
                detail = format!("{detail} · {}:{:02}", c.3 / 60, c.3 % 60);
            }
            if !c.1.is_empty() {
                detail = format!("{} · {detail}", c.0);
            }
            ListItem::new(vec![
                Line::from(vec![
                    Span::styled(format!("{icon} "), Style::default().fg(color)),
                    Span::styled(cut(who, width), Style::default().bold()),
                ]),
                Line::from(format!("  {}", cut(&detail, width))).fg(DIM),
            ])
        })
        .collect();
    let mut state = ListState::default();
    if !app.calls.is_empty() {
        state.select(Some(app.sel("calls")));
    }
    let title = if app.in_call() {
        format!(
            "{} · {} {}",
            t("gui.calls.recent"),
            t("tui.keys_dtmf"),
            app.tones
        )
    } else {
        format!(
            "{} · Enter {} · d {}",
            t("gui.calls.recent"),
            t("gui.calls.call"),
            t("tui.dial")
        )
    };
    frame.render_stateful_widget(
        List::new(items)
            .block(block(&title))
            .highlight_style(Style::default().bg(Color::Rgb(0x3A, 0x22, 0x4A))),
        area,
        &mut state,
    );
}

fn draw_clipboard(frame: &mut Frame, area: Rect, app: &App) {
    let width = area.width.saturating_sub(4) as usize;
    let items: Vec<ListItem> = app
        .clipboard
        .iter()
        .map(|c| {
            ListItem::new(vec![
                Line::from(cut(&c.0.replace('\n', " "), width)),
                Line::from(format!("{} · {}", c.2, fmt_time(c.1))).fg(DIM),
            ])
        })
        .collect();
    let mut state = ListState::default();
    if !app.clipboard.is_empty() {
        state.select(Some(app.sel("clipboard")));
    }
    let title = format!("{} · Enter {}", t("gui.nav.clipboard"), t("tui.copy"));
    frame.render_stateful_widget(
        List::new(items)
            .block(block(&title))
            .highlight_style(Style::default().bg(Color::Rgb(0x3A, 0x22, 0x4A))),
        area,
        &mut state,
    );
}

fn draw_devices(frame: &mut Frame, area: Rect, app: &App) {
    // Arriba los dispositivos; abajo «Compartir internet» (más alto con el QR).
    // Una línea por dispositivo/entrada de la lista, más la del filtro.
    let extra = app.hotspot_items().len() as u16 + 1;
    let hotspot_h = if app.hotspot_qr.is_empty() {
        // Bordes + estado + nombre, clave, USB, hueco y las teclas (2 líneas).
        9 + extra
    } else {
        (app.hotspot_qr.len() as u16 + 2).max(10 + extra)
    };
    let [area, hotspot_area] =
        Layout::vertical([Constraint::Min(4), Constraint::Length(hotspot_h)]).areas(area);
    draw_hotspot(frame, hotspot_area, app);
    let items: Vec<ListItem> = app
        .peers
        .iter()
        .map(|p| {
            let state = if p.3 {
                Span::styled(
                    format!("● {} · {}", t("gui.panel.connected"), via(&p.4)),
                    Style::default().fg(ACCENT),
                )
            } else {
                Span::styled(format!("○ {}", t("tui.offline")), Style::default().fg(DIM))
            };
            ListItem::new(vec![
                Line::from(format!("{} [{}]", p.1, p.2)).bold(),
                Line::from(vec![Span::raw("  "), state]),
            ])
        })
        .collect();
    let mut state = ListState::default();
    if !app.peers.is_empty() {
        state.select(Some(app.sel("devices")));
    }
    let title = format!(
        "{} · s {} · e {} · v/V {} · o {} · p {}",
        t("gui.nav.devices"),
        t("tui.scan"),
        t("tui.send_to_pc"),
        t("tui.screen_of_pc"),
        t("tui.screen_next"),
        t("tui.profile")
    );
    frame.render_stateful_widget(
        List::new(items)
            .block(block(&title))
            .highlight_style(Style::default().bg(Color::Rgb(0x3A, 0x22, 0x4A))),
        area,
        &mut state,
    );
}

fn draw_send(frame: &mut Frame, area: Rect, app: &App) {
    let file = app
        .send_path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| t("tui.no_file").to_string());
    let lines = vec![
        Line::from(t("gui.home.send_detail").to_string()).fg(DIM),
        Line::from(""),
        Line::from(file).bold(),
        Line::from(""),
        Line::from(t("tui.keys_send").to_string()).fg(ACCENT),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .block(block(t("gui.nav.send")))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_camera(frame: &mut Frame, area: Rect, app: &App) {
    let [status, mic, list] = Layout::vertical([
        Constraint::Length(5),
        Constraint::Length(4),
        Constraint::Min(3),
    ])
    .areas(area);
    let (active, peer, _, device, fps, error) = &app.webcam;
    let line = if peer.is_empty() {
        t("gui.camera.off").to_string()
    } else if !error.is_empty() {
        tf("gui.camera.error", &[("error", error)])
    } else if *active {
        tf("gui.camera.on", &[("device", device), ("fps", fps)])
    } else {
        t("gui.camera.starting").to_string()
    };
    let style = if *active {
        Style::default().fg(ACCENT).bold()
    } else {
        Style::default()
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::styled(line, style),
            Line::from(format!(
                "{}: {}",
                t("gui.camera.backend"),
                match app.backend {
                    "v4l2" => t("gui.camera.backend_v4l2"),
                    "pipewire" => t("gui.camera.backend_pipewire"),
                    _ => t("gui.camera.backend_auto"),
                }
            )),
            Line::from(t("tui.keys_camera").to_string()).fg(DIM),
        ])
        .wrap(Wrap { trim: false })
        .block(block(t("gui.camera.webcam"))),
        status,
    );
    // Micrófono: estado y nivel.
    let (m_active, m_peer, codec, level, m_error, m_default) = &app.mic;
    let m_line = if m_peer.is_empty() {
        t("gui.camera.mic_off").to_string()
    } else if !m_error.is_empty() {
        tf("gui.camera.error", &[("error", m_error)])
    } else if *m_active {
        tf("gui.camera.mic_on", &[("codec", codec)])
    } else {
        t("gui.camera.mic_starting").to_string()
    };
    let bars = "█".repeat(((*level as f32 / 1000.0).sqrt() * 30.0) as usize);
    let default = if *m_default || app.mic_default {
        format!("[x] {}", t("gui.camera.mic_default"))
    } else {
        format!("[ ] {}", t("gui.camera.mic_default"))
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::styled(
                m_line,
                if *m_active {
                    Style::default().fg(ACCENT).bold()
                } else {
                    Style::default()
                },
            ),
            Line::from(vec![
                Span::styled(bars, Style::default().fg(ACCENT)),
                Span::raw("  "),
                Span::raw(default),
            ]),
        ])
        .block(block(t("tui.mic"))),
        mic,
    );
    let items: Vec<ListItem> = app
        .cameras
        .iter()
        .map(|(id, label, _)| ListItem::new(Line::from(format!("{id:>3}  {label}"))))
        .collect();
    let mut state = ListState::default();
    if !app.cameras.is_empty() {
        state.select(Some(app.sel("cameras")));
    }
    frame.render_stateful_widget(
        List::new(items)
            .block(block(t("tui.cameras")))
            .highlight_style(Style::default().bg(Color::Rgb(0x3A, 0x22, 0x4A))),
        list,
        &mut state,
    );
}

fn draw_qr(frame: &mut Frame, area: Rect, app: &App) {
    let width = area.width.saturating_sub(4) as usize;
    let items: Vec<ListItem> = app
        .qr
        .iter()
        .map(|(text, format, date, kind, _)| {
            let label = match kind.as_str() {
                "url" => t("gui.camera.kind_url"),
                "wifi" => t("gui.camera.kind_wifi"),
                "phone" => t("gui.camera.kind_phone"),
                "email" => t("gui.camera.kind_email"),
                "contact" => t("gui.camera.kind_contact"),
                _ => t("gui.camera.kind_text"),
            };
            ListItem::new(vec![
                Line::from(format!("{label} · {} · {format}", fmt_time(*date))).fg(DIM),
                Line::from(cut(&text.replace('\n', " "), width)).bold(),
            ])
        })
        .collect();
    let mut state = ListState::default();
    if !app.qr.is_empty() {
        state.select(Some(app.sel("qr")));
    }
    let title = format!("{} · {}", t("gui.camera.qr_title"), t("tui.keys_qr"));
    frame.render_stateful_widget(
        List::new(items)
            .block(block(&title))
            .highlight_style(Style::default().bg(Color::Rgb(0x3A, 0x22, 0x4A))),
        area,
        &mut state,
    );
    if app.qr.is_empty() {
        let inner = Rect {
            x: area.x + 2,
            y: area.y + 1,
            width: area.width.saturating_sub(4),
            height: 2,
        };
        frame.render_widget(
            Paragraph::new(t("gui.camera.qr_empty").to_string())
                .fg(DIM)
                .wrap(Wrap { trim: false }),
            inner,
        );
    }
}

/// Líneas de una tarjeta de plugin; las etiquetas de sus botones van a
/// `buttons`.
fn card_lines(card: &kushare_plugin::Card, buttons: &mut Vec<String>) -> Vec<Line<'static>> {
    use kushare_plugin::Widget;
    let mut lines = Vec::new();
    let mut title = card.title.clone();
    if !card.subtitle.is_empty() {
        title.push_str(&format!(" · {}", card.subtitle));
    }
    let style = if card.available {
        Style::default()
    } else {
        Style::default().fg(DIM)
    };
    lines.push(Line::from(format!("  ▸ {title}")).style(style.bold()));
    for w in &card.widgets {
        match w {
            Widget::Value { label, text } => {
                lines.push(Line::from(format!("      {label}: {text}")).style(style))
            }
            Widget::Gauge {
                label,
                percent,
                text,
            } => {
                let filled = usize::from(*percent) / 10;
                let extra = if text.is_empty() {
                    String::new()
                } else {
                    format!(" · {text}")
                };
                lines.push(
                    Line::from(format!(
                        "      {label}: {}{} {percent} %{extra}",
                        "█".repeat(filled),
                        "░".repeat(10 - filled)
                    ))
                    .style(style),
                );
            }
            Widget::Status { label, ok, text } => lines.push(
                Line::from(format!(
                    "      {label}: {} {text}",
                    if *ok { "✓" } else { "✗" }
                ))
                .style(style),
            ),
            Widget::Button { label, .. } => buttons.push(label.clone()),
            Widget::Unknown => {}
        }
    }
    lines
}

fn draw_plugins(frame: &mut Frame, area: Rect, app: &App) {
    let mut items: Vec<ListItem> = Vec::new();
    for p in app.local_plugins() {
        let state = match (p.enabled, p.running) {
            (false, _) => t("gui.plugins.disabled").to_string(),
            (true, true) => t("gui.plugins.running").to_string(),
            (true, false) if !p.error.is_empty() => {
                tf("gui.plugins.stopped", &[("error", &p.error)])
            }
            (true, false) => t("gui.plugins.starting").to_string(),
        };
        let mark = if p.enabled { "●" } else { "○" };
        let mut lines = vec![Line::from(vec![
            Span::raw(format!("{mark} ")).fg(ACCENT),
            Span::raw(p.name.clone()).bold(),
            Span::raw(format!(" · {state}")).fg(DIM),
        ])];
        let mut buttons = Vec::new();
        for card in &p.cards {
            lines.extend(card_lines(card, &mut buttons));
        }
        items.push(ListItem::new(lines));
        for label in buttons {
            items.push(ListItem::new(
                Line::from(format!("      [ {label} ]")).fg(ACCENT),
            ));
        }
    }
    let mut state = ListState::default();
    if !items.is_empty() {
        state.select(Some(app.sel("plugins")));
    }
    let title = format!("{} · {}", t("gui.nav.plugins"), t("tui.keys_plugins"));
    frame.render_stateful_widget(
        List::new(items)
            .block(block(&title))
            .highlight_style(Style::default().bg(Color::Rgb(0x3A, 0x22, 0x4A))),
        area,
        &mut state,
    );
}

// --- Pie: entrada de texto, aviso o ayuda --------------------------------------

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let line = if let Some(input) = &app.input {
        let label = match &input.kind {
            InputKind::Sms => t("tui.input_sms"),
            InputKind::Dial => t("tui.input_dial"),
            InputKind::Reply(..) => t("tui.input_reply"),
            InputKind::SendPath | InputKind::SendPathPc(..) => t("tui.input_path"),
            InputKind::SharePath(_) => t("tui.input_folder"),
            InputKind::PhoneUpload => t("tui.input_path"),
            InputKind::PhoneMkdir => t("gui.files.folder_name"),
            InputKind::NewSync(..) => t("tui.input_sync"),
            InputKind::HotspotSsid => t("gui.hotspot.ssid"),
            InputKind::HotspotPassword => t("gui.hotspot.password"),
            InputKind::HotspotBlock => t("tui.hotspot_block"),
            InputKind::HotspotAllow => t("tui.hotspot_allow"),
            InputKind::HotspotUnlist => t("tui.hotspot_unlist"),
        };
        Line::from(vec![
            Span::styled(
                format!(" {label}: "),
                Style::default().fg(Color::Black).bg(ACCENT),
            ),
            Span::raw(format!(" {}", input.text)),
            Span::styled("▏", Style::default().add_modifier(Modifier::SLOW_BLINK)),
        ])
    } else if let Some((toast, _)) = &app.toast {
        Line::from(format!(" {toast}")).fg(ACCENT).bold()
    } else {
        let tab_keys = match app.tab {
            Tab::Notifications => t("tui.keys_notifs"),
            Tab::Messages => t("tui.keys_messages"),
            _ => "",
        };
        Line::from(format!(" {}  {tab_keys}", t("tui.keys_short"))).fg(DIM)
    };
    frame.render_widget(Paragraph::new(line), area);
}

// --- Utilidades ---------------------------------------------------------------

/// Recorta a `width` caracteres con «…».
fn cut(s: &str, width: usize) -> String {
    if s.chars().count() <= width {
        return s.to_string();
    }
    let mut out: String = s.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Parte un texto en líneas de como mucho `width` caracteres (por palabras).
fn wrap(s: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut lines = Vec::new();
    for para in s.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

/// Fecha local corta: «14:05» hoy, «12 nov 14:05» otro día.
pub fn fmt_time(ms: i64) -> String {
    fn local(secs: i64) -> libc::tm {
        let t = secs as libc::time_t;
        // SAFETY: `localtime_r` solo escribe en `tm`, que vive en esta pila.
        unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&t, &mut tm);
            tm
        }
    }
    if ms <= 0 {
        return String::new();
    }
    let tm = local(ms / 1000);
    let now = local(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64),
    );
    if tm.tm_year == now.tm_year && tm.tm_yday == now.tm_yday {
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    } else {
        const MONTHS: [&str; 12] = [
            "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic",
        ];
        format!(
            "{} {} {:02}:{:02}",
            tm.tm_mday,
            MONTHS[tm.tm_mon.clamp(0, 11) as usize],
            tm.tm_hour,
            tm.tm_min
        )
    }
}

/// Línea del internet por cable USB.
fn usb_line(app: &App) -> Line<'static> {
    let (on, busy, rx, tx, error) = &app.usb;
    let state = if *on {
        tf(
            "gui.hotspot.usb_on",
            &[
                ("down", &format!("{} KiB", rx / 1024)),
                ("up", &format!("{} KiB", tx / 1024)),
            ],
        )
    } else if *busy {
        t("gui.hotspot.usb_wait").to_string()
    } else if !error.is_empty() {
        error.clone()
    } else {
        "—".to_string()
    };
    Line::from(format!("{}: {state}", t("gui.hotspot.usb_title")))
}

/// «Compartir internet»: estado, nombre y clave, teclas y el QR si está
/// encendida.
/// Filtro y lista numerada: conectados y, después, los de la lista del
/// filtro que no están conectados.
fn hotspot_list_lines(app: &App) -> Vec<Line<'static>> {
    let mode = app.hotspot_acl.0.as_str();
    let filter = match mode {
        "deny" => t("gui.hotspot.filter_deny"),
        "allow" => t("gui.hotspot.filter_allow"),
        _ => t("gui.hotspot.filter_off"),
    };
    let mut lines =
        vec![Line::from(format!("{}: {filter}", t("gui.hotspot.filter_title"))).fg(DIM)];
    for (i, (mac, label)) in app.hotspot_items().into_iter().enumerate() {
        let client = app.hotspot_clients.iter().find(|c| c.0 == mac);
        let name = if label.is_empty() {
            t("gui.hotspot.unnamed").to_string()
        } else {
            label
        };
        let mut parts = vec![format!("{}. {name}", i + 1)];
        match client {
            Some((_, ip, _, vendor, random, signal, _, list, is_kushare)) => {
                if *is_kushare {
                    parts[0].push_str(" (kushare)");
                }
                if !ip.is_empty() {
                    parts.push(ip.clone());
                }
                parts.push(if *random {
                    format!("{mac} ({})", t("gui.hotspot.private_mac"))
                } else if vendor.is_empty() {
                    mac.clone()
                } else {
                    format!("{mac} ({vendor})")
                });
                if *signal != 0 {
                    parts.push(format!("{signal} dBm"));
                }
                match list.as_str() {
                    "deny" => parts.push(format!("[{}]", t("gui.hotspot.blocked"))),
                    "allow" => parts.push(format!("[{}]", t("gui.hotspot.allowed"))),
                    _ => {}
                }
            }
            None => {
                parts.push(mac.clone());
                parts.push(format!("[{}]", t("tui.hotspot_offline")));
            }
        }
        let line = Line::from(parts.join(" · "));
        lines.push(if client.is_some() { line } else { line.fg(DIM) });
    }
    lines
}

fn draw_hotspot(frame: &mut Frame, area: Rect, app: &App) {
    let (active, starting, ssid, password, band, clients, error, alternative, switched) =
        &app.hotspot;
    let status = if *active {
        Span::styled(
            format!(
                "● {}",
                tf(
                    "gui.hotspot.on",
                    &[("band", band), ("clients", &clients.to_string())]
                )
            ),
            Style::default().fg(ACCENT),
        )
    } else if *starting {
        Span::styled(
            format!("◌ {}", t("gui.hotspot.starting")),
            Style::default().fg(ACCENT),
        )
    } else if !error.is_empty() {
        Span::styled(format!("○ {error}"), Style::default().fg(Color::Red))
    } else {
        Span::styled(
            format!("○ {}", t("gui.hotspot.detail")),
            Style::default().fg(DIM),
        )
    };
    let mut lines = vec![Line::from(status)];
    if *active && !switched.is_empty() {
        lines.push(Line::from(tf("gui.hotspot.switched", &[("antenna", switched)])).fg(DIM));
    }
    if !*active && !*starting && !alternative.is_empty() {
        lines.push(
            Line::from(format!(
                "A: {}",
                tf("gui.hotspot.switch", &[("alternative", alternative)])
            ))
            .fg(ACCENT),
        );
    }
    lines.extend(hotspot_list_lines(app));
    lines.extend([
        Line::from(format!("{}: {ssid}", t("gui.hotspot.ssid"))),
        Line::from(format!("{}: {password}", t("gui.hotspot.password"))),
        usb_line(app),
        Line::from(""),
        Line::from(t("tui.keys_hotspot").to_string()).fg(DIM),
    ]);
    let block = block(t("gui.hotspot.section"));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if app.hotspot_qr.is_empty() {
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
        return;
    }
    // El QR, en negro sobre blanco (la cámara no lee uno invertido).
    let qr_w = app.hotspot_qr[0].chars().count() as u16;
    let [text_area, qr_area] =
        Layout::horizontal([Constraint::Min(20), Constraint::Length(qr_w)]).areas(inner);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), text_area);
    let qr: Vec<Line> = app
        .hotspot_qr
        .iter()
        .map(|l| Line::from(l.as_str()).style(Style::default().fg(Color::Black).bg(Color::White)))
        .collect();
    frame.render_widget(Paragraph::new(qr), qr_area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_and_cut_respect_width() {
        assert_eq!(cut("abcdef", 4), "abc…");
        assert_eq!(cut("abc", 4), "abc");
        assert_eq!(
            wrap("uno dos tres cuatro", 9),
            vec!["uno dos", "tres", "cuatro"]
        );
    }
}
