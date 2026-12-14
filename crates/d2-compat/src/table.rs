//! A tab-separated text table held as bytes, so that writing it back keeps every cell and line
//! ending the rules did not change.

/// The rows of a tab-separated text table, with their line endings. Row 0 is the header.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextTable {
    pub(crate) rows: Vec<Vec<Vec<u8>>>,
    pub(crate) endings: Vec<&'static [u8]>,
}

impl TextTable {
    pub fn parse(bytes: &[u8]) -> Self {
        let mut table = Self::default();
        let mut rest = bytes;
        while !rest.is_empty() {
            let (line, ending, next): (&[u8], &'static [u8], &[u8]) =
                match rest.iter().position(|&byte| byte == b'\n') {
                    Some(at) if at > 0 && rest[at - 1] == b'\r' => {
                        (&rest[..at - 1], b"\r\n", &rest[at + 1..])
                    }
                    Some(at) => (&rest[..at], b"\n", &rest[at + 1..]),
                    None => (rest, b"", &[]),
                };
            table.rows.push(
                line.split(|&byte| byte == b'\t')
                    .map(<[u8]>::to_vec)
                    .collect(),
            );
            table.endings.push(ending);
            rest = next;
        }
        table
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (row, ending) in self.rows.iter().zip(&self.endings) {
            bytes.extend_from_slice(&row.join(&b'\t'));
            bytes.extend_from_slice(ending);
        }
        bytes
    }

    /// The column whose header cell is `name`, ignoring case and surrounding blanks.
    pub fn column(&self, name: &str) -> Option<usize> {
        self.rows
            .first()?
            .iter()
            .position(|cell| cell.trim_ascii().eq_ignore_ascii_case(name.as_bytes()))
    }

    /// The columns named in `names`, if the table has all of them.
    pub fn columns(&self, names: &[&str]) -> Option<Vec<usize>> {
        names.iter().map(|name| self.column(name)).collect()
    }

    /// The header cells, without surrounding blanks.
    pub fn header(&self) -> impl Iterator<Item = &[u8]> {
        self.rows
            .first()
            .into_iter()
            .flatten()
            .map(|cell| cell.trim_ascii())
    }

    /// The number of data rows (the header excluded).
    pub fn len(&self) -> usize {
        self.rows.len().saturating_sub(1)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Cell `column` of data row `row`, without surrounding blanks; empty past the row's end.
    pub fn cell(&self, row: usize, column: usize) -> &[u8] {
        self.rows
            .get(row + 1)
            .and_then(|cells| cells.get(column))
            .map_or(&[], |cell| cell.trim_ascii())
    }

    pub fn text(&self, row: usize, column: usize) -> String {
        String::from_utf8_lossy(self.cell(row, column)).into_owned()
    }

    /// Cell `name` of data row `row`, if the table has that column.
    pub fn named(&self, row: usize, name: &str) -> Option<&[u8]> {
        self.column(name).map(|column| self.cell(row, column))
    }

    /// The key of data row `row` over `columns`: its cells joined by tabs, lower case.
    pub fn key(&self, row: usize, columns: &[usize]) -> Vec<u8> {
        let mut key = Vec::new();
        for (index, &column) in columns.iter().enumerate() {
            if index > 0 {
                key.push(b'\t');
            }
            key.extend(self.cell(row, column).iter().map(u8::to_ascii_lowercase));
        }
        key
    }

    pub(crate) fn set(&mut self, row: usize, column: usize, value: &[u8]) {
        let cells = &mut self.rows[row + 1];
        if cells.len() <= column {
            cells.resize(column + 1, Vec::new());
        }
        cells[column] = value.to_vec();
    }

    /// Keep the data rows for which `keep` is true.
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(usize) -> bool) {
        let mut kept = Vec::with_capacity(self.rows.len());
        let mut endings = Vec::with_capacity(self.rows.len());
        for (position, (row, ending)) in self.rows.drain(..).zip(self.endings.drain(..)).enumerate()
        {
            if position == 0 || keep(position - 1) {
                kept.push(row);
                endings.push(ending);
            }
        }
        self.rows = kept;
        self.endings = endings;
    }

    /// Put the data rows in the order `order` gives by row index.
    pub(crate) fn reorder(&mut self, order: &[usize]) {
        let mut rows = vec![self.rows[0].clone()];
        let mut endings = vec![self.endings[0]];
        for &row in order {
            rows.push(self.rows[row + 1].clone());
            endings.push(self.endings[row + 1]);
        }
        self.rows = rows;
        self.endings = endings;
    }

    /// Insert `cells` as data row `at`, ended like the header.
    pub(crate) fn insert_row(&mut self, at: usize, cells: Vec<Vec<u8>>) {
        let ending = self.endings[0];
        self.rows.insert(at + 1, cells);
        self.endings.insert(at + 1, ending);
    }

    /// Append a column to every row.
    pub(crate) fn add_column(&mut self, column_name: &str, values: Vec<Vec<u8>>) {
        let width = self.rows[0].len();
        self.rows[0].push(column_name.as_bytes().to_vec());
        for (row, value) in self.rows.iter_mut().skip(1).zip(values) {
            row.resize(width, Vec::new());
            row.push(value);
        }
    }

    /// Insert a column before column `at` in every row.
    pub(crate) fn insert_column(&mut self, at: usize, column_name: &str, values: Vec<Vec<u8>>) {
        let width = self.rows[0].len();
        self.rows[0].insert(at, column_name.as_bytes().to_vec());
        for (row, value) in self.rows.iter_mut().skip(1).zip(values) {
            row.resize(width, Vec::new());
            row.insert(at, value);
        }
    }

    /// Remove a column from every row.
    pub(crate) fn remove_column(&mut self, column: usize) {
        for row in &mut self.rows {
            if column < row.len() {
                row.remove(column);
            }
        }
    }

    pub(crate) fn rename_column(&mut self, column: usize, name: &str) {
        self.rows[0][column] = name.as_bytes().to_vec();
    }

    /// A row in this table's columns, holding `cells` by column name; other columns are empty.
    pub(crate) fn row_in_layout(&self, cells: &[(&str, &str)]) -> Vec<Vec<u8>> {
        self.header()
            .map(|column| {
                cells
                    .iter()
                    .find(|(name, _)| name.as_bytes().eq_ignore_ascii_case(column))
                    .map_or(Vec::new(), |(_, value)| value.as_bytes().to_vec())
            })
            .collect()
    }

    pub(crate) fn row_cells(&self, row: usize) -> Vec<Vec<u8>> {
        self.rows[row + 1].clone()
    }
}
