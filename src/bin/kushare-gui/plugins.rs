//! Página *Plugins*: las tarjetas que mandan los plugins del PC, instalados
//! aparte, dibujadas a partir de sus widgets declarativos, y un interruptor
//! para activar o desactivar cada uno. La página solo sale en el menú si hay
//! alguno instalado. Los plugins de un teléfono (p. ej. el IQOS) se dibujan
//! en su página *Teléfono* ([`App::phone_plugins`]).

use super::*;
use iced::widget::column;
use kushare_plugin::{Card, PluginInfo, Widget};

#[derive(Debug, Clone, Default)]
pub struct PluginsState {
    pub list: Vec<PluginInfo>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Load,
    Loaded(Vec<PluginInfo>),
    Toggle(String, bool),
    Action(String, String, String),
}

/// Una cifra corta («54», «4,12 V») va en grande, en su propia baldosa.
fn is_figure(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_digit()) && value.chars().count() <= 9
}

/// Diámetro de los anillos de porcentaje.
const RING: f32 = 132.0;

/// Anillo de 0 a 100 con `inside` en el centro.
fn ring<'a>(
    percent: u8,
    color: Color,
    track: Color,
    inside: Element<'a, Message>,
) -> Element<'a, Message> {
    let hex = |c: Color| {
        let [r, g, b, _] = c.into_rgba8();
        format!("#{r:02x}{g:02x}{b:02x}")
    };
    // El arco empieza arriba: un trazo tan largo como el porcentaje.
    let arc = if percent == 0 {
        String::new()
    } else {
        format!(
            r#"<circle cx="50" cy="50" r="44" fill="none" stroke="{}" stroke-width="9" stroke-linecap="round" stroke-dasharray="{:.2} 400" transform="rotate(-90 50 50)"/>"#,
            hex(color),
            f32::from(percent.min(100)) / 100.0 * std::f32::consts::TAU * 44.0,
        )
    };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><circle cx="50" cy="50" r="44" fill="none" stroke="{}" stroke-width="9"/>{arc}</svg>"#,
        hex(track),
    );
    container(iced::widget::stack![
        iced::widget::svg(iced::widget::svg::Handle::from_memory(svg.into_bytes()))
            .width(Length::Fixed(RING))
            .height(Length::Fixed(RING)),
        iced::widget::center(inside),
    ])
    .width(Length::Fixed(RING))
    .height(Length::Fixed(RING))
    .into()
}

impl App {
    pub(crate) fn plugins_update(&mut self, msg: Msg) -> Task<Message> {
        match msg {
            Msg::Load => {
                let Some(d) = self.daemon.clone() else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        d.plugins()
                            .await
                            .ok()
                            .and_then(|json| serde_json::from_str(&json).ok())
                            .unwrap_or_default()
                    },
                    |list| Message::Plugins(Msg::Loaded(list)),
                )
            }
            Msg::Loaded(list) => {
                self.plugins.list = list;
                Task::none()
            }
            Msg::Toggle(id, on) => {
                if let Some(p) = self.plugins.list.iter_mut().find(|p| p.id == id) {
                    p.enabled = on;
                }
                self.call(String::new(), move |d| async move {
                    d.plugin_set_enabled(&id, on).await
                })
                .chain(Task::done(Message::Plugins(Msg::Load)))
            }
            Msg::Action(id, card, action) => self.call(String::new(), move |d| async move {
                d.plugin_action(&id, &card, &action).await
            }),
        }
    }

    /// Plugins de este PC (los de los teléfonos tienen `device`).
    pub(crate) fn local_plugins(&self) -> impl Iterator<Item = &PluginInfo> {
        self.plugins.list.iter().filter(|p| p.device.is_empty())
    }

    /// Tarjetas de los plugins del teléfono `peer`, para su página.
    pub(crate) fn phone_plugins<'a>(&'a self, c: Colors, peer: &str) -> Vec<Element<'a, Message>> {
        let prefix = format!("{peer}/");
        self.plugins
            .list
            .iter()
            .filter(|p| p.id.starts_with(&prefix))
            .flat_map(|p| {
                p.cards
                    .iter()
                    .map(move |card| self.plugin_card(c, &p.id, card))
            })
            .collect()
    }

    pub(crate) fn plugins_view(&self, c: Colors) -> Element<'_, Message> {
        let mut col =
            column![self.title(c, t("gui.nav.plugins"), t("gui.plugins.subtitle").into())]
                .spacing(14);
        if self.local_plugins().next().is_none() {
            col = col.push(text(t("gui.plugins.empty")).color(c.on_surface_variant));
        }
        for p in self.local_plugins() {
            let state = match (p.enabled, p.running) {
                (false, _) => t("gui.plugins.disabled").to_string(),
                (true, true) => t("gui.plugins.running").to_string(),
                (true, false) if !p.error.is_empty() => {
                    tf("gui.plugins.stopped", &[("error", &p.error)])
                }
                (true, false) => t("gui.plugins.starting").to_string(),
            };
            let id = p.id.clone();
            col = col.push(
                container(
                    row![
                        column![
                            text(p.name.clone()).size(18).font(BOLD),
                            text(if p.description.is_empty() {
                                state
                            } else {
                                format!("{} · {state}", p.description)
                            })
                            .size(13)
                            .color(c.on_surface_variant),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        toggler(p.enabled)
                            .on_toggle(move |on| Message::Plugins(Msg::Toggle(id.clone(), on)))
                            .size(26)
                            .style(style::toggler(c)),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding(Padding::from([4, 4])),
            );
            for card in &p.cards {
                col = col.push(self.plugin_card(c, &p.id, card));
            }
        }
        col.into()
    }

    fn plugin_card<'a>(&self, c: Colors, plugin: &str, card: &'a Card) -> Element<'a, Message> {
        let fg = if card.available {
            c.on_surface
        } else {
            c.on_surface_variant
        };
        let icon = match card.icon.as_str() {
            "battery" => Icon::Battery,
            "bluetooth" => Icon::Bluetooth,
            "phone" => Icon::Phone,
            "camera" => Icon::Camera,
            _ => Icon::Apps,
        };
        let mut header =
            column![text(card.title.as_str()).size(20).font(BOLD).color(fg)].spacing(2);
        if !card.subtitle.is_empty() {
            header = header.push(
                text(card.subtitle.as_str())
                    .size(13)
                    .color(c.on_surface_variant),
            );
        }
        let mut body = column![
            row![
                shape_icon(
                    icon,
                    Blob::Cookie9,
                    if card.available {
                        c.primary
                    } else {
                        c.secondary_container
                    },
                    if card.available {
                        c.on_primary
                    } else {
                        c.on_secondary_container
                    },
                    52.0,
                    0.0
                ),
                header.width(Length::Fill),
            ]
            .spacing(16)
            .align_y(Alignment::Center)
        ]
        .spacing(16);
        // Cada tipo de widget va en su grupo: anillos y cifras, líneas
        // (los demás valores), estados y botones.
        let mut rings = row![].spacing(28).align_y(Alignment::Center);
        let mut lines = column![].spacing(8);
        let mut chips = row![].spacing(8);
        let (mut has_rings, mut has_lines, mut has_chips) = (false, false, false);
        let mut tile_count = 0usize;
        let mut buttons = row![].spacing(8);
        let mut has_buttons = false;
        for w in &card.widgets {
            match w {
                Widget::Value { label, text: value } if is_figure(value) => {
                    has_rings = true;
                    let (bg, fg) = if !card.available {
                        (c.container_highest, c.on_surface_variant)
                    } else if tile_count.is_multiple_of(2) {
                        (c.primary_container, c.on_primary_container)
                    } else {
                        (c.tertiary_container, c.on_tertiary_container)
                    };
                    tile_count += 1;
                    rings = rings.push(
                        container(
                            column![
                                text(value.as_str()).size(24).font(BOLD).color(fg),
                                text(label.as_str()).size(12).color(fg),
                            ]
                            .spacing(2),
                        )
                        .padding(Padding::from([12, 20]))
                        .style(style::card(bg, fg, Shape::Wide)),
                    );
                }
                Widget::Value { label, text: value } => {
                    has_lines = true;
                    lines = lines.push(
                        row![
                            text(label.as_str())
                                .size(14)
                                .color(c.on_surface_variant)
                                .width(Length::FillPortion(2)),
                            text(value.as_str())
                                .size(14)
                                .font(SEMIBOLD)
                                .width(Length::FillPortion(3)),
                        ]
                        .spacing(12),
                    );
                }
                Widget::Gauge {
                    label,
                    percent,
                    text: extra,
                } => {
                    has_rings = true;
                    let color = if !card.available {
                        c.outline
                    } else if *percent <= 20 {
                        c.error
                    } else {
                        c.primary
                    };
                    let mut inside =
                        column![text(format!("{percent} %")).size(26).font(BOLD).color(fg)]
                            .align_x(Alignment::Center);
                    if !extra.is_empty() {
                        inside =
                            inside.push(text(extra.as_str()).size(12).color(c.on_surface_variant));
                    }
                    rings = rings.push(
                        column![
                            ring(*percent, color, c.container_highest, inside.into()),
                            text(label.as_str())
                                .size(14)
                                .font(SEMIBOLD)
                                .color(c.on_surface_variant),
                        ]
                        .spacing(8)
                        .align_x(Alignment::Center),
                    );
                }
                Widget::Status {
                    label,
                    ok,
                    text: extra,
                } => {
                    has_chips = true;
                    let (icon, bg, fg) = if *ok {
                        (Icon::Check, c.secondary_container, c.on_secondary_container)
                    } else {
                        (Icon::Close, c.container_highest, c.on_surface_variant)
                    };
                    let label = if extra.is_empty() {
                        label.clone()
                    } else {
                        format!("{label}: {extra}")
                    };
                    chips = chips.push(
                        container(
                            row![icon.view(16.0, fg), text(label).size(13).color(fg)]
                                .spacing(6)
                                .align_y(Alignment::Center),
                        )
                        .padding(Padding::from([6, 12]))
                        .style(style::card(bg, fg, Shape::Wide)),
                    );
                }
                Widget::Button { id, label } => {
                    has_buttons = true;
                    let msg = Message::Plugins(Msg::Action(
                        plugin.to_string(),
                        card.id.clone(),
                        id.clone(),
                    ));
                    buttons = buttons.push(
                        button(text(label.as_str()).size(13).font(SEMIBOLD))
                            .padding(Padding::from([8, 16]))
                            .style(style::button(c, ButtonKind::Tonal))
                            .on_press(msg),
                    );
                }
                Widget::Unknown => {}
            }
        }
        if has_rings {
            body = body.push(rings.wrap().vertical_spacing(14));
        }
        if has_lines {
            body = body.push(lines);
        }
        if has_chips {
            body = body.push(chips.wrap().vertical_spacing(8));
        }
        if has_buttons {
            body = body.push(buttons.wrap().vertical_spacing(6));
        }
        container(body)
            .padding(20)
            .width(Length::Fill)
            .style(style::card(c.container_high, c.on_surface, Shape::Wide))
            .into()
    }
}
