//! A graph row's lines and dot.

use super::ROW;
use desktop_core::{GraphLine, GraphRow};
use gpui::{
    BorderStyle, Bounds, Hsla, IntoElement, PathBuilder, Pixels, Point, Styled, Window, canvas,
    point, px, quad, size,
};

const COLUMN: f32 = 12.;
/// Before the first column's middle, and after the last one's.
const MARGIN: f32 = 10.;
const VISIBLE_COLUMNS: usize = 8;
const LINE: f32 = 2.;
const EMPHASIZED_LINE: f32 = 3.;
const DOT: f32 = 4.;
const RING: f32 = 6.5;

/// The width the lines take, at most eight columns.
pub(super) fn width(columns: usize) -> f32 {
    full_width(columns.clamp(1, VISIBLE_COLUMNS))
}

fn full_width(columns: usize) -> f32 {
    2. * MARGIN + (columns.max(1) - 1) as f32 * COLUMN
}

pub(super) fn clamp(sideways: f32, columns: usize) -> f32 {
    sideways.clamp(0., full_width(columns) - width(columns))
}

/// What is left out at the left, in whole columns so that no dot is cut in half.
fn offset(sideways: f32, columns: usize) -> f32 {
    (clamp(sideways, columns) / COLUMN).round() * COLUMN
}

/// The sideways position nearest to `sideways` that shows a column.
pub(super) fn reveal(sideways: f32, column: u32, columns: usize) -> f32 {
    let x = column as f32 * COLUMN;
    let sideways = sideways.clamp((x + 2. * MARGIN - width(columns)).min(x), x);
    clamp(sideways, columns)
}

/// The line in the column at `x`, measured from the lines' left edge.
pub(super) fn line_at(row: &GraphRow, x: f32, sideways: f32, columns: usize) -> Option<&GraphLine> {
    let column = ((x + offset(sideways, columns) - MARGIN) / COLUMN).round();
    if column < 0. {
        return None;
    }
    let column = column as u32;
    if row.column == column {
        return Some(&row.line);
    }
    row.through
        .iter()
        .chain(&row.joins)
        .map(|(column, line)| (*column, line))
        .chain(row.merges.iter().map(|(column, line, _)| (*column, line)))
        .find(|(candidate, _)| *candidate == column)
        .map(|(_, line)| &**line)
}

pub(super) struct RowDrawing {
    pub(super) row: GraphRow,
    pub(super) sideways: f32,
    pub(super) columns: usize,
    pub(super) checked_out: bool,
    /// The line under the pointer; the others step back.
    pub(super) emphasized: Option<u32>,
    /// One colour for everything.
    pub(super) single: Option<Hsla>,
    pub(super) colors: [Hsla; 8],
    pub(super) text: Hsla,
    pub(super) muted: Hsla,
    pub(super) background: Hsla,
}

impl RowDrawing {
    pub(super) fn element(self) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| self.paint(bounds, window),
        )
        .size_full()
    }

    fn color(&self, line: &GraphLine) -> Hsla {
        let color = self
            .single
            .unwrap_or(self.colors[usize::from(line.color) % self.colors.len()]);
        match self.emphasized {
            Some(id) if id != line.id => color.opacity(0.35),
            _ => color,
        }
    }

    fn line_width(&self, line: &GraphLine) -> f32 {
        if self.emphasized == Some(line.id) {
            EMPHASIZED_LINE
        } else {
            LINE
        }
    }

    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let sideways = offset(self.sideways, self.columns);
        let at = |column: u32, y: f32| {
            bounds.origin + point(px(MARGIN + column as f32 * COLUMN - sideways), px(y))
        };
        let shown = |column: u32| {
            let x = f32::from(at(column, 0.).x - bounds.origin.x);
            (0. ..=f32::from(bounds.size.width)).contains(&x)
        };
        let middle = ROW / 2.;
        let row = &self.row;
        let mut vertical = |column: u32, from: f32, to: f32, line: &GraphLine| {
            if shown(column) {
                let width = self.line_width(line);
                window.paint_quad(gpui::fill(
                    Bounds::new(
                        at(column, from) - point(px(width / 2.), px(0.)),
                        size(px(width), px(to - from)),
                    ),
                    self.color(line),
                ));
            }
        };
        for (column, line) in &row.through {
            vertical(*column, 0., ROW, line);
        }
        if row.enters {
            vertical(row.column, 0., middle, &row.line);
        }
        if row.leaves {
            vertical(row.column, middle, ROW, &row.line);
        }
        let dot = at(row.column, middle);
        let mut curve = |end: Point<Pixels>, line: &GraphLine| {
            let mut path = PathBuilder::stroke(px(self.line_width(line)));
            path.move_to(end);
            path.curve_to(dot, point(end.x, dot.y));
            if let Ok(path) = path.build() {
                window.paint_path(path, self.color(line));
            }
        };
        for (column, line) in &row.joins {
            curve(at(*column, 0.), line);
        }
        for (column, line, _) in &row.merges {
            curve(at(*column, ROW), line);
        }

        let mut circle = |radius: f32, fill: Hsla, border: f32, color: Hsla| {
            window.paint_quad(quad(
                Bounds::centered_at(dot, size(px(2. * radius), px(2. * radius))),
                px(radius),
                fill,
                px(border),
                color,
                BorderStyle::Solid,
            ));
        };
        let color = self.color(&row.line);
        // Out of view, only its curves are drawn.
        if shown(row.column) {
            if self.checked_out {
                circle(RING, self.background, 1.5, self.text);
            }
            if row.merge {
                circle(DOT, self.background, LINE, color);
            } else {
                circle(DOT, color, 0., color);
            }
        }

        // Small marks where this row's lines go on out of sight.
        let width = f32::from(bounds.size.width);
        let hidden = |left: bool| {
            row.through
                .iter()
                .chain(&row.joins)
                .map(|(column, _)| *column)
                .chain(row.merges.iter().map(|(column, _, _)| *column))
                .chain([row.column])
                .any(|column| {
                    let x = f32::from(at(column, 0.).x - bounds.origin.x);
                    if left { x < 0. } else { x > width }
                })
        };
        for (hidden, x, back) in [(hidden(true), 1., 3.), (hidden(false), width - 1., -3.)] {
            if hidden {
                let corner = |x: f32, y: f32| bounds.origin + point(px(x), px(middle + y));
                let mut mark = PathBuilder::stroke(px(1.));
                mark.move_to(corner(x + back, -4.));
                mark.line_to(corner(x, 0.));
                mark.line_to(corner(x + back, 4.));
                if let Ok(mark) = mark.build() {
                    window.paint_path(mark, self.muted);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selected_column_scrolls_into_view_and_no_further() {
        assert_eq!(width(1), 20.);
        assert_eq!(width(30), width(VISIBLE_COLUMNS));
        assert_eq!(reveal(0., 7, 30), 0.);
        assert_eq!(reveal(0., 8, 30), COLUMN);
        assert_eq!(reveal(200., 3, 30), 3. * COLUMN);
        assert_eq!(reveal(0., 29, 30), clamp(f32::MAX, 30));
        assert_eq!(reveal(50., 2, 3), 0.);
    }
}
