//! The package as data: every table (streams included) and the summary information, read once through
//! `perfy_win::msi` (read-only), then checked by pure functions.

use perfy_win::msi::{Database, Field, SummaryValue, Table};
use std::collections::BTreeMap;

/// Summary-information properties the lint reads (`PID_*`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// PID_TEMPLATE (7): platform and languages.
    pub template: String,
    /// PID_REVNUMBER (9): the package code.
    pub package_code: String,
    /// PID_PAGECOUNT (14): the minimum installer version.
    pub page_count: i32,
    /// PID_WORDCOUNT (15): source type flags.
    pub word_count: i32,
    /// PID_SECURITY (19).
    pub security: i32,
}

/// The whole package.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Package {
    pub tables: BTreeMap<String, Table>,
    pub summary: Summary,
}

fn text(v: SummaryValue) -> String {
    match v {
        SummaryValue::Text(t) => t,
        SummaryValue::Int(i) => i.to_string(),
        _ => String::new(),
    }
}

fn int(v: SummaryValue) -> i32 {
    match v {
        SummaryValue::Int(i) => i,
        _ => -1,
    }
}

impl Package {
    /// Reads `path` (opened read-only).
    pub fn load(path: &str) -> Result<Package, String> {
        let db = Database::open_readonly(path).map_err(|e| format!("{path}: {e}"))?;
        let mut tables = BTreeMap::new();
        for name in db.tables().map_err(|e| e.to_string())? {
            // `_Streams` and the other system tables are not in `_Tables`; every listed table is read.
            let table = db.table(&name).map_err(|e| format!("table {name}: {e}"))?;
            tables.insert(name, table);
        }
        let get = |id: u32| db.summary(id).map_err(|e| format!("summary {id}: {e}"));
        let summary = Summary {
            template: text(get(7)?),
            package_code: text(get(9)?),
            page_count: int(get(14)?),
            word_count: int(get(15)?),
            security: int(get(19)?),
        };
        Ok(Package { tables, summary })
    }

    /// The rows of `table` (none when the table is absent).
    pub fn rows(&self, table: &str) -> &[Vec<Field>] {
        self.tables.get(table).map_or(&[], |t| t.rows.as_slice())
    }

    /// The text of column `column` of `row` in `table` (`""` when absent or null).
    pub fn cell(&self, table: &str, row: &[Field], column: &str) -> String {
        self.tables
            .get(table)
            .and_then(|t| t.columns.iter().position(|c| c == column))
            .and_then(|i| row.get(i))
            .map(Field::text)
            .unwrap_or_default()
    }

    /// The integer of column `column` (`None` when absent, null or not an integer).
    pub fn int(&self, table: &str, row: &[Field], column: &str) -> Option<i32> {
        self.tables
            .get(table)
            .and_then(|t| t.columns.iter().position(|c| c == column))
            .and_then(|i| row.get(i))
            .and_then(|f| match f {
                Field::Int(v) => Some(*v),
                _ => None,
            })
    }

    /// The first row of `table` whose `column` equals `value`.
    pub fn find(&self, table: &str, column: &str, value: &str) -> Option<&Vec<Field>> {
        self.rows(table)
            .iter()
            .find(|r| self.cell(table, r, column) == value)
    }

    /// The property `name` of the Property table.
    pub fn property(&self, name: &str) -> Option<String> {
        self.find("Property", "Property", name)
            .map(|r| self.cell("Property", r, "Value"))
    }
}
