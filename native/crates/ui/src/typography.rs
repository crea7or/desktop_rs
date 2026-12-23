//! Every text style the app uses: Desktop's type scale (`app/styles/_variables.scss`). Views
//! name a style; they never set a font size themselves.

use gpui::{FontWeight, Styled, px};

/// `--font-size`: body text, controls and lists.
pub const BODY: f32 = 12.;
/// `--font-size-sm`: secondary text.
const SMALL: f32 = 11.;
/// `--font-size-xs`: counters.
const MICRO: f32 = 9.;
/// `--font-size-md`: dialog and panel titles.
const TITLE: f32 = 14.;
/// `--font-size-xl`: the heading of a view that has nothing else to show.
const HEADING: f32 = 32.;
/// `--font-size-xxl`: the welcome screens.
const DISPLAY: f32 = 42.;
/// The document's line height, relative to the font size.
pub const LINE_HEIGHT: f32 = 1.5;

pub(crate) trait Typography: Styled {
    fn type_body(self) -> Self {
        self.text_size(px(BODY))
    }

    fn type_small(self) -> Self {
        self.text_size(px(SMALL))
    }

    fn type_micro(self) -> Self {
        self.text_size(px(MICRO)).type_strong()
    }

    /// `--font-weight-semibold`, at the size around it.
    fn type_strong(self) -> Self {
        self.font_weight(FontWeight::SEMIBOLD)
    }

    fn type_title(self) -> Self {
        self.text_size(px(TITLE)).type_strong()
    }

    fn type_heading(self) -> Self {
        self.text_size(px(HEADING)).font_weight(FontWeight::LIGHT)
    }

    fn type_display(self) -> Self {
        self.text_size(px(DISPLAY)).font_weight(FontWeight::LIGHT)
    }
}

impl<T: Styled> Typography for T {}
