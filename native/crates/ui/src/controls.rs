//! Shared presentation primitives.
//!
//! Colors and metrics follow Desktop's `app/styles/_variables.scss` (light) and
//! `app/styles/themes/_dark.scss` (dark), resolved against the Primer color system
//! that Desktop imports. Sass `darken`/`lighten` steps are precomputed in HSL.

use gpui::{
    App, ClickEvent, Div, ElementId, Entity, Hsla, Role, SharedString, Stateful, Svg, Window, div,
    prelude::*, px, rgb, svg,
};
use std::borrow::Cow;

use crate::motion::{self, AnimationExt as _, Motion};
use crate::typography::Typography as _;
use gpui_component::input::{Input, InputState, Textarea, TextareaState};

#[path = "octicons_generated.rs"]
mod octicons_generated;

/// Desktop's metrics, in pixels.
pub mod metrics {
    /// `--toolbar-height`.
    pub const TOOLBAR_HEIGHT: f32 = 50.;
    /// `--tab-bar-height`.
    pub const TAB_BAR_HEIGHT: f32 = 29.;
    /// `--button-height` and `--text-field-height`.
    pub const CONTROL_HEIGHT: f32 = 25.;
    /// `--button-border-radius`.
    pub const BUTTON_RADIUS: f32 = 6.;
    /// Row height of Desktop's file and commit lists.
    pub const LIST_ROW_HEIGHT: f32 = 29.;
    /// Default Octicon size.
    pub const ICON_SIZE: f32 = 16.;
}

#[derive(Clone, Copy)]
pub struct Palette {
    /// `--background-color`.
    pub background: Hsla,
    /// `--box-background-color`: sidebars, lists and panels.
    pub surface: Hsla,
    /// `--box-border-color`.
    pub border: Hsla,
    /// `--text-color`.
    pub text: Hsla,
    /// `--text-secondary-color`.
    pub muted: Hsla,
    /// `--focus-color` and selection accent.
    pub accent: Hsla,
    /// `--color-deleted`, used for errors.
    pub alert: Hsla,
    /// `--box-alt-background-color`.
    pub surface_alt: Hsla,
    /// `--box-border-contrast-color`: control borders.
    pub border_strong: Hsla,
    /// `--box-hover-background-color`.
    pub hover: Hsla,
    /// `--box-selected-background-color` (selected row without focus).
    pub selected: Hsla,
    /// `--button-background`.
    pub button: Hsla,
    /// `--button-hover-background`.
    pub button_hover: Hsla,
    /// `--button-text-color`.
    pub button_text: Hsla,
    /// `--secondary-button-background`.
    pub secondary: Hsla,
    /// `--secondary-button-hover-background`.
    pub secondary_hover: Hsla,
    pub toolbar: Hsla,
    pub toolbar_border: Hsla,
    pub toolbar_text: Hsla,
    pub toolbar_muted: Hsla,
    pub toolbar_hover: Hsla,
    /// `--toolbar-button-active-background-color` (an open dropdown).
    pub toolbar_active: Hsla,
    pub toolbar_active_text: Hsla,
    /// `--tab-bar-active-color`.
    pub tab_active: Hsla,
    pub status_new: Hsla,
    pub status_deleted: Hsla,
    pub status_modified: Hsla,
    pub status_renamed: Hsla,
    pub status_conflicted: Hsla,
    pub diff_gutter: Hsla,
    pub diff_line_number: Hsla,
    pub diff_add: Hsla,
    pub diff_add_gutter: Hsla,
    pub diff_delete: Hsla,
    pub diff_delete_gutter: Hsla,
    /// Desktop's `--diff-add-inner-background-color`: the changed characters of an added line.
    pub diff_add_inner: Hsla,
    /// Desktop's `--diff-delete-inner-background-color`.
    pub diff_delete_inner: Hsla,
    pub diff_hunk: Hsla,
    pub diff_hunk_text: Hsla,
    /// `--diff-selected-background-color`: the gutter of a line included in the commit.
    pub diff_selected: Hsla,
    /// `--diff-selected-text-color`.
    pub diff_selected_text: Hsla,
    /// `--path-segment-background`: the fill of Desktop's `Ref` chip.
    pub ref_background: Hsla,
    /// `--list-item-badge-background-color` and `--list-item-badge-color`: the unpushed
    /// arrow, tags and the repository list's ahead/behind pill.
    pub badge: Hsla,
    pub badge_text: Hsla,
    /// `--list-item-selected-badge-*`: on a selected row of an unfocused list.
    pub badge_selected: Hsla,
    pub badge_selected_text: Hsla,
    /// `--list-item-selected-active-badge-*`: on the selected row of the focused list.
    pub badge_active: Hsla,
    pub badge_active_text: Hsla,
    pub syntax_keyword: Hsla,
    pub syntax_string: Hsla,
    pub syntax_number: Hsla,
    pub syntax_comment: Hsla,
    pub syntax_type: Hsla,
    /// The branch graph's lines, from Primer's scales. The first is the default branch's.
    pub graph: [Hsla; 8],
}

/// Primer color system (primer-support 4), as imported by Desktop.
mod primer {
    pub const WHITE: u32 = 0xffffff;
    pub const GRAY_100: u32 = 0xf6f8fa;
    pub const GRAY_200: u32 = 0xe1e4e8;
    pub const GRAY_300: u32 = 0xd1d5da;
    pub const GRAY_400: u32 = 0x959da5;
    pub const GRAY_500: u32 = 0x6a737d;
    pub const GRAY_600: u32 = 0x586069;
    pub const GRAY_700: u32 = 0x444d56;
    pub const GRAY_800: u32 = 0x2f363d;
    pub const GRAY_900: u32 = 0x24292e;
    pub const BLUE: u32 = 0x0366d6;
    pub const BLUE_000: u32 = 0xf1f8ff;
    pub const GREEN: u32 = 0x28a745;
    pub const GREEN_600: u32 = 0x22863a;
    pub const RED: u32 = 0xd73a49;
    pub const RED_000: u32 = 0xffeef0;
    pub const RED_100: u32 = 0xffdce0;
    pub const RED_600: u32 = 0xcb2431;
    pub const YELLOW_700: u32 = 0xdbab09;
    pub const ORANGE: u32 = 0xf66a0a;
    pub const ORANGE_800: u32 = 0xc24e00;
}

impl Palette {
    /// The colors of text and status icons on a selected row while its list has focus.
    pub(crate) fn on_active_row(self) -> Self {
        let text = self.button_text;
        Self {
            text,
            muted: text.opacity(0.85),
            status_new: text,
            status_deleted: text,
            status_modified: text,
            status_renamed: text,
            status_conflicted: text,
            ..self
        }
    }

    pub fn new(dark: bool, high_contrast: bool) -> Self {
        use primer::*;
        if high_contrast {
            return Self::high_contrast();
        }
        let c = |value: u32| -> Hsla { rgb(value).into() };
        if dark {
            Self {
                background: c(GRAY_900),
                surface: c(0x1d2125),
                border: c(0x141414),
                text: c(GRAY_100),
                muted: c(GRAY_400),
                accent: c(BLUE),
                alert: c(RED),
                surface_alt: c(0x2b3137),
                border_strong: c(0x717b85),
                hover: c(GRAY_800),
                selected: c(GRAY_700),
                button: c(BLUE),
                button_hover: c(0x0372ef),
                button_text: c(WHITE),
                secondary: c(GRAY_800),
                secondary_hover: c(GRAY_800),
                toolbar: c(0x1d2125),
                toolbar_border: c(0x141414),
                toolbar_text: c(GRAY_100),
                toolbar_muted: c(GRAY_400),
                toolbar_hover: c(GRAY_800),
                toolbar_active: c(GRAY_900),
                toolbar_active_text: c(GRAY_100),
                tab_active: c(BLUE),
                status_new: c(GREEN),
                status_deleted: c(RED),
                status_modified: c(YELLOW_700),
                status_renamed: c(BLUE),
                status_conflicted: c(ORANGE),
                diff_gutter: c(0x1d2125),
                diff_line_number: c(GRAY_400),
                diff_add: c(0x113a1b),
                diff_add_gutter: c(0x0b2611),
                diff_delete: c(0x450c0f),
                diff_delete_gutter: c(0x2f090a),
                diff_add_inner: c(0x22863a),
                diff_delete_inner: c(0xb31d28),
                diff_hunk: c(0x1d2125),
                diff_hunk_text: c(GRAY_400),
                diff_selected: c(0x044289),
                diff_selected_text: c(GRAY_100),
                ref_background: c(GRAY_700),
                badge: c(GRAY_600),
                badge_text: c(GRAY_100),
                badge_selected: c(GRAY_500),
                badge_selected_text: c(WHITE),
                badge_active: c(WHITE),
                badge_active_text: c(GRAY_900),
                syntax_keyword: c(0xf97583),
                syntax_string: c(0x9ecbff),
                syntax_number: c(0x79b8ff),
                syntax_comment: c(GRAY_400),
                syntax_type: c(0xb392f0),
                graph: [
                    0x79b8ff, 0x34d058, 0xfb8532, 0xb392f0, 0xffd33d, 0xf692ce, 0xe1e4e8, 0xf97583,
                ]
                .map(c),
            }
        } else {
            Self {
                background: c(WHITE),
                surface: c(WHITE),
                border: c(GRAY_200),
                text: c(GRAY_900),
                muted: c(GRAY_500),
                accent: c(BLUE),
                alert: c(RED_600),
                surface_alt: c(GRAY_100),
                border_strong: c(0x879099),
                hover: c(GRAY_100),
                selected: c(0xebeef1),
                button: c(BLUE),
                button_hover: c(0x0372ef),
                button_text: c(WHITE),
                secondary: c(GRAY_100),
                secondary_hover: c(WHITE),
                toolbar: c(GRAY_900),
                toolbar_border: c(GRAY_900),
                toolbar_text: c(WHITE),
                toolbar_muted: c(GRAY_300),
                toolbar_hover: c(GRAY_800),
                toolbar_active: c(WHITE),
                toolbar_active_text: c(GRAY_900),
                tab_active: c(BLUE),
                status_new: c(GREEN_600),
                status_deleted: c(RED_600),
                status_modified: c(0xaa8507),
                status_renamed: c(BLUE),
                status_conflicted: c(ORANGE_800),
                diff_gutter: c(WHITE),
                diff_line_number: c(GRAY_700),
                diff_add: c(0xe6ffed),
                diff_add_gutter: c(0xcdffd8),
                diff_delete: c(RED_000),
                diff_delete_gutter: c(RED_100),
                diff_add_inner: c(0xacf2bd),
                diff_delete_inner: c(0xfdb8c0),
                diff_hunk: c(BLUE_000),
                diff_hunk_text: c(GRAY_600),
                diff_selected: c(0x2188ff),
                diff_selected_text: c(WHITE),
                ref_background: c(BLUE_000),
                badge: c(GRAY_200),
                badge_text: c(GRAY_800),
                badge_selected: c(GRAY_300),
                badge_selected_text: c(GRAY_900),
                badge_active: c(WHITE),
                badge_active_text: c(GRAY_900),
                syntax_keyword: c(RED),
                syntax_string: c(0x032f62),
                syntax_number: c(0x005cc5),
                syntax_comment: c(GRAY_500),
                syntax_type: c(0x6f42c1),
                graph: [
                    0x0366d6, 0x22863a, 0xd15704, 0x6f42c1, 0x735c0f, 0xd03592, 0x586069, 0xb31d28,
                ]
                .map(c),
            }
        }
    }

    /// High contrast keeps the qualified P01 contrast values for the base tokens.
    fn high_contrast() -> Self {
        let c = |value: u32| -> Hsla { rgb(value).into() };
        let (black, panel, white, soft, cyan, red) = (
            c(0x000000),
            c(0x141414),
            c(0xffffff),
            c(0xdfdfdf),
            c(0x6beaff),
            c(0xffa1a1),
        );
        Self {
            background: black,
            surface: panel,
            border: white,
            text: white,
            muted: soft,
            accent: cyan,
            alert: red,
            surface_alt: panel,
            border_strong: white,
            hover: c(0x2a2a2a),
            selected: c(0x333333),
            button: cyan,
            button_hover: c(0xa8f2ff),
            button_text: black,
            secondary: panel,
            secondary_hover: c(0x2a2a2a),
            toolbar: black,
            toolbar_border: white,
            toolbar_text: white,
            toolbar_muted: soft,
            toolbar_hover: c(0x2a2a2a),
            toolbar_active: white,
            toolbar_active_text: black,
            tab_active: cyan,
            status_new: c(0x7ee787),
            status_deleted: red,
            status_modified: c(0xffd866),
            status_renamed: cyan,
            status_conflicted: c(0xffb86b),
            diff_gutter: black,
            diff_line_number: soft,
            diff_add: c(0x003a10),
            diff_add_gutter: c(0x002a0b),
            diff_delete: c(0x4a0008),
            diff_delete_gutter: c(0x330005),
            diff_add_inner: c(0x00702a),
            diff_delete_inner: c(0x8a0012),
            diff_hunk: panel,
            diff_hunk_text: soft,
            diff_selected: cyan,
            diff_selected_text: black,
            ref_background: black,
            badge: c(0x333333),
            badge_text: white,
            badge_selected: soft,
            badge_selected_text: black,
            badge_active: white,
            badge_active_text: black,
            syntax_keyword: c(0xff9ac1),
            syntax_string: c(0xa5d6ff),
            syntax_number: c(0x79c0ff),
            syntax_comment: soft,
            syntax_type: c(0xd2a8ff),
            graph: [
                0x6beaff, 0x7ee787, 0xffa657, 0xd2a8ff, 0xffe066, 0xff9ac1, 0xffffff, 0xffa1a1,
            ]
            .map(c),
        }
    }
}

/// An Octicon symbol from Desktop's generated table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Octicon(&'static str);

impl Octicon {
    const PREFIX: &'static str = "octicons/";

    /// The asset path that [`load_asset`] serves for this symbol.
    pub fn path(self) -> SharedString {
        format!("{}{}.svg", Self::PREFIX, self.0).into()
    }
}

/// Serves `octicons/<name>.svg` from the compiled table. Other paths return `None`.
/// Desktop's Windows 10-replica window control glyphs (`app/src/ui/window/window-controls.tsx`).
pub(crate) const WINDOW_CONTROL_PREFIX: &str = "window-controls/";

fn window_control_svg(name: &str) -> Option<&'static str> {
    Some(match name {
        "minimize" => "M 0,5 10,5 10,6 0,6 Z",
        "maximize" => "M 0,0 0,10 10,10 10,0 Z M 1,1 9,1 9,9 1,9 Z",
        "restore" => {
            "m 2,1e-5 0,2 -2,0 0,8 8,0 0,-2 2,0 0,-8 z m 1,1 6,0 0,6 -1,0 0,-5 -5,0 z m -2,2 6,0 0,6 -6,0 z"
        }
        "close" => {
            "M 0,0 0,0.7 4.3,5 0,9.3 0,10 0.7,10 5,5.7 9.3,10 10,10 10,9.3 5.7,5 10,0.7 10,0 9.3,0 5,4.3 0.7,0 Z"
        }
        _ => return None,
    })
}

pub fn load_asset(path: &str) -> Option<Cow<'static, [u8]>> {
    if path == BRAND_LOGO {
        return Some(Cow::Borrowed(include_bytes!(
            "../assets/brand/logo-mono.svg"
        )));
    }
    if path == CANCEL_ICON {
        return Some(Cow::Borrowed(include_bytes!("../assets/icons/cancel.svg")));
    }
    if let Some(name) = path
        .strip_prefix(WINDOW_CONTROL_PREFIX)
        .and_then(|name| name.strip_suffix(".svg"))
    {
        let data = window_control_svg(name)?;
        return Some(Cow::Owned(
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\" width=\"10\" height=\"10\"><path d=\"{data}\"/></svg>"
            )
            .into_bytes(),
        ));
    }
    let name = path.strip_prefix(Octicon::PREFIX)?.strip_suffix(".svg")?;
    if name == Octicon::ADD_AUTHOR.0 {
        return Some(Cow::Borrowed(ADD_AUTHOR_SVG.as_bytes()));
    }
    let flipped = name == Octicon::SYNC_CLOCKWISE.0;
    let name = if flipped { Octicon::SYNC.0 } else { name };
    let (_, width, height, paths) = octicons_generated::SYMBOLS
        .iter()
        .find(|(symbol, ..)| *symbol == name)?;
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} {height}\" width=\"{width}\" height=\"{height}\">"
    );
    if flipped {
        svg.push_str(&format!("<g transform=\"matrix(-1 0 0 1 {width} 0)\">"));
    }
    for data in *paths {
        svg.push_str("<path fill-rule=\"evenodd\" d=\"");
        svg.push_str(data);
        svg.push_str("\"/>");
    }
    if flipped {
        svg.push_str("</g>");
    }
    svg.push_str("</svg>");
    Some(Cow::Owned(svg.into_bytes()))
}

impl Octicon {
    /// Desktop's `syncClockwise`: the sync octicon flipped, so that its arrows point the way
    /// [`spinner`] turns.
    pub(crate) const SYNC_CLOCKWISE: Self = Self("sync_clockwise");
    /// Desktop's `addAuthorIcon`, 18 by 13.
    pub(crate) const ADD_AUTHOR: Self = Self("add_author");
}

/// From Desktop's `commit-message.tsx`: a person with a plus beside it.
const ADD_AUTHOR_SVG: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 13" width="18" height="13"><path fill-rule="evenodd" d=""#,
    "M14 6V4.25a.75.75 0 0 1 1.5 0V6h1.75a.75.75 0 1 1 0 1.5H15.5v1.75a.75.75 0 0 ",
    "1-1.5 0V7.5h-1.75a.75.75 0 1 1 0-1.5H14zM8.5 4a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 ",
    "0zm.063 3.064a3.995 3.995 0 0 0 1.2-4.429A3.996 3.996 0 0 0 8.298.725a4.01 4.01 0 0 ",
    "0-6.064 1.91 3.987 3.987 0 0 0 1.2 4.43A5.988 5.988 0 0 0 0 12.2a.748.748 0 0 0 ",
    ".716.766.751.751 0 0 0 .784-.697 4.49 4.49 0 0 1 1.39-3.04 4.51 4.51 0 0 1 6.218 ",
    "0 4.49 4.49 0 0 1 1.39 3.04.748.748 0 0 0 .786.73.75.75 0 0 0 .714-.8 5.989 5.989 0 0 0-3.435-5.136z",
    r#""/></svg>"#
);

/// Desktop's `Loading`: the sync icon, turning.
pub(crate) fn spinner(color: Hsla) -> Svg {
    motion::spin(octicon(Octicon::SYNC_CLOCKWISE, color))
}

/// Asset names served by [`load_asset`].
pub fn list_assets() -> Vec<SharedString> {
    octicons_generated::SYMBOLS
        .iter()
        .map(|(name, ..)| format!("{}{name}.svg", Octicon::PREFIX).into())
        .collect()
}

/// The app's logo, one colour: the path of `assets/brand/logo.svg` without its purple, so it
/// takes the theme's colour like an Octicon.
const BRAND_LOGO: &str = "brand/logo.svg";

/// The application icon's largest image, as Desktop's About shows its app icon: the PNG
/// inside `assets/brand/octorust.ico`, which `build.rs` also embeds as the window icon.
pub fn app_icon() -> Option<std::sync::Arc<gpui::Image>> {
    static ICON: std::sync::OnceLock<Option<std::sync::Arc<gpui::Image>>> =
        std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let ico: &[u8] = include_bytes!("../assets/brand/octorust.ico");
        let png = ico_png(ico)?;
        Some(std::sync::Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            png.to_vec(),
        )))
    })
    .clone()
}

/// The largest PNG-compressed image of an ICO file.
fn ico_png(ico: &[u8]) -> Option<&[u8]> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(ico.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(ico.get(at..at + 4)?.try_into().ok()?));
    if u16_at(0)? != 0 || u16_at(2)? != 1 {
        return None;
    }
    (0..usize::from(u16_at(4)?))
        .filter_map(|index| {
            let entry = 6 + index * 16;
            let width = match *ico.get(entry)? {
                0 => 256,
                width => u32::from(width),
            };
            let size = usize::try_from(u32_at(entry + 8)?).ok()?;
            let offset = usize::try_from(u32_at(entry + 12)?).ok()?;
            let image = ico.get(offset..offset.checked_add(size)?)?;
            image
                .starts_with(b"\x89PNG\r\n\x1a\n")
                .then_some((width, image))
        })
        .max_by_key(|(width, _)| *width)
        .map(|(_, image)| image)
}

/// The app's logo, drawn in `color`. Decorative: the enclosing control names it.
pub fn brand_logo(color: Hsla) -> Svg {
    svg()
        .path(BRAND_LOGO)
        .size(px(metrics::ICON_SIZE))
        .flex_none()
        .text_color(color)
}

/// A cross in a circle that fills its box.
const CANCEL_ICON: &str = "icons/cancel.svg";

/// The width of [`toolbar_cancel`]: the icon and its padding.
pub(crate) const TOOLBAR_CANCEL_WIDTH: f32 = 20. + 2. * 7.;

/// Stops the work a toolbar button shows, over that button's right end. Bare: pointing at it
/// only brightens the icon.
pub(crate) fn toolbar_cancel(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(|| id.to_owned())
        .group(id)
        .role(Role::Button)
        .accessibility_id(id)
        .aria_label(label)
        .when(!enabled, |element| {
            element.a11y_synthetic_children(|tree| tree.parent_node().set_disabled())
        })
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(TOOLBAR_CANCEL_WIDTH))
        .flex()
        .items_center()
        .justify_center()
        .when(!enabled, |el| el.opacity(0.5))
        .when(enabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(colors.accent.opacity(0.15)))
                .cursor_pointer()
                .tooltip(move |window, cx| tooltip(label, window, cx))
                .on_click(click)
        })
        .child(
            svg()
                .path(CANCEL_ICON)
                .size(px(20.))
                .flex_none()
                .text_color(colors.toolbar_muted)
                .when(enabled, |icon| {
                    icon.group_hover(id, |s| s.text_color(colors.toolbar_text))
                }),
        )
}

/// A decorative Octicon. Accessible names belong to the enclosing control.
pub fn octicon(symbol: Octicon, color: Hsla) -> Svg {
    svg()
        .path(symbol.path())
        .size(px(metrics::ICON_SIZE))
        .flex_none()
        .text_color(color)
}

/// Desktop's default (secondary) button.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    button_frame(id, label.clone(), enabled, colors, click)
        .child(gpui::Text::new_inaccessible(label))
}

/// Desktop's vertical tab bar item (Options, Repository settings): 10px padding, and the
/// selected tab filled with `--tab-bar-active-color` and white text.
pub fn vertical_tab(
    tab: Stateful<Div>,
    selected: bool,
    icon: Octicon,
    label: impl Into<SharedString>,
    colors: Palette,
) -> Stateful<Div> {
    let (text, icon_color) = if selected {
        (colors.button_text, colors.button_text)
    } else {
        (colors.text, colors.muted)
    };
    let fill = if selected {
        colors.tab_active
    } else {
        gpui::transparent_black()
    };
    // Replaces the button frame's focus fill, which would hide the selection; the tab has no
    // border, so focus shows as the hover fill on an unselected tab.
    let focus_fill = if selected {
        colors.tab_active
    } else {
        colors.hover
    };
    tab.role(Role::Tab)
        .aria_selected(selected)
        .w_full()
        .p(px(10.))
        .gap_2()
        .border_0()
        .text_color(text)
        .bg(fill)
        .focus(move |s| s.bg(focus_fill))
        .when(!selected, |tab| tab.hover(|s| s.bg(colors.hover)))
        .child(octicon(icon, icon_color))
        .child(gpui::Text::new_inaccessible(label.into()))
}

/// A label whose last `strong` bytes are bold, as Desktop's `<strong>` in "Commit 2 files to
/// **main**". It adds no accessible text: the control around it carries the whole label.
pub fn strong_tail(text: impl Into<SharedString>, strong: usize) -> gpui::StyledText {
    let text = text.into();
    let start = text.len().saturating_sub(strong);
    let end = text.len();
    gpui::StyledText::new(text).with_highlights([(
        start..end,
        gpui::HighlightStyle {
            font_weight: Some(gpui::FontWeight::BOLD),
            ..Default::default()
        },
    )])
}

/// Desktop's primary (blue) button, used for a dialog's default action and Commit.
pub fn primary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    primary_button_frame(id, label.clone(), enabled, colors, click)
        .child(gpui::Text::new_inaccessible(label))
}

/// [`primary_button`] without its text, for a label drawn another way, such as
/// [`strong_tail`].
pub fn primary_button_frame(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    plain_button_frame(id, label, enabled, colors, click)
        .bg(colors.button)
        // A faded border would show over the faded fill.
        .border_color(if enabled {
            colors.button
        } else {
            gpui::transparent_black()
        })
        .text_color(colors.button_text)
        .when(enabled, |el| {
            el.hover(|s| s.bg(colors.button_hover))
                .focus(|s| s.border_color(colors.accent).bg(colors.button_hover))
        })
}

pub(crate) fn button_frame(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    plain_button_frame(id, label, enabled, colors, click)
        .when(enabled, |el| el.hover(|s| s.bg(colors.secondary_hover)))
}

/// [`button_frame`] without a hover style, for variants that set their own. GPUI allows
/// one hover style per element.
/// A list row's frame: drawn the same whether or not the list takes input, so opening a
/// menu or dialog does not repaint the list. `click` runs only while `interactive`.
pub(crate) fn row_frame(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    interactive: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    plain_button_frame(id, label, true, colors, move |event, window, cx| {
        if interactive {
            click(event, window, cx);
        }
    })
}

pub(crate) fn plain_button_frame(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    let accessibility_id = id.to_string();
    div()
        .id(id)
        .role(Role::Button)
        .accessibility_id(accessibility_id)
        .aria_label(label.into())
        .when(!enabled, |element| {
            element.a11y_synthetic_children(|tree| tree.parent_node().set_disabled())
        })
        .flex()
        .items_center()
        .gap_1()
        .min_h(px(metrics::CONTROL_HEIGHT))
        .px(px(10.))
        .py(px(2.))
        .whitespace_nowrap()
        .rounded(px(metrics::BUTTON_RADIUS))
        .border_1()
        .border_color(colors.border_strong)
        .bg(colors.secondary)
        .type_body()
        .text_color(if enabled { colors.text } else { colors.muted })
        .when(!enabled, |el| el.opacity(0.6))
        .when(enabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus(|s| {
                    s.border_color(colors.accent)
                        .bg(colors.accent.opacity(0.15))
                })
                .cursor_pointer()
                .on_click(click)
        })
}

/// Desktop's toolbar dropdown button: icon, small description and bold value, on the
/// toolbar's own colors. Open dropdowns use the active colors. See [`toolbar_frame`] for `busy`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn toolbar_button(
    id: &'static str,
    icon: Octicon,
    title: &str,
    detail: &str,
    enabled: bool,
    expanded: bool,
    busy: Option<f32>,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    toolbar_frame(
        id, icon, title, detail, false, enabled, expanded, busy, colors, click,
    )
}

/// Desktop's push, pull and fetch button: the same frame as a toolbar dropdown, with the
/// action ("Push origin") in bold and its description ("Last fetched …") muted under it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn toolbar_action_button(
    id: &'static str,
    icon: Octicon,
    title: &str,
    detail: &str,
    enabled: bool,
    expanded: bool,
    busy: Option<f32>,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    toolbar_frame(
        id, icon, title, detail, true, enabled, expanded, busy, colors, click,
    )
}

/// While work runs, `busy` is how much of it is done, from 0 to 1. Desktop then turns the sync
/// icon in place of `icon`, fills the button from the left behind its text, and disables it
/// without dimming it.
#[allow(clippy::too_many_arguments)]
fn toolbar_frame(
    id: &'static str,
    icon: Octicon,
    title: &str,
    detail: &str,
    action: bool,
    enabled: bool,
    expanded: bool,
    busy: Option<f32>,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (fg, secondary, bg) = if expanded {
        (
            colors.toolbar_active_text,
            colors.muted,
            colors.toolbar_active,
        )
    } else {
        (colors.toolbar_text, colors.toolbar_muted, colors.toolbar)
    };
    let enabled = enabled && busy.is_none();
    let id = ElementId::from(id);
    div()
        .id(id.clone())
        .relative()
        .role(Role::Button)
        .accessibility_id(id.to_string())
        .aria_label(SharedString::from(title.to_owned()))
        .when(!enabled, |element| {
            element.a11y_synthetic_children(|tree| tree.parent_node().set_disabled())
        })
        .flex()
        .items_center()
        .gap(px(10.))
        .h_full()
        .min_w_0()
        .overflow_hidden()
        .px(px(10.))
        .border_r_1()
        .border_color(colors.toolbar_border)
        .bg(bg)
        .text_color(fg)
        .when(!enabled && busy.is_none(), |el| el.opacity(0.6))
        // `--toolbar-button-progress-color` is the hover color in both of Desktop's themes.
        .when_some(busy, |el, done| {
            const FILL: Motion = Motion::new(300, motion::EASE_OUT_QUINT);
            el.child(motion::follow("progress", 0., done, FILL, move |done| {
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(gpui::relative(done))
                    .bg(colors.toolbar_hover)
            }))
        })
        .when(enabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus(|s| s.bg(colors.toolbar_hover))
                .when(!expanded, |el| el.hover(|s| s.bg(colors.toolbar_hover)))
                .cursor_pointer()
                .on_click(click)
        })
        .child(match busy {
            Some(_) => spinner(fg),
            None => octicon(icon, fg),
        })
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .when(action, |line| line.type_body().type_strong())
                        .when(!action, |line| line.type_small().text_color(secondary))
                        .truncate()
                        .child(gpui::Text::new_inaccessible(title.to_owned().into())),
                )
                .child(
                    div()
                        .when(action, |line| line.type_small().text_color(secondary))
                        .when(!action, |line| line.type_body().type_strong())
                        .truncate()
                        .child(gpui::Text::new_inaccessible(detail.to_owned().into())),
                ),
        )
}

/// What follows the pointer during a drag. GPUI draws it outside the window's content, so it
/// takes no text style from there.
pub(crate) fn drag_label(text: String, colors: Palette, cx: &App) -> Div {
    div()
        .font_family(gpui_component::Theme::global(cx).font_family.clone())
        .text_color(colors.text)
        .bg(colors.surface)
        .border_1()
        .border_color(colors.accent)
        .rounded_md()
        .px_2()
        .py_1()
        .type_small()
        .child(text)
}

/// A borderless square button showing only an Octicon; `label` is its accessible name
/// and tooltip.
/// A tooltip in Desktop's small text.
pub(crate) fn tooltip(
    text: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> gpui::AnyView {
    gpui_component::tooltip::Tooltip::new(text.into())
        .type_small()
        .build(window, cx)
}

/// Desktop's text box (`textboxish`). The toolkit's own is shorter, lighter and in smaller text.
pub(crate) fn text_input(state: &Entity<InputState>, colors: Palette) -> Input {
    let input = Input::new(state).type_body().px(px(5.)).bg(colors.surface);
    Styled::h(input, px(metrics::CONTROL_HEIGHT))
}

/// Desktop's multi-line text box.
pub(crate) fn text_area(state: &Entity<TextareaState>, colors: Palette) -> Textarea {
    Textarea::new(state).type_body().bg(colors.surface)
}

/// Scrolling up and down only. Without the restriction GPUI also moves the content up or down
/// for a sideways wheel, so a wheel that tilts while it turns makes the list jump.
pub(crate) trait ScrollY: Styled {
    /// For an element that scrolls already, such as a `uniform_list`.
    fn vertical_only(mut self) -> Self {
        self.style().restrict_scroll_to_axis = Some(true);
        self
    }

    fn scroll_y(self) -> Self
    where
        Self: gpui::StatefulInteractiveElement,
    {
        self.overflow_y_scroll().vertical_only()
    }
}

impl<T: Styled> ScrollY for T {}

pub(crate) fn icon_button(
    id: impl Into<ElementId>,
    label: &'static str,
    symbol: Octicon,
    enabled: bool,
    pressed: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    sized_icon_button(
        id,
        label,
        symbol,
        (metrics::ICON_SIZE, metrics::ICON_SIZE),
        enabled,
        pressed,
        colors,
        click,
    )
}

/// [`icon_button`] with a smaller icon.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sized_icon_button(
    id: impl Into<ElementId>,
    label: &'static str,
    symbol: Octicon,
    (width, height): (f32, f32),
    enabled: bool,
    pressed: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    plain_button_frame(id, label, enabled, colors, click)
        .tooltip(move |window, cx| crate::controls::tooltip(label, window, cx))
        .size(px(metrics::CONTROL_HEIGHT))
        .flex_none()
        .justify_center()
        .p_0()
        .border_0()
        .bg(if pressed {
            colors.selected
        } else {
            gpui::transparent_black()
        })
        .when(enabled, |el| el.hover(|s| s.bg(colors.hover)))
        .child(
            octicon(symbol, if pressed { colors.text } else { colors.muted })
                .w(px(width))
                .h(px(height)),
        )
}

/// Desktop's checkbox: a 14px box, blue when checked, with a dash for mixed state.
pub(crate) fn checkbox(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    state: gpui::Toggled,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let on = state != gpui::Toggled::False;
    plain_button_frame(id, label, enabled, colors, click)
        .role(Role::CheckBox)
        .aria_toggled(state)
        .size(px(14.))
        .min_h(px(14.))
        .flex_none()
        .justify_center()
        .p_0()
        .gap_0()
        .rounded(px(3.))
        .border_color(if on {
            colors.button
        } else {
            colors.border_strong
        })
        .bg(if on { colors.button } else { colors.background })
        .when(enabled, |el| {
            el.hover(|s| {
                s.bg(if on {
                    colors.button_hover
                } else {
                    colors.hover
                })
            })
        })
        .when(on, |el| {
            el.child(
                octicon(
                    if state == gpui::Toggled::Mixed {
                        Octicon::DASH
                    } else {
                        Octicon::CHECK
                    },
                    colors.button_text,
                )
                .size(px(12.)),
            )
        })
}

/// The first installed face of Desktop's monospace stack (`get-monospace-font-family.ts`:
/// SFMono-Regular, Consolas, Liberation Mono, Menlo) on each platform.
pub(crate) const MONOSPACE_FAMILY: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(windows) {
    "Consolas"
} else {
    "Liberation Mono"
};

/// Desktop's `Ref` (`app/src/ui/lib/ref.tsx`): a branch name or path set in monospace on a
/// tinted chip inside running text. The id keeps the text's accessibility node unique.
pub(crate) fn ref_chip(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    colors: Palette,
) -> Div {
    div()
        .px(px(3.))
        .rounded(px(metrics::BUTTON_RADIUS))
        .bg(colors.ref_background)
        .border_1()
        .border_color(if colors.ref_background == colors.background {
            colors.border_strong
        } else {
            colors.ref_background
        })
        .font_family(MONOSPACE_FAMILY)
        .child(gpui::Text::new(id.into(), text.into()))
}

/// Desktop's blank slate in a foldout (`.foldout .blankslate-image` and `.title`): an
/// illustration across the width with a title and an optional line under it.
pub(crate) fn blankslate(
    id: impl Into<ElementId>,
    image: std::sync::Arc<gpui::Image>,
    title: impl Into<SharedString>,
    subtitle: Option<&'static str>,
    colors: Palette,
) -> Stateful<Div> {
    let title = title.into();
    div()
        .id(id)
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .p(px(20.))
        .child(gpui::img(image).w_full().h(px(140.)))
        .child(
            div()
                .type_title()
                .child(gpui::Text::new_inaccessible(title.clone())),
        )
        .when_some(subtitle, |slate, subtitle| {
            slate.child(
                div()
                    .text_color(colors.muted)
                    .child(gpui::Text::new_inaccessible(subtitle.into())),
            )
        })
        .aria_label(match subtitle {
            Some(subtitle) => format!("{title} {subtitle}"),
            None => title.to_string(),
        })
}

/// Desktop's `<progress>` (`app/styles/ui/_progress.scss`): a 10px track in
/// `--box-alt-background-color` filled with the text colour.
pub(crate) fn progress_bar(
    id: impl Into<ElementId>,
    percent: u8,
    colors: Palette,
) -> Stateful<Div> {
    let fraction = f32::from(percent.min(100)) / 100.;
    div()
        .id(id)
        .role(Role::ProgressIndicator)
        .aria_label(format!("{percent}%"))
        .flex_none()
        .h(px(10.))
        .bg(colors.surface_alt)
        .child(div().h_full().w(gpui::relative(fraction)).bg(colors.text))
}

/// Desktop's `progress:indeterminate`: slanted stripes that drift right, for work whose
/// length isn't known yet.
pub(crate) fn indeterminate_progress_bar(
    id: impl Into<ElementId>,
    label: &'static str,
    colors: Palette,
) -> Stateful<Div> {
    // `background-size: 25px`, moving 100px in 5 seconds, so a tile passes in 1.25.
    const TILE: f32 = 25.;
    const HEIGHT: f32 = 10.;
    div()
        .id(id)
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .flex_none()
        .h(px(HEIGHT))
        .overflow_hidden()
        .bg(colors.surface_alt)
        .child(div().size_full().with_animation(
            "drift",
            gpui::Animation::new(std::time::Duration::from_millis(1250)).repeat(),
            move |track, done| {
                track.child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let tiles = (f32::from(bounds.size.width) / TILE).ceil() as i32;
                            for tile in -1..=tiles {
                                let left = (tile as f32 + done) * TILE;
                                let corner = |x: f32, y: f32| {
                                    bounds.origin + gpui::point(px(left + x), px(y))
                                };
                                // The middle third of a 45 degree gradient over the tile.
                                let mut stripe = gpui::PathBuilder::fill();
                                stripe.move_to(corner(11.67, 0.));
                                stripe.line_to(corner(23.33, 0.));
                                stripe.line_to(corner(13.33, HEIGHT));
                                stripe.line_to(corner(1.67, HEIGHT));
                                stripe.close();
                                if let Ok(stripe) = stripe.build() {
                                    window.paint_path(stripe, colors.text);
                                }
                            }
                        },
                    )
                    .size_full(),
                )
            },
        ))
}

/// Opens or closes a `select_box`'s option list.
pub(crate) type SelectToggle = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

/// Desktop's `Select` (`app/src/ui/lib/select.tsx`): a bordered box showing the chosen value
/// with a chevron. `toggle` opens or closes the caller's option list, from a click or from
/// the accessibility Expand and Collapse actions.
pub(crate) fn select_box(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    open: bool,
    enabled: bool,
    colors: Palette,
    toggle: SelectToggle,
) -> Stateful<Div> {
    let click = toggle.clone();
    let expand = toggle.clone();
    let collapse = toggle;
    plain_button_frame(id, label, enabled, colors, move |_, window, cx| {
        click(window, cx)
    })
    .role(Role::ComboBox)
    .aria_expanded(open)
    .on_a11y_action(gpui::accesskit::Action::Expand, move |_, window, cx| {
        if !open {
            expand(window, cx)
        }
    })
    .on_a11y_action(gpui::accesskit::Action::Collapse, move |_, window, cx| {
        if open {
            collapse(window, cx)
        }
    })
    .justify_between()
    .min_w(px(120.))
    .px(px(8.))
    .bg(colors.background)
    .border_color(colors.border_strong)
    .child(gpui::Text::new_inaccessible(value.into()))
    .child(octicon(Octicon::TRIANGLE_DOWN, colors.muted).size(px(12.)))
}

/// The option list under an open `select_box`, anchored to its bottom-left corner.
pub(crate) fn select_options(
    colors: Palette,
    options: impl IntoIterator<Item = gpui::AnyElement>,
) -> impl IntoElement {
    gpui::deferred(
        gpui::anchored()
            .anchor(gpui::Anchor::TopLeft)
            .position_mode(gpui::AnchoredPositionMode::Local)
            .position(gpui::point(px(0.), px(metrics::CONTROL_HEIGHT + 2.)))
            .child(
                div()
                    .id("select-options")
                    .role(Role::ListBox)
                    .occlude()
                    .min_w(px(120.))
                    .py_1()
                    .bg(colors.background)
                    .border_1()
                    .border_color(colors.border_strong)
                    .rounded(px(metrics::BUTTON_RADIUS))
                    .shadow_md()
                    .children(options),
            ),
    )
    .with_priority(1)
}

/// Desktop's danger button: a default button whose label turns red, for destructive
/// actions such as discarding changes or deleting a branch.
pub(crate) fn danger_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    plain_button_frame(id, label.clone(), enabled, colors, click)
        .text_color(colors.alert)
        .when(enabled, |el| {
            el.hover(|s| s.bg(colors.alert).text_color(colors.button_text))
        })
        .child(gpui::Text::new_inaccessible(label))
}

/// Desktop's `LinkButton`: borderless blue text that underlines on hover.
pub(crate) fn link_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    plain_button_frame(id, label.clone(), enabled, colors, click)
        .role(Role::Link)
        .min_h_0()
        .p_0()
        .border_0()
        .rounded_none()
        .bg(gpui::transparent_black())
        .text_color(colors.accent)
        .when(enabled, |el| el.hover(|s| s.underline()))
        .child(gpui::Text::new_inaccessible(label))
}

/// A row of Desktop's `List`/`FilterList`: full width, 30px, no border, highlighted when
/// selected and on hover; keyboard focus uses the active selection color. Callers add
/// the row's icon and text; `label` is its accessible name.
pub(crate) fn list_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    plain_button_frame(id, label, enabled, colors, click)
        .role(Role::ListItem)
        .aria_selected(selected)
        .w_full()
        .min_w_0()
        .min_h(px(metrics::LIST_ROW_HEIGHT + 1.))
        .px(px(10.))
        .py_0()
        .gap(px(8.))
        .flex_none()
        .border_0()
        .rounded_none()
        .bg(if selected {
            colors.selected
        } else {
            gpui::transparent_black()
        })
        .when(enabled, |el| {
            el.hover(|s| {
                s.bg(if selected {
                    colors.selected
                } else {
                    colors.hover
                })
            })
            .focus(|s| s.bg(colors.button).text_color(colors.button_text))
        })
}

/// Desktop's `filter-list-group-header`: a semibold label above a group of list rows.
pub(crate) fn list_header(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    colors: Palette,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Heading)
        .aria_level(2)
        .aria_label(label.clone())
        .flex_none()
        .flex()
        .items_center()
        .h(px(metrics::LIST_ROW_HEIGHT))
        .px(px(10.))
        .type_strong()
        .text_color(colors.text)
        .child(gpui::Text::new_inaccessible(label))
}

/// An item of Desktop's application menu: 30px, label with an optional accelerator on
/// the right, blue when hovered or focused, dimmed when disabled.
pub(crate) fn menu_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    plain_button_frame(id, label.clone(), enabled, colors, click)
        .role(Role::MenuItem)
        .w_full()
        .min_w_0()
        .flex_none()
        .min_h(px(30.))
        .pl(px(20.))
        .pr(px(10.))
        .py_0()
        .gap(px(10.))
        .border_0()
        .rounded_none()
        .bg(gpui::transparent_black())
        .when(!enabled, |el| el.opacity(0.4))
        .when(enabled, |el| {
            el.hover(|s| s.bg(colors.button).text_color(colors.button_text))
                .focus(|s| s.bg(colors.button).text_color(colors.button_text))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(gpui::Text::new_inaccessible(label)),
        )
}

/// The muted accelerator text shown at the right of a [`menu_item`].
pub(crate) fn accelerator(keys: &'static str) -> Div {
    div()
        .flex_none()
        .opacity(0.7)
        .child(gpui::Text::new_inaccessible(keys.into()))
}

/// The divider between groups of menu items.
pub(crate) fn menu_separator(colors: Palette) -> Div {
    div().flex_none().h(px(1.)).my(px(4.)).bg(colors.border)
}

/// Desktop's radio button: a 14px circle, filled blue around a white dot when selected,
/// followed by its label. The whole row is the click target.
pub(crate) fn radio(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    plain_button_frame(id, label.clone(), enabled, colors, click)
        .role(Role::RadioButton)
        .aria_toggled(if selected {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .aria_selected(selected)
        .gap_2()
        .px_0()
        .border_0()
        .bg(gpui::transparent_black())
        .focus(|s| s.bg(colors.hover))
        .child(radio_circle(selected, colors))
        .child(gpui::Text::new_inaccessible(label))
}

fn radio_circle(selected: bool, colors: Palette) -> Div {
    div()
        .flex_none()
        .size(px(14.))
        .rounded_full()
        .border_1()
        .border_color(if selected {
            colors.button
        } else {
            colors.border_strong
        })
        .bg(if selected {
            colors.button
        } else {
            colors.background
        })
        .flex()
        .items_center()
        .justify_center()
        .when(selected, |circle| {
            circle.child(div().size(px(6.)).rounded_full().bg(colors.button_text))
        })
}

/// Desktop's theme swatch: a bordered card with a picture of the app over a radio button
/// and its label. The selected card's border takes the selection colour.
pub(crate) fn theme_card(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    picture: impl IntoElement,
    selected: bool,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    let click = std::rc::Rc::new(click);
    let pointer_click = click.clone();
    let card = plain_button_frame(
        id,
        label.clone(),
        enabled,
        colors,
        move |event, window, cx| {
            pointer_click(event, window, cx);
        },
    );
    card.role(Role::RadioButton)
        .when(enabled, |card| {
            // UI Automation selects the radio directly, even if its center is clipped.
            card.on_a11y_action(gpui::accesskit::Action::Click, move |_, window, cx| {
                click(&ClickEvent::default(), window, cx);
            })
        })
        .aria_toggled(if selected {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .aria_selected(selected)
        .flex_col()
        .items_stretch()
        .justify_start()
        .gap(px(5.))
        .p_0()
        .pb(px(5.))
        .overflow_hidden()
        .rounded(px(metrics::BUTTON_RADIUS))
        .border_1()
        .border_color(if selected {
            colors.accent
        } else {
            colors.border
        })
        .bg(gpui::transparent_black())
        .child(
            div()
                .border_b_1()
                .border_color(colors.border)
                .child(picture),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .child(radio_circle(selected, colors))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .line_height(px(16.))
                        .child(gpui::Text::new_inaccessible(label)),
                ),
        )
}

/// Severity of a [`banner`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BannerKind {
    Info,
    Error,
}

/// Desktop's dialog banner: a tinted, bordered message with an icon, shown at the top of a
/// dialog body for progress, warnings and inline errors.
pub(crate) fn banner(
    id: impl Into<ElementId>,
    message: impl Into<SharedString>,
    kind: BannerKind,
    colors: Palette,
) -> Stateful<Div> {
    let message = message.into();
    let (tint, icon) = match kind {
        BannerKind::Info => (colors.accent, Octicon::INFO),
        BannerKind::Error => (colors.alert, Octicon::STOP),
    };
    div()
        .id(id)
        .role(if kind == BannerKind::Error {
            Role::Alert
        } else {
            Role::Status
        })
        .aria_label(message.clone())
        .flex()
        .items_start()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(px(metrics::BUTTON_RADIUS))
        .border_1()
        .border_color(tint.opacity(0.5))
        .bg(tint.opacity(0.1))
        .text_color(colors.text)
        .child(octicon(icon, tint))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(gpui::Text::new_inaccessible(message)),
        )
}

/// A form row: a label above its control, with an optional muted description below,
/// following Desktop's `TextBox` and `Select` layout.
/// Desktop's TextBox and Select labels are normal weight.
pub(crate) fn field(label: &'static str, colors: Palette) -> Div {
    div().flex().flex_col().gap_1().child(
        div()
            .text_color(colors.text)
            .child(gpui::Text::new_inaccessible(label.into())),
    )
}

/// A section heading inside a dialog, like the headings in Desktop's Repository Settings.
pub(crate) fn section_heading(label: &'static str, colors: Palette) -> Div {
    div()
        .flex_none()
        .pb_1()
        .border_b_1()
        .border_color(colors.border)
        .type_strong()
        .text_color(colors.text)
        .child(gpui::Text::new_inaccessible(label.into()))
}

/// A bordered box of [`list_row`]s, as Desktop frames lists inside dialogs.
pub(crate) fn list_box(
    id: impl Into<ElementId>,
    label: &'static str,
    colors: Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::List)
        .aria_label(label)
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(metrics::BUTTON_RADIUS))
        .border_1()
        .border_color(colors.border)
        .bg(colors.background)
}

/// Muted explanatory text under a dialog field or section.
pub(crate) fn hint(text: impl Into<SharedString>, colors: Palette) -> Div {
    div()
        .type_small()
        .text_color(colors.muted)
        .child(gpui::Text::new_inaccessible(text.into()))
}

/// Desktop's path label: dimmed directory followed by the file name.
pub(crate) fn path_label(path: &str, colors: Palette) -> Div {
    let (directory, name) = match path.rfind('/') {
        Some(split) => (&path[..=split], &path[split + 1..]),
        None => ("", path),
    };
    div()
        .flex()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .when(!directory.is_empty(), |el| {
            el.child(
                div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .truncate()
                    .text_color(colors.muted)
                    .child(gpui::Text::new_inaccessible(directory.to_owned().into())),
            )
        })
        .child(
            div()
                .flex_none()
                .max_w_full()
                .truncate()
                .child(gpui::Text::new_inaccessible(name.to_owned().into())),
        )
}

/// The file-status icon Desktop shows beside a changed path.
pub(crate) fn change_status_icon(change: &desktop_core::Change, colors: Palette) -> Svg {
    use desktop_core::ChangeKind;
    let codes = [change.index, change.worktree];
    let (symbol, color) = match change.kind {
        ChangeKind::Conflicted => (Octicon::ALERT, colors.status_conflicted),
        ChangeKind::Renamed => (Octicon::DIFF_RENAMED, colors.status_renamed),
        ChangeKind::Untracked => (Octicon::DIFF_ADDED, colors.status_new),
        ChangeKind::Tracked if codes.contains(&b'D') => {
            (Octicon::DIFF_REMOVED, colors.status_deleted)
        }
        ChangeKind::Tracked if codes.contains(&b'A') || codes.contains(&b'C') => {
            (Octicon::DIFF_ADDED, colors.status_new)
        }
        ChangeKind::Tracked if codes.contains(&b'R') => {
            (Octicon::DIFF_RENAMED, colors.status_renamed)
        }
        ChangeKind::Tracked => (Octicon::DIFF_MODIFIED, colors.status_modified),
    };
    octicon(symbol, color)
}

pub fn status(
    id: &'static str,
    message: impl Into<SharedString>,
    error: bool,
    colors: Palette,
) -> Stateful<Div> {
    let message = message.into();
    status_frame(id, message.clone(), error, colors).child(gpui::Text::new_inaccessible(message))
}

/// [`status`] for work in progress, behind Desktop's turning sync icon.
pub(crate) fn loading(
    id: &'static str,
    message: impl Into<SharedString>,
    colors: Palette,
) -> Stateful<Div> {
    let message = message.into();
    status_frame(id, message.clone(), false, colors)
        .flex()
        .items_center()
        .gap(px(5.))
        .child(spinner(colors.muted))
        .child(div().min_w_0().child(gpui::Text::new_inaccessible(message)))
}

fn status_frame(
    id: &'static str,
    message: SharedString,
    error: bool,
    colors: Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(if error { Role::Alert } else { Role::Status })
        .aria_label(message)
        .text_color(if error { colors.alert } else { colors.muted })
        .a11y_synthetic_children(move |tree| {
            let node = tree.parent_node();
            node.set_live(if error {
                accesskit::Live::Assertive
            } else {
                accesskit::Live::Polite
            });
            node.set_live_atomic();
        })
}

/// Desktop's banner kinds: a completed action, work in progress, or a failure.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppBannerKind {
    Success,
    Info,
    Progress,
    Error,
}

impl AppBannerKind {
    /// Notices ending in an ellipsis describe work still running; a notice that reports a
    /// completed Git action is a success; any other notice is information.
    pub(crate) fn of_notice(message: &str, succeeded: bool) -> Self {
        // "Fetching…", or "Receiving objects… 45%".
        let message = message.trim_end();
        if message.ends_with('…') || (message.ends_with('%') && message.contains("… ")) {
            Self::Progress
        } else if succeeded {
            Self::Success
        } else {
            Self::Info
        }
    }
}

/// A banner's dismiss handler.
pub(crate) type AppBannerDismiss = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Desktop's app banner: a 30px strip under the toolbar with a coloured icon, the message,
/// optional actions and a dismiss button. It keeps `status`'s live-region semantics.
pub(crate) fn app_banner(
    id: &'static str,
    kind: AppBannerKind,
    message: impl Into<SharedString>,
    colors: Palette,
    dismiss: Option<AppBannerDismiss>,
) -> Div {
    let (icon, tint) = match kind {
        AppBannerKind::Success => (Octicon::CHECK_CIRCLE_FILL, colors.status_new),
        AppBannerKind::Info => (Octicon::INFO, colors.accent),
        AppBannerKind::Progress => (Octicon::SYNC_CLOCKWISE, colors.muted),
        AppBannerKind::Error => (Octicon::ALERT, colors.alert),
    };
    let message = message.into();
    let icon = octicon(icon, tint);
    app_banner_frame(colors)
        .child(if kind == AppBannerKind::Progress {
            motion::spin(icon)
        } else {
            icon
        })
        .child(
            status(id, message, kind == AppBannerKind::Error, colors)
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(colors.text),
        )
        .when_some(dismiss, |row, dismiss| {
            row.child(
                icon_button(
                    SharedString::from(format!("{id}-dismiss")),
                    "Dismiss this message",
                    Octicon::X,
                    true,
                    false,
                    colors,
                    dismiss,
                )
                .size(px(22.)),
            )
        })
}

fn app_banner_frame(colors: Palette) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(APP_BANNER_HEIGHT))
        .pl(px(10.))
        .pr(px(4.))
        .border_b_1()
        .border_color(colors.border)
}

/// `$banner-height`.
const APP_BANNER_HEIGHT: f32 = 30.;

/// Desktop's `banner` transition around an [`app_banner`]: it opens and then its content
/// fades in, and it fades out and then closes.
pub(crate) fn banner_transition(
    id: &'static str,
    banner: Option<(SharedString, gpui::AnyElement)>,
    colors: Palette,
) -> impl IntoElement {
    use motion::Phase;
    const OPEN: Motion = Motion::new(300, motion::EASE_IN_OUT);
    const APPEAR: Motion = Motion::new(200, motion::EASE_IN).after(300);
    const CLOSE: Motion = Motion::new(225, motion::EASE_IN_OUT).after(175);
    const FADE: Motion = Motion::new(175, motion::EASE_IN);
    motion::presence(
        id,
        banner,
        APPEAR.total(),
        CLOSE.total(),
        move |message| {
            app_banner_frame(colors)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .pl(px(metrics::ICON_SIZE + 8.))
                        .child(gpui::Text::new_inaccessible(message.clone())),
                )
                .into_any_element()
        },
        |banner, phase| {
            let (height, opacity) = match phase {
                Phase::Entering(time) => (OPEN.at(time), APPEAR.at(time)),
                Phase::Leaving(time) => (1. - CLOSE.at(time), 1. - FADE.at(time)),
            };
            div()
                .flex_none()
                .when(height < 1., |strip| {
                    strip.h(px(APP_BANNER_HEIGHT * height)).overflow_hidden()
                })
                .opacity(opacity)
                .child(banner)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FNV-1a over Desktop's token sources with line endings normalized. When this fails,
    /// Desktop's colours changed: compare the SCSS diff with `Palette` and update the hash.
    const TOKEN_SOURCES: [&str; 2] = ["_variables.scss", "themes/_dark.scss"];
    const TOKEN_SOURCES_HASH: u64 = 0xd15c5e616aae80b6;

    #[test]
    fn palette_selects_desktop_tokens_per_theme() {
        let c = |value: u32| -> Hsla { gpui::rgb(value).into() };
        // `_variables.scss` (light) and `themes/_dark.scss`.
        let light = Palette::new(false, false);
        assert_eq!(light.background, c(primer::WHITE));
        assert_eq!(light.diff_delete, c(primer::RED_000));
        assert_eq!(light.diff_hunk, c(primer::BLUE_000));
        assert_eq!(light.ref_background, c(primer::BLUE_000));
        let dark = Palette::new(true, false);
        assert_eq!(dark.background, c(primer::GRAY_900));
        assert_eq!(dark.text, c(primer::GRAY_100));
        assert_eq!(dark.ref_background, c(primer::GRAY_700));
        assert_eq!(dark.badge, c(primer::GRAY_600));
        assert_eq!(light.badge, c(primer::GRAY_200));
        // High contrast ignores the dark flag and keeps its own colours.
        let contrast = Palette::new(false, true);
        assert_eq!(contrast.background, Palette::new(true, true).background);
        assert_ne!(contrast.background, light.background);
        assert_ne!(contrast.background, dark.background);
    }

    #[test]
    fn palette_tokens_track_desktop_scss() {
        let styles = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../app/styles");
        if !styles.is_dir() {
            return; // Building outside the Desktop checkout.
        }
        let mut hash: u64 = 0xcbf29ce484222325;
        for source in TOKEN_SOURCES {
            let text = std::fs::read_to_string(styles.join(source))
                .unwrap()
                .replace("\r\n", "\n");
            for byte in text.bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
            }
        }
        assert_eq!(
            hash, TOKEN_SOURCES_HASH,
            "Desktop's SCSS tokens changed: review Palette in controls.rs, then record {hash:#x}"
        );
    }

    #[test]
    fn octicon_assets_render_known_symbols() {
        let svg = load_asset(&Octicon::REPO.path()).expect("repo symbol");
        let svg = std::str::from_utf8(&svg).unwrap();
        assert!(svg.starts_with("<svg") && svg.contains("<path") && svg.ends_with("</svg>"));
        let flipped = load_asset(&Octicon::SYNC_CLOCKWISE.path()).expect("flipped symbol");
        let flipped = std::str::from_utf8(&flipped).unwrap();
        assert!(flipped.contains("matrix(-1 0 0 1 16 0)") && flipped.ends_with("</g></svg>"));
        assert!(load_asset("octicons/not-a-symbol.svg").is_none());
        assert!(load_asset(&Octicon::ADD_AUTHOR.path()).is_some());
        assert!(load_asset(BRAND_LOGO).is_some_and(|svg| svg.starts_with(b"<svg")));
        assert!(load_asset(CANCEL_ICON).is_some_and(|svg| svg.starts_with(b"<svg")));
        assert!(app_icon().is_some(), "octorust.ico holds a PNG image");
        assert_eq!(list_assets().len(), octicons_generated::SYMBOLS.len());
    }

    #[test]
    fn themes_keep_text_readable() {
        fn luminance(color: Hsla) -> f32 {
            let rgba = color.to_rgb();
            let channel = |v: f32| {
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(rgba.r) + 0.7152 * channel(rgba.g) + 0.0722 * channel(rgba.b)
        }
        fn contrast(a: Hsla, b: Hsla) -> f32 {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        }
        for (dark, high) in [(false, false), (true, false), (true, true)] {
            let p = Palette::new(dark, high);
            assert!(contrast(p.text, p.background) >= 7.0);
            assert!(contrast(p.text, p.surface) >= 7.0);
            assert!(contrast(p.toolbar_text, p.toolbar) >= 7.0);
            assert!(contrast(p.button_text, p.button) >= 4.5);
            assert!(contrast(p.muted, p.background) >= 3.0);
            for (index, line) in p.graph.into_iter().enumerate() {
                for behind in [p.background, p.hover, p.selected] {
                    let contrast = contrast(line, behind);
                    assert!(contrast >= 3.0, "graph line {index}: {contrast}");
                }
            }
        }
    }
}
