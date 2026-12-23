//! Desktop's title bar on Windows and Linux (`app/src/ui/window/title-bar.tsx`): the app icon,
//! the in-window menu bar (`app-menu-bar.tsx`) and the window controls. macOS keeps the system
//! title bar.

use super::app_menu::MenuSection;
use super::*;
use crate::controls::metrics;

/// Whether the window draws its own title bar.
pub(super) const TITLE_BAR: bool = !cfg!(target_os = "macos");
/// `--win32-title-bar-height`.
pub(super) const TITLE_BAR_HEIGHT: f32 = 28.;
/// The app icon's box: the 16px mark with `var(--spacing)` on each side.
const ICON_WIDTH: f32 = 32.;
/// `padding: 0 var(--spacing)` on each menu bar button.
const BUTTON_PADDING: f32 = 8.;

/// How far below the window's top the toolbar starts.
pub(super) fn chrome_top() -> f32 {
    if TITLE_BAR { TITLE_BAR_HEIGHT } else { 0. }
}

impl Shell {
    /// Where each menu bar button starts, for anchoring its pane under it. The buttons are
    /// measured with the same font they are drawn with, so this matches the rendered bar.
    pub(super) fn menu_bar_layout(&self, window: &Window) -> Vec<(MenuSection, f32, f32)> {
        let font = window.text_style().font();
        let mut left = ICON_WIDTH;
        self.menu_sections()
            .into_iter()
            .map(|section| {
                let label = section.label();
                let run = gpui::TextRun {
                    len: label.len(),
                    font: font.clone(),
                    color: gpui::black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let text = window
                    .text_system()
                    .shape_line(label.into(), px(metrics::FONT_SIZE), &[run], None)
                    .width;
                let width = (f32::from(text) + 2. * BUTTON_PADDING).ceil();
                let start = left;
                left += width;
                (section, start, width)
            })
            .collect()
    }

    pub(super) fn title_bar(
        &self,
        colors: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        // Desktop's welcome flow uses the light title bar, without the icon or the menu bar.
        let welcome = self.settings.onboarding != Onboarding::Ready;
        let open = (self.overlay == Some(Overlay::Menu)).then_some(self.menu_section);
        let blocked = self.overlay.is_some() && open.is_none();
        let shell = cx.weak_entity();
        let bar = div()
            .id("app-menu-bar")
            .role(Role::MenuBar)
            .aria_label("Application menu")
            .flex()
            .h_full()
            .items_center()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .w(px(ICON_WIDTH))
                    .justify_center()
                    .child(crate::controls::brand_logo(colors.toolbar_muted)),
            )
            .children(
                self.menu_bar_layout(window)
                    .into_iter()
                    .map(|(section, _, width)| {
                        let expanded = open == Some(section);
                        let (background, text) = if expanded {
                            (colors.toolbar_active, colors.toolbar_active_text)
                        } else {
                            (gpui::transparent_black(), colors.toolbar_text)
                        };
                        div()
                            .id(section.bar_id())
                            .accessibility_id(section.bar_id())
                            .focusable()
                            // Assistive technology opens and closes menu bar menus by expanding
                            // and collapsing their items.
                            .on_a11y_action(accesskit::Action::Expand, {
                                let shell = shell.clone();
                                move |_, window, cx| {
                                    shell
                                        .update(cx, |this, cx| {
                                            this.open_menu_section(section, window, cx)
                                        })
                                        .ok();
                                }
                            })
                            .on_a11y_action(accesskit::Action::Collapse, {
                                let shell = shell.clone();
                                move |_, window, cx| {
                                    shell
                                        .update(cx, |this, cx| {
                                            if this.overlay == Some(Overlay::Menu) {
                                                this.dismiss(window, cx);
                                            }
                                        })
                                        .ok();
                                }
                            })
                            .role(Role::MenuItem)
                            .aria_label(section.label())
                            .aria_expanded(expanded)
                            // The bar is the window's caption; its buttons must take the pointer.
                            .occlude()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .h_full()
                            .w(px(width))
                            .text_size(px(metrics::FONT_SIZE))
                            .bg(background)
                            .text_color(text)
                            .when(!blocked && !expanded, |button| {
                                button.hover(|style| style.bg(colors.toolbar_hover))
                            })
                            .child(section.label())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.overlay == Some(Overlay::Menu)
                                    && this.menu_section == section
                                {
                                    this.dismiss(window, cx);
                                } else if this.overlay.is_none()
                                    || this.overlay == Some(Overlay::Menu)
                                {
                                    this.open_menu_section(section, window, cx);
                                }
                            }))
                            // Desktop moves between open menus as the pointer crosses the bar.
                            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                                if *hovered
                                    && this.overlay == Some(Overlay::Menu)
                                    && this.menu_section != section
                                {
                                    this.open_menu_section(section, window, cx);
                                }
                            }))
                    }),
            );
        let controls = window_controls(welcome, window);
        gpui_component::TitleBar::new()
            // Linux window managers need gpui-component's clickable controls; Windows gets
            // Desktop's own glyphs below.
            .window_controls(cfg!(target_os = "linux"))
            .h(px(TITLE_BAR_HEIGHT))
            .pl(px(0.))
            .border_color(gpui::black())
            .bg(if welcome {
                colors.background
            } else {
                colors.toolbar
            })
            .when(welcome, |title| title.border_color(colors.background))
            .text_color(if welcome {
                colors.text
            } else {
                colors.toolbar_text
            })
            .child(if welcome {
                div().into_any_element()
            } else {
                bar.into_any_element()
            })
            .child(controls)
    }

    /// Opens one menu of the menu bar, with keyboard focus on the menu itself.
    pub(super) fn open_menu_section(
        &mut self,
        section: MenuSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.menu_sections().contains(&section) || !self.command_enabled(Command::OpenMenu) {
            return;
        }
        self.menu_section = section;
        if self.overlay == Some(Overlay::Menu) {
            cx.notify();
        } else {
            self.open(Overlay::Menu, window, cx);
        }
    }
}

/// Desktop's minimize, maximize or restore, and close buttons: 45px wide, grey on hover, the
/// close button red. Windows handles their clicks, and Snap layouts, through the control areas.
fn window_controls(light: bool, window: &Window) -> impl IntoElement {
    let controls = [
        (
            "window-minimize",
            "Minimize",
            "minimize",
            gpui::WindowControlArea::Min,
        ),
        if window.is_maximized() {
            (
                "window-restore",
                "Restore",
                "restore",
                gpui::WindowControlArea::Max,
            )
        } else {
            (
                "window-maximize",
                "Maximize",
                "maximize",
                gpui::WindowControlArea::Max,
            )
        },
        (
            "window-close",
            "Close",
            "close",
            gpui::WindowControlArea::Close,
        ),
    ];
    let rest = if light {
        gpui::rgb(0x000000)
    } else {
        gpui::rgb(0xa0a0a0)
    };
    div()
        .id("window-controls")
        .flex()
        .flex_none()
        .h_full()
        .when(!TITLE_BAR || cfg!(target_os = "linux"), |controls| {
            controls.hidden()
        })
        .children(controls.into_iter().map(|(id, label, glyph, area)| {
            let close = area == gpui::WindowControlArea::Close;
            let (hover, active) = match (close, light) {
                (true, true) => (gpui::rgb(0xe81123), gpui::rgb(0xf1707a)),
                (true, false) => (gpui::rgb(0xe81123), gpui::rgb(0xbf0f1d)),
                (false, true) => (gpui::rgb(0xe5e5e5), gpui::rgb(0xcccccc)),
                (false, false) => (gpui::rgb(0x888888), gpui::rgb(0x666666)),
            };
            let hover_text = if light && !close {
                gpui::rgb(0x000000)
            } else {
                gpui::rgb(0xffffff)
            };
            WindowControl {
                id,
                label,
                glyph,
                area,
                rest: rest.into(),
                hover: hover.into(),
                active: active.into(),
                hover_text: hover_text.into(),
            }
        }))
}

/// One window button. Its background fades in and out as Desktop's does, but a press shows at
/// once.
#[derive(IntoElement)]
struct WindowControl {
    id: &'static str,
    label: &'static str,
    glyph: &'static str,
    area: gpui::WindowControlArea,
    rest: gpui::Hsla,
    hover: gpui::Hsla,
    active: gpui::Hsla,
    hover_text: gpui::Hsla,
}

impl gpui::RenderOnce for WindowControl {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use crate::motion::{self, Motion};
        const FADE: Motion = Motion::new(250, motion::EASE);
        let (hovered, on_hover) = motion::hovered(self.id, window, cx);
        let shade = if hovered { 1. } else { 0. };
        let hover = self.hover;
        div()
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.label)
            // Above the caption's drag area, so the hit test finds the control.
            .occlude()
            .window_control_area(self.area)
            .group(self.id)
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .w(px(45.))
            .h_full()
            .on_hover(on_hover)
            .child(motion::follow("shade", shade, shade, FADE, move |shade| {
                div().absolute().size_full().bg(hover.opacity(shade))
            }))
            .child(
                div()
                    .id("press")
                    .absolute()
                    .size_full()
                    .group_active(self.id, move |style| style.bg(self.active)),
            )
            .child(
                gpui::svg()
                    .path(format!(
                        "{}{}.svg",
                        crate::controls::WINDOW_CONTROL_PREFIX,
                        self.glyph
                    ))
                    .size(px(10.))
                    .text_color(if hovered { self.hover_text } else { self.rest }),
            )
    }
}
