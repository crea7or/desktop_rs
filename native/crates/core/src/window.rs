use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const DEFAULT: Self = Self {
        x: 0,
        y: 0,
        width: 1100,
        height: 720,
    };

    fn overlap(self, other: Self) -> i64 {
        let x = i64::from(self.x.max(other.x));
        let y = i64::from(self.y.max(other.y));
        let right = (i64::from(self.x) + i64::from(self.width))
            .min(i64::from(other.x) + i64::from(other.width));
        let bottom = (i64::from(self.y) + i64::from(self.height))
            .min(i64::from(other.y) + i64::from(other.height));
        (right - x).max(0) * (bottom - y).max(0)
    }

    pub fn restore(self, displays: &[Self]) -> Self {
        let Some(primary) = displays.first().copied() else {
            return Self::DEFAULT;
        };
        let display = displays
            .iter()
            .copied()
            .max_by_key(|display| self.overlap(*display))
            .filter(|display| self.overlap(*display) > 0)
            .unwrap_or(primary);
        let width = self.width.clamp(720.min(display.width), display.width);
        let height = self.height.clamp(480.min(display.height), display.height);
        let (x, y) = if self.overlap(display) == 0 {
            (
                display.x + (display.width - width) / 2,
                display.y + (display.height - height) / 2,
            )
        } else {
            (
                self.x
                    .clamp(display.x, display.x.saturating_add(display.width - width)),
                self.y
                    .clamp(display.y, display.y.saturating_add(display.height - height)),
            )
        };
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Desktop's smallest sidebar: the history tab's branch filter placeholder still fits.
pub const SIDEBAR_MIN: i32 = 220;
/// Desktop's default branch and push/pull button widths, which the sidebar leaves room for.
const TOOLBAR_BUTTONS_MIN: i32 = 230 + 230;

/// Desktop's sidebar constraint: at least 220px, and no wider than the window less the
/// branch and push/pull buttons' default widths.
pub fn sidebar_width(requested: i32, window: i32) -> i32 {
    requested.clamp(
        SIDEBAR_MIN,
        window.saturating_sub(TOOLBAR_BUTTONS_MIN).max(SIDEBAR_MIN),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_monitor_restores_on_primary_and_splitter_leaves_content_space() {
        let primary = Rect {
            x: -1920,
            y: 0,
            width: 1920,
            height: 1040,
        };
        let old = Rect {
            x: 2880,
            y: -200,
            width: 1280,
            height: 900,
        };
        let restored = old.restore(&[primary]);
        assert_eq!(
            restored,
            Rect {
                x: -1600,
                y: 70,
                width: 1280,
                height: 900
            }
        );
        assert_eq!(old.restore(&[primary, old]), old);
        assert_eq!(sidebar_width(500, 720), 260);
        assert_eq!(sidebar_width(-10, 1000), 220);
        assert_eq!(sidebar_width(900, 1920), 900);
        assert_eq!(sidebar_width(400, 600), 220);
    }
}
