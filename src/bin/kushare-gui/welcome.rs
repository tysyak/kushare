//! Selectores de tema (apariencia, estilo, acento), compartidos por Ajustes
//! y por la bienvenida de la primera vez, que pregunta el tema con vista
//! previa al momento y luego recuerda dónde cambiarlo.

use super::*;
use iced::widget::column;

impl App {
    /// Sistema / Claro / Oscuro / OLED.
    pub(crate) fn theme_mode_picker(&self, c: Colors) -> Element<'_, Message> {
        row(ThemeMode::ALL.iter().enumerate().map(|(i, mode)| {
            let icon = match mode {
                ThemeMode::System => Icon::ThemeSystem,
                ThemeMode::Light => Icon::ThemeLight,
                ThemeMode::Dark => Icon::ThemeDark,
                ThemeMode::Oled => Icon::ThemeOled,
            };
            let selected = self.config.theme == *mode;
            button(
                column![
                    icon.view(22.0, if selected { c.on_primary } else { c.on_surface }),
                    text(mode.label()).size(13).font(SEMIBOLD)
                ]
                .align_x(Alignment::Center)
                .width(Length::Fill)
                .spacing(4),
            )
            .padding(Padding::from([12, 0]))
            .width(Length::Fill)
            .style(style::button(
                c,
                ButtonKind::Segment {
                    selected,
                    first: i == 0,
                    last: i == ThemeMode::ALL.len() - 1,
                },
            ))
            .on_press(Message::SetTheme(*mode))
            .into()
        }))
        .spacing(3)
        .into()
    }

    /// Tarjetas de estilo, cada una con una muestra de su aspecto (con la
    /// apariencia y el acento actuales).
    pub(crate) fn design_picker(&self, c: Colors) -> Element<'_, Message> {
        let appearance = self.appearance();
        let accent = self.accent();
        let card = |design: Design| -> Element<'_, Message> {
            let selected = self.config.design == design;
            let s = style::colors(design, appearance, accent);
            let (card_r, button_r) = style::sample_radii(design);
            // Muestra: ventana con una tarjeta y un botón del estilo.
            let sample = container(
                column![
                    container(space())
                        .width(Length::Fill)
                        .height(Length::Fixed(18.0))
                        .style(move |_: &Theme| container::Style {
                            background: Some(s.container.into()),
                            border: iced::Border {
                                color: if design == Design::Expressive {
                                    Color::TRANSPARENT
                                } else {
                                    style::mix(s.container, s.on_surface, 0.12)
                                },
                                width: 1.0,
                                radius: card_r.into(),
                            },
                            ..Default::default()
                        }),
                    row![
                        space().width(Length::Fill),
                        container(space())
                            .width(Length::Fixed(34.0))
                            .height(Length::Fixed(12.0))
                            .style(move |_: &Theme| container::Style {
                                background: Some(s.primary.into()),
                                border: iced::Border {
                                    radius: button_r.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }),
                    ],
                ]
                .spacing(6),
            )
            .padding(8)
            .width(Length::Fill)
            .style(move |_: &Theme| container::Style {
                background: Some(s.surface.into()),
                border: iced::Border {
                    color: style::mix(s.surface, s.on_surface, 0.15),
                    width: 1.0,
                    radius: card_r.into(),
                },
                ..Default::default()
            });
            let (bg, fg) = if selected {
                (c.primary_container, c.on_primary_container)
            } else {
                (c.container_highest, c.on_surface)
            };
            button(
                column![
                    sample,
                    text(design.label()).size(14).font(BOLD),
                    // Dos líneas siempre: tarjetas de la misma altura.
                    container(text(design.detail()).size(12).color(fg)).height(Length::Fixed(32.0)),
                ]
                .spacing(6),
            )
            .padding(10)
            .width(Length::Fill)
            .style(move |theme: &Theme, status| {
                let mut st = style::button(
                    c,
                    ButtonKind::Card {
                        bg,
                        fg,
                        shape: Shape::List,
                    },
                )(theme, status);
                if selected {
                    st.border.color = c.primary;
                    st.border.width = 2.0;
                }
                st
            })
            .on_press(Message::SetDesign(design))
            .into()
        };
        if self.layout().compact {
            column![
                row![card(Design::ALL[0]), card(Design::ALL[1])].spacing(8),
                row![card(Design::ALL[2]), card(Design::ALL[3])].spacing(8),
            ]
            .spacing(8)
            .into()
        } else {
            row(Design::ALL.iter().map(|d| card(*d))).spacing(8).into()
        }
    }

    /// Nativo del estilo / violeta de kushare / del escritorio.
    pub(crate) fn accent_picker(&self, c: Colors) -> Element<'_, Message> {
        let appearance = self.appearance();
        let segments = row(Accent::ALL.iter().enumerate().map(|(i, accent)| {
            let selected = self.config.accent == *accent;
            // Punto con el color que tendrá ese acento.
            let dot = style::colors(
                self.config.design,
                appearance,
                accent_color(*accent, self.system_accent),
            )
            .primary;
            button(
                row![
                    container(space())
                        .width(Length::Fixed(14.0))
                        .height(Length::Fixed(14.0))
                        .style(move |_: &Theme| container::Style {
                            background: Some(dot.into()),
                            border: iced::Border {
                                color: Color::WHITE,
                                width: 1.5,
                                radius: 7.0.into(),
                            },
                            ..Default::default()
                        }),
                    text(accent.label()).size(13).font(SEMIBOLD),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([10, 0]))
            .width(Length::Fill)
            .style(style::button(
                c,
                ButtonKind::Segment {
                    selected,
                    first: i == 0,
                    last: i == Accent::ALL.len() - 1,
                },
            ))
            .on_press(Message::SetAccent(*accent))
            .into()
        }))
        .spacing(3);
        let mut col = column![
            container(segments)
                .width(Length::Fill)
                .align_x(Alignment::Center)
        ]
        .spacing(6);
        if self.config.accent == Accent::System && self.system_accent.is_none() {
            col = col.push(
                text(t("gui.accent.system_unavailable"))
                    .size(12)
                    .color(c.on_surface_variant),
            );
        }
        col.into()
    }

    /// Bienvenida de la primera vez (encima de todo).
    pub(crate) fn welcome_view(&self, c: Colors, step: Welcome) -> Element<'_, Message> {
        let section = |title: &'static str| text(title).size(15).font(SEMIBOLD);
        let content: Element<'_, Message> = match step {
            Welcome::Choose => column![
                row![
                    shape_icon(
                        Icon::Palette,
                        Blob::Flower,
                        c.primary_container,
                        c.on_primary_container,
                        56.0,
                        0.0,
                    ),
                    column![
                        text(t("gui.welcome.title"))
                            .size(style::display(24.0))
                            .font(style::heavy()),
                        text(t("gui.welcome.subtitle"))
                            .size(13)
                            .color(c.on_surface_variant),
                    ]
                    .spacing(2),
                ]
                .spacing(14)
                .align_y(Alignment::Center),
                section(t("gui.settings.design")),
                self.design_picker(c),
                section(t("gui.welcome.mode")),
                self.theme_mode_picker(c),
                section(t("gui.settings.accent")),
                self.accent_picker(c),
                row![
                    space().width(Length::Fill),
                    button(labeled(Icon::Check, t("gui.welcome.done"), c.on_primary))
                        .padding(Padding::from([12, 28]))
                        .style(style::button(c, ButtonKind::Filled))
                        .on_press(Message::WelcomeChosen),
                ],
            ]
            .spacing(12)
            .into(),
            Welcome::Reminder => column![
                shape_icon(
                    Icon::Settings,
                    Blob::Cookie9,
                    c.primary,
                    c.on_primary,
                    64.0,
                    0.0,
                ),
                text(t("gui.welcome.reminder_title"))
                    .size(style::display(22.0))
                    .font(style::heavy()),
                // «En el menú: ⚙ Ajustes → Tema», con el mismo icono que el menú.
                container(
                    row![
                        text(t("gui.welcome.reminder_where"))
                            .size(14)
                            .color(c.on_surface_variant),
                        Icon::Settings.view(20.0, c.primary),
                        text(t("gui.nav.settings")).size(14).font(BOLD),
                        text("→").size(14).color(c.on_surface_variant),
                        text(t("gui.settings.theme")).size(14).font(BOLD),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .padding(Padding::from([10, 16]))
                .style(style::card(c.container_highest, c.on_surface, Shape::List)),
                text(t("gui.welcome.reminder_detail"))
                    .size(13)
                    .color(c.on_surface_variant),
                row![
                    space().width(Length::Fill),
                    button(text(t("gui.welcome.got_it")).font(SEMIBOLD))
                        .padding(Padding::from([10, 26]))
                        .style(style::button(c, ButtonKind::Filled))
                        .on_press(Message::WelcomeDismiss),
                ],
            ]
            .spacing(14)
            .align_x(Alignment::Center)
            .into(),
        };
        let (width, veil): (f32, f32) = match step {
            // Velo ligero: la vista previa se ve detrás.
            Welcome::Choose => (760.0, 0.30),
            Welcome::Reminder => (480.0, 0.45),
        };
        // Ancho fijo (lo que quepa): dentro de un desplazable, «llenar»
        // pegaría la tarjeta a la izquierda.
        let width = width.min(self.win.width - 32.0).max(320.0);
        opaque(
            container(center(
                scrollable(
                    container(content)
                        .padding(28)
                        .width(Length::Fixed(width))
                        .style(style::card(c.container_high, c.on_surface, Shape::Dialog)),
                )
                .width(Length::Shrink)
                .height(Length::Shrink)
                .direction(iced::widget::scrollable::Direction::Vertical(
                    iced::widget::scrollable::Scrollbar::hidden(),
                )),
            ))
            .padding(16)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_: &Theme| style::scrim_with(veil)),
        )
    }
}
