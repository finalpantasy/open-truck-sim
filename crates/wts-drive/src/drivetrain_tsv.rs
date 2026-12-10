//! Oracle table reader for the drivetrain tests (test builds only).

/// One tab-separated table: a header row, then number rows. Cells that do not
/// parse as numbers read as NaN.
pub struct Table {
    pub head: Vec<String>,
    pub rows: Vec<Vec<f32>>,
    /// The cells as written, for integer ids that f32 cannot hold (type hashes).
    pub raw: Vec<Vec<String>>,
}

impl Table {
    pub fn parse(text: &str) -> Table {
        let mut lines = text.lines();
        let head = lines.next().unwrap_or("").split('\t').map(str::to_string).collect();
        let rows = lines.filter(|l| !l.is_empty()).map(|l| l.split('\t').map(|c| c.trim().parse().unwrap_or(f32::NAN)).collect()).collect();
        let raw = text.lines().skip(1).filter(|l| !l.is_empty()).map(|l| l.split('\t').map(|c| c.trim().to_string()).collect()).collect();
        Table { head, rows, raw }
    }

    /// Integer id of row `i`, column index `col`, parsed as u64 (never through f32).
    pub fn id(&self, i: usize, col: usize) -> u64 {
        self.raw[i][col].parse().unwrap_or_else(|_| panic!("row {i} column {col} is not an id"))
    }

    /// Column index of the first header called `name`.
    pub fn col(&self, name: &str) -> usize {
        self.head.iter().position(|h| h == name).unwrap_or_else(|| panic!("no column {name}"))
    }
}

/// Close within `tol` of the larger magnitude (relative) or `tol` absolute below 1.
pub fn near(a: f32, b: f32, tol: f32) -> bool {
    (a - b).abs() <= tol * a.abs().max(b.abs()).max(1.0)
}
