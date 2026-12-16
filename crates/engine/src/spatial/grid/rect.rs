//! Axis-aligned rectangles of grid cells.

use super::Grid;

/// An inclusive rectangle of cells, used to describe a query footprint.
///
/// A rectangle produced by [`CellRect::clamped`] can be empty when the original
/// rectangle lies entirely outside the grid; [`CellRect::contains`],
/// [`CellRect::width`], [`CellRect::height`] and [`CellRect::area`] then report
/// no cells, and the bounds accessors return a sentinel `(0, 0, -1, -1)` whose
/// X and Y ranges are empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellRect {
    min_cx: i32,
    min_cy: i32,
    max_cx: i32,
    max_cy: i32,
    /// Set by [`CellRect::clamped`] when the rectangle is disjoint from the
    /// grid, so clamping cannot turn it into a corner cell.
    empty: bool,
}

impl CellRect {
    /// A rectangle spanning `min..=max` on both axes (bounds are normalised).
    pub fn new(min_cx: i32, min_cy: i32, max_cx: i32, max_cy: i32) -> Self {
        Self {
            min_cx: min_cx.min(max_cx),
            min_cy: min_cy.min(max_cy),
            max_cx: max_cx.max(min_cx),
            max_cy: max_cy.max(min_cy),
            empty: false,
        }
    }

    /// Whether `(cx, cy)` lies inside the rectangle.
    pub fn contains(&self, cx: i32, cy: i32) -> bool {
        !self.empty
            && cx >= self.min_cx
            && cx <= self.max_cx
            && cy >= self.min_cy
            && cy <= self.max_cy
    }

    /// Smallest X cell.
    pub fn min_x(&self) -> i32 {
        self.min_cx
    }

    /// Smallest Y cell.
    pub fn min_y(&self) -> i32 {
        self.min_cy
    }

    /// Largest X cell.
    pub fn max_x(&self) -> i32 {
        self.max_cx
    }

    /// Largest Y cell.
    pub fn max_y(&self) -> i32 {
        self.max_cy
    }

    /// Number of cells on the X axis (0 when empty, saturating otherwise).
    pub fn width(&self) -> i32 {
        if self.empty {
            return 0;
        }
        self.max_cx.saturating_sub(self.min_cx).saturating_add(1)
    }

    /// Number of cells on the Y axis (0 when empty, saturating otherwise).
    pub fn height(&self) -> i32 {
        if self.empty {
            return 0;
        }
        self.max_cy.saturating_sub(self.min_cy).saturating_add(1)
    }

    /// Total number of cells covered (0 when empty, saturating at `usize::MAX`).
    pub fn area(&self) -> usize {
        (self.width().max(0) as usize).saturating_mul(self.height().max(0) as usize)
    }

    /// The part of this rectangle that lies inside `grid`.
    ///
    /// When the rectangle is disjoint from the grid the result is empty:
    /// clamping each endpoint independently would otherwise collapse it onto a
    /// corner cell that the original rectangle never covered.
    pub fn clamped(&self, grid: &Grid) -> Self {
        let max_cx = grid.cells_w() - 1;
        let max_cy = grid.cells_h() - 1;
        if self.empty
            || self.max_cx < 0
            || self.max_cy < 0
            || self.min_cx > max_cx
            || self.min_cy > max_cy
        {
            return Self {
                min_cx: 0,
                min_cy: 0,
                max_cx: -1,
                max_cy: -1,
                empty: true,
            };
        }
        Self {
            min_cx: self.min_cx.clamp(0, max_cx),
            min_cy: self.min_cy.clamp(0, max_cy),
            max_cx: self.max_cx.clamp(0, max_cx),
            max_cy: self.max_cy.clamp(0, max_cy),
            empty: false,
        }
    }
}
