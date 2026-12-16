//! Uniform-grid geometry: world-to-cell mapping, rings and cell distances.

use std::fmt;

/// Number of sub-tile units in one world unit for the fixed-point helpers.
///
/// The simulation stores sub-tile positions as integers scaled by this value
/// (so 16 means "1/16 of a world unit"), which keeps distance comparisons exact
/// without floating point.
pub const SUBTILE: i32 = 16;

/// Largest number of cells a [`Grid`] may have.
///
/// Cell coordinates are `i32`, so a grid can never address more than
/// `i32::MAX` cells. Keeping the bound makes `cells_w * cells_h` and every
/// row-major index fit in a `usize` on both 32-bit and 64-bit targets, so the
/// behaviour is platform independent.
pub const MAX_CELLS: usize = i32::MAX as usize;

/// Why a [`Grid`] could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridError {
    /// The requested dimensions would need more than [`MAX_CELLS`] cells.
    TooManyCells {
        /// Cells along the X axis.
        cells_w: i64,
        /// Cells along the Y axis.
        cells_h: i64,
    },
}

impl fmt::Display for GridError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyCells { cells_w, cells_h } => write!(
                f,
                "grid of {cells_w} x {cells_h} cells exceeds the {} cell limit",
                MAX_CELLS
            ),
        }
    }
}

impl std::error::Error for GridError {}

/// Geometry of a uniform grid of square cells over a world rectangle.
///
/// The grid is row-major: cell index `cy * width_cells + cx`. World
/// coordinates outside the rectangle are clamped to the nearest cell, so
/// callers never have to bounds-check before indexing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    width: i32,
    height: i32,
    cell_size: i32,
    cells_w: i32,
    cells_h: i32,
}

impl Grid {
    /// A grid covering `width` x `height` world units with cells of
    /// `cell_size` units (all dimensions are clamped to at least one).
    ///
    /// # Errors
    ///
    /// Returns [`GridError::TooManyCells`] when the resulting cell count would
    /// exceed [`MAX_CELLS`] (for example `Grid::new(i32::MAX, i32::MAX, 1)`).
    pub fn new(width: i32, height: i32, cell_size: i32) -> Result<Self, GridError> {
        let cell_size = cell_size.max(1);
        let width = width.max(1);
        let height = height.max(1);
        // Compute in i64 so neither the rounding-up addition nor the product
        // can overflow before the range check.
        let cell = i64::from(cell_size);
        let cells_w = (i64::from(width) + cell - 1) / cell;
        let cells_h = (i64::from(height) + cell - 1) / cell;
        let cells = cells_w.saturating_mul(cells_h);
        if cells > MAX_CELLS as i64 {
            return Err(GridError::TooManyCells { cells_w, cells_h });
        }
        Ok(Self {
            width,
            height,
            cell_size,
            // `cells <= MAX_CELLS = i32::MAX` bounds each dimension.
            cells_w: cells_w as i32,
            cells_h: cells_h as i32,
        })
    }

    /// World width covered by the grid.
    pub fn width(&self) -> i32 {
        self.width
    }

    /// World height covered by the grid.
    pub fn height(&self) -> i32 {
        self.height
    }

    /// Side length of one cell in world units.
    pub fn cell_size(&self) -> i32 {
        self.cell_size
    }

    /// Number of cells along the X axis.
    pub fn cells_w(&self) -> i32 {
        self.cells_w
    }

    /// Number of cells along the Y axis.
    pub fn cells_h(&self) -> i32 {
        self.cells_h
    }

    /// Total number of cells.
    pub fn cell_count(&self) -> usize {
        // `new` guarantees the product is at most `MAX_CELLS`.
        self.cells_w as usize * self.cells_h as usize
    }

    /// Row-major index of the cell containing world point `(x, y)`.
    pub fn cell_index(&self, x: i32, y: i32) -> usize {
        let (cx, cy) = self.cell_coords(x, y);
        self.cell_offset(cx, cy)
    }

    /// Index of cell `(cx, cy)` (clamped to the grid).
    pub fn cell_offset(&self, cx: i32, cy: i32) -> usize {
        let cx = cx.clamp(0, self.cells_w - 1) as usize;
        let cy = cy.clamp(0, self.cells_h - 1) as usize;
        // Both factors are bounded by `MAX_CELLS`, so the product fits.
        cy * self.cells_w as usize + cx
    }

    /// Cell coordinates containing world point `(x, y)`, clamped to the grid.
    pub fn cell_coords(&self, x: i32, y: i32) -> (i32, i32) {
        if self.cell_size == 1 {
            // The common one-tile-cell case: `div_euclid(1)` is the identity,
            // so skip the two runtime divisions on the broadphase hot path.
            return (x.clamp(0, self.cells_w - 1), y.clamp(0, self.cells_h - 1));
        }
        (
            x.div_euclid(self.cell_size).clamp(0, self.cells_w - 1),
            y.div_euclid(self.cell_size).clamp(0, self.cells_h - 1),
        )
    }

    /// Cell coordinates of a row-major cell index.
    ///
    /// Out-of-range indices are clamped to the last cell, so this never
    /// truncates or panics, whatever the platform's `usize` width.
    pub fn cell_xy(&self, cell: usize) -> (i32, i32) {
        let cells_w = self.cells_w as usize;
        let cell = cell.min(self.cell_count() - 1);
        ((cell % cells_w) as i32, (cell / cells_w) as i32)
    }

    /// Whether `(cx, cy)` is inside the grid.
    pub fn contains_cell(&self, cx: i32, cy: i32) -> bool {
        cx >= 0 && cy >= 0 && cx < self.cells_w && cy < self.cells_h
    }

    /// Squared world distance from `pos` to the nearest point of cell
    /// `(cx, cy)`: zero when `pos` is inside the cell.
    pub fn cell_distance_sq(&self, pos: (i32, i32), cx: i32, cy: i32) -> i64 {
        let cell_size = i64::from(self.cell_size);
        let left = i64::from(cx) * cell_size;
        let top = i64::from(cy) * cell_size;
        let dx = axis_distance(i64::from(pos.0), left, left + cell_size - 1);
        let dy = axis_distance(i64::from(pos.1), top, top + cell_size - 1);
        dx * dx + dy * dy
    }

    /// Like [`Grid::cell_distance_sq`], for fixed-point coordinates in
    /// [`SUBTILE`]ths of a world unit.
    pub fn cell_distance_fixed_sq(&self, fx: i32, fy: i32, cx: i32, cy: i32) -> i64 {
        let scale = i64::from(self.cell_size) * i64::from(SUBTILE);
        let left = i64::from(cx) * scale;
        let top = i64::from(cy) * scale;
        let right = left + scale - 1;
        let bottom = top + scale - 1;
        let dx = axis_distance(i64::from(fx), left, right);
        let dy = axis_distance(i64::from(fy), top, bottom);
        dx * dx + dy * dy
    }

    /// Visits every in-grid cell of the Chebyshev ring `ring` around
    /// `(cx, cy)`, in a fixed order (top row, bottom row, then left/right
    /// columns). Ring 0 is the centre cell.
    ///
    /// Rings that cannot intersect the grid are skipped, so an absurd `ring`
    /// (up to `i32::MAX`) is cheap instead of a multi-billion iteration loop.
    pub fn for_each_cell_in_ring(&self, cx: i32, cy: i32, ring: i32, mut visit: impl FnMut(usize)) {
        let cells_w = i64::from(self.cells_w);
        let cells_h = i64::from(self.cells_h);
        let cx = i64::from(cx);
        let cy = i64::from(cy);
        let ring = i64::from(ring.max(0));

        // The largest Chebyshev distance from `(cx, cy)` to an in-grid cell
        // (+1 because ring `k` is exactly `k` cells away).
        let reach = cx
            .max(cells_w - 1 - cx)
            .max(cy.max(cells_h - 1 - cy))
            .max(0)
            + 1;
        if ring > reach {
            return;
        }

        let mut emit = |x: i64, y: i64| {
            if x >= 0 && y >= 0 && x < cells_w && y < cells_h {
                visit(self.cell_offset(x as i32, y as i32));
            }
        };
        if ring == 0 {
            emit(cx, cy);
            return;
        }
        for dx in -ring..=ring {
            emit(cx + dx, cy - ring);
            emit(cx + dx, cy + ring);
        }
        for dy in (-ring + 1)..ring {
            emit(cx - ring, cy + dy);
            emit(cx + ring, cy + dy);
        }
    }
}

/// Distance from `value` to the inclusive interval `[lo, hi]` (i64 maths so
/// `value - hi` cannot overflow for extreme `i32` inputs).
fn axis_distance(value: i64, lo: i64, hi: i64) -> i64 {
    if value < lo {
        lo - value
    } else if value > hi {
        value - hi
    } else {
        0
    }
}

/// An inclusive rectangle of cells, used to describe a query footprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellRect {
    min_cx: i32,
    min_cy: i32,
    max_cx: i32,
    max_cy: i32,
}

impl CellRect {
    /// A rectangle spanning `min..=max` on both axes (bounds are normalised).
    pub fn new(min_cx: i32, min_cy: i32, max_cx: i32, max_cy: i32) -> Self {
        Self {
            min_cx: min_cx.min(max_cx),
            min_cy: min_cy.min(max_cy),
            max_cx: max_cx.max(min_cx),
            max_cy: max_cy.max(min_cy),
        }
    }

    /// Whether `(cx, cy)` lies inside the rectangle.
    pub fn contains(&self, cx: i32, cy: i32) -> bool {
        cx >= self.min_cx && cx <= self.max_cx && cy >= self.min_cy && cy <= self.max_cy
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

    /// Number of cells on the X axis (saturating for a full-range rectangle).
    pub fn width(&self) -> i32 {
        self.max_cx.saturating_sub(self.min_cx).saturating_add(1)
    }

    /// Number of cells on the Y axis (saturating for a full-range rectangle).
    pub fn height(&self) -> i32 {
        self.max_cy.saturating_sub(self.min_cy).saturating_add(1)
    }

    /// Total number of cells covered, saturating at `usize::MAX`.
    pub fn area(&self) -> usize {
        (self.width().max(0) as usize).saturating_mul(self.height().max(0) as usize)
    }

    /// The part of this rectangle that lies inside `grid`.
    pub fn clamped(&self, grid: &Grid) -> Self {
        Self::new(
            self.min_cx.clamp(0, grid.cells_w() - 1),
            self.min_cy.clamp(0, grid.cells_h() - 1),
            self.max_cx.clamp(0, grid.cells_w() - 1),
            self.max_cy.clamp(0, grid.cells_h() - 1),
        )
    }
}
