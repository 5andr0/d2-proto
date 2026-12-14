use std::collections::HashMap;

/// A tab-separated table with its rows in file order.
pub struct Table {
    pub name: String,
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
    col: HashMap<String, usize>,
}

impl Table {
    pub fn parse(name: &str, data: &[u8]) -> Self {
        let text = String::from_utf8_lossy(data);
        let mut lines = text.split('\n').map(|line| line.trim_end_matches('\r'));
        let header: Vec<_> = lines
            .next()
            .unwrap_or_default()
            .split('\t')
            .map(str::to_string)
            .collect();
        let mut col = HashMap::new();
        for (index, name) in header.iter().enumerate() {
            col.entry(name.to_ascii_lowercase()).or_insert(index);
        }
        let rows = lines
            .filter(|line| !line.is_empty())
            .map(|line| line.split('\t').map(str::to_string).collect())
            .collect();
        Self {
            name: name.to_string(),
            header,
            rows,
            col,
        }
    }

    pub fn col(&self, name: &str) -> Option<usize> {
        self.col.get(&name.to_ascii_lowercase()).copied()
    }

    pub fn get<'a>(&self, row: &'a [String], name: &str) -> &'a str {
        self.col(name)
            .and_then(|index| row.get(index))
            .map_or("", String::as_str)
    }

    pub fn int(&self, row: &[String], name: &str) -> i64 {
        self.get(row, name).trim().parse().unwrap_or(0)
    }

    /// Rows the engine compiles into records. An Expansion marker is not a record.
    pub fn records(&self) -> Vec<&Vec<String>> {
        self.rows
            .iter()
            .filter(|row| row.first().is_none_or(|cell| cell != "Expansion"))
            .collect()
    }
}
