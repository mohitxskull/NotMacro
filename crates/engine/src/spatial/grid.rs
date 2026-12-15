//! Uniform-grid geometry: world-to-cell mapping, rings and cell distances.

/// Number of sub-tile units in one world unit for the fixed-point helpers.
///
/// The simulation stores sub-tile positions as integers scaled by this value
/// (so 16 means "1/16 of a world unit"), which keeps distance comparisons exact
/// without floating point.
pub const SUBTILE: i32 = 16;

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
    /// `cell_size` units (both dimensions are clamped to at least one).
    pub fn new(width: i32, height: i32, cell_size: i32) -> Self {
        let cell_size = cell_size.max(1);
        let width = width.max(1);
        let height = height.max(1);
        let cells_w = (width.saturating_add(cell_size - 1)) / cell_size;
        let cells_h = (height.saturating_add(cell_size - 1)) / cell_size;
        Self {
            width,
            height,
            cell_size,
            cells_w: cells_w.max(1),
            cells_h: cells_h.max(1),
        }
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
        (self.cells_w * self.cells_h) as usize
    }

    /// Row-major index of the cell containing world point `(x, y)`.
    pub fn cell_index(&self, x: i32, y: i32) -> usize {
        let (cx, cy) = self.cell_coords(x, y);
        self.cell_offset(cx, cy)
    }

    /// Index of cell `(cx, cy)` (clamped to the grid).
    pub fn cell_offset(&self, cx: i32, cy: i32) -> usize {
        let cx = cx.clamp(0, self.cells_w - 1);
        let cy = cy.clamp(0, self.cells_h - 1);
        (cy * self.cells_w + cx) as usize
    }

    /// Cell coordinates containing world point `(x, y)`, clamped to the grid.
    pub fn cell_coords(&self, x: i32, y: i32) -> (i32, i32) {
        (
            x.div_euclid(self.cell_size).clamp(0, self.cells_w - 1),
            y.div_euclid(self.cell_size).clamp(0, self.cells_h - 1),
        )
    }

    /// Cell coordinates of a row-major cell index.
    pub fn cell_xy(&self, cell: usize) -> (i32, i32) {
        let cell = cell as i32;
        (cell.rem_euclid(self.cells_w), cell.div_euclid(self.cells_w))
    }

    /// Whether `(cx, cy)` is inside the grid.
    pub fn contains_cell(&self, cx: i32, cy: i32) -> bool {
        cx >= 0 && cy >= 0 && cx < self.cells_w && cy < self.cells_h
    }

    /// Squared world distance from `pos` to the nearest point of cell
    /// `(cx, cy)`: zero when `pos` is inside the cell.
    pub fn cell_distance_sq(&self, pos: (i32, i32), cx: i32, cy: i32) -> i64 {
        let left = cx * self.cell_size;
        let top = cy * self.cell_size;
        let dx = axis_distance(pos.0, left, left + self.cell_size - 1);
        let dy = axis_distance(pos.1, top, top + self.cell_size - 1);
        dx * dx + dy * dy
    }

    /// Like [`Grid::cell_distance_sq`], for fixed-point coordinates in
    /// [`SUBTILE`]ths of a world unit.
    pub fn cell_distance_fixed_sq(&self, fx: i32, fy: i32, cx: i32, cy: i32) -> i64 {
        let left = cx * self.cell_size * SUBTILE;
        let top = cy * self.cell_size * SUBTILE;
        let right = left + self.cell_size * SUBTILE - 1;
        let bottom = top + self.cell_size * SUBTILE - 1;
        let dx = axis_distance(fx, left, right);
        let dy = axis_distance(fy, top, bottom);
        dx * dx + dy * dy
    }

    /// Visits every in-grid cell of the Chebyshev ring `ring` around
    /// `(cx, cy)`, in a fixed order (top row, bottom row, then left/right
    /// columns). Ring 0 is the centre cell.
    pub fn for_each_cell_in_ring(&self, cx: i32, cy: i32, ring: i32, mut visit: impl FnMut(usize)) {
        let mut emit = |x: i32, y: i32| {
            if self.contains_cell(x, y) {
                visit(self.cell_offset(x, y));
            }
        };
        if ring <= 0 {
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

/// Distance from `value` to the inclusive interval `[lo, hi]`.
fn axis_distance(value: i32, lo: i32, hi: i32) -> i64 {
    let distance = if value < lo {
        lo - value
    } else if value > hi {
        value - hi
    } else {
        0
    };
    distance as i64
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

    /// Number of cells on the X axis.
    pub fn width(&self) -> i32 {
        self.max_cx - self.min_cx + 1
    }

    /// Number of cells on the Y axis.
    pub fn height(&self) -> i32 {
        self.max_cy - self.min_cy + 1
    }

    /// Total number of cells covered.
    pub fn area(&self) -> usize {
        (self.width().max(0) as usize) * (self.height().max(0) as usize)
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
