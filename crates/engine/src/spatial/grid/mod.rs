//! Uniform-grid geometry: world-to-cell mapping, rings and cell distances.

use std::fmt;

mod rect;

pub use rect::CellRect;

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
    ///
    /// Computed in `i128` and saturated at [`i64::MAX`], so extreme
    /// coordinates (for example `pos` at `i32::MIN` with a large cell size)
    /// cannot overflow, and the result is still safe to compare against any
    /// radius bound.
    pub fn cell_distance_sq(&self, pos: (i32, i32), cx: i32, cy: i32) -> i64 {
        let cell_size = i128::from(self.cell_size);
        let left = i128::from(cx) * cell_size;
        let top = i128::from(cy) * cell_size;
        let dx = axis_distance(i128::from(pos.0), left, left + cell_size - 1);
        let dy = axis_distance(i128::from(pos.1), top, top + cell_size - 1);
        saturate(saturating_hypot(dx, dy))
    }

    /// Like [`Grid::cell_distance_sq`], for fixed-point coordinates in
    /// [`SUBTILE`]ths of a world unit.
    ///
    /// Also computed in `i128` and saturated at [`i64::MAX`]: the fixed-point
    /// scale is [`SUBTILE`] times larger, so the intermediate products are the
    /// ones that overflow first.
    pub fn cell_distance_fixed_sq(&self, fx: i32, fy: i32, cx: i32, cy: i32) -> i64 {
        let scale = i128::from(self.cell_size) * i128::from(SUBTILE);
        let left = i128::from(cx) * scale;
        let top = i128::from(cy) * scale;
        let right = left + scale - 1;
        let bottom = top + scale - 1;
        let dx = axis_distance(i128::from(fx), left, right);
        let dy = axis_distance(i128::from(fy), top, bottom);
        saturate(saturating_hypot(dx, dy))
    }

    /// Visits every in-grid cell of the Chebyshev ring `ring` around
    /// `(cx, cy)`, in a fixed order. Ring 0 is the centre cell; a larger ring
    /// visits its top row, then its bottom row, then its left and right
    /// columns (the corners belong to the rows).
    ///
    /// Rings that cannot intersect the grid are skipped, so an absurd `ring`
    /// (up to `i32::MAX`), a centre far outside the grid or a thin huge grid is
    /// cheap instead of a multi-billion iteration loop. Inside a visited ring
    /// only rows and columns that intersect the grid are walked.
    pub fn for_each_cell_in_ring(&self, cx: i32, cy: i32, ring: i32, mut visit: impl FnMut(usize)) {
        let cells_w = i64::from(self.cells_w);
        let cells_h = i64::from(self.cells_h);
        let cx = i64::from(cx);
        let cy = i64::from(cy);
        let ring = i64::from(ring.max(0));

        // Chebyshev distance from the centre to the grid rectangle: the
        // smallest ring that can touch the grid.
        let gap_x = if cx < 0 {
            -cx
        } else if cx >= cells_w {
            cx - (cells_w - 1)
        } else {
            0
        };
        let gap_y = if cy < 0 {
            -cy
        } else if cy >= cells_h {
            cy - (cells_h - 1)
        } else {
            0
        };
        // Chebyshev distance to the farthest grid corner: the largest ring
        // that can still touch the grid.
        let far_x = cx.abs().max((cx - (cells_w - 1)).abs());
        let far_y = cy.abs().max((cy - (cells_h - 1)).abs());
        if ring < gap_x.max(gap_y) || ring > far_x.max(far_y) {
            return;
        }

        if ring == 0 {
            // The guard above proves the centre is inside the grid.
            visit(self.cell_offset(cx as i32, cy as i32));
            return;
        }

        // Top and bottom rows, clipped to the grid's columns. An out-of-grid
        // row is skipped whole, so a thin huge grid stays cheap.
        let x_start = (cx - ring).max(0);
        let x_end = (cx + ring).min(cells_w - 1);
        if x_start <= x_end {
            for y in [cy - ring, cy + ring] {
                if y >= 0 && y < cells_h {
                    for x in x_start..=x_end {
                        visit(self.cell_offset(x as i32, y as i32));
                    }
                }
            }
        }

        // Left and right columns without the corners the rows already
        // emitted. An out-of-grid column is skipped whole.
        let y_start = (cy - ring + 1).max(0);
        let y_end = (cy + ring - 1).min(cells_h - 1);
        if y_start <= y_end {
            for x in [cx - ring, cx + ring] {
                if x >= 0 && x < cells_w {
                    for y in y_start..=y_end {
                        visit(self.cell_offset(x as i32, y as i32));
                    }
                }
            }
        }
    }
}

/// Distance from `value` to the inclusive interval `[lo, hi]` (i128 maths so
/// extreme coordinates cannot overflow).
fn axis_distance(value: i128, lo: i128, hi: i128) -> i128 {
    if value < lo {
        lo - value
    } else if value > hi {
        value - hi
    } else {
        0
    }
}

/// Saturates a squared distance to [`i64::MAX`].
///
/// The inputs are non-negative, so saturation is monotone: `i64::MAX` means
/// "at least this far", which still compares correctly against any bound that
/// fits in `i64`.
fn saturate(distance_sq: i128) -> i64 {
    i64::try_from(distance_sq).unwrap_or(i64::MAX)
}

/// `dx * dx + dy * dy` in `i128`, saturating at `i128::MAX`.
///
/// `i128` alone is not enough for the widest grid/cell combinations (`dx` can
/// exceed 2^63 and its square 2^126), so each operation saturates.
fn saturating_hypot(dx: i128, dy: i128) -> i128 {
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}
