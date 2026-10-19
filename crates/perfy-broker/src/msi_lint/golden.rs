//! The reviewed golden form of the package (architecture.md §7.8 "independent audit"): every table, its column
//! definitions and its rows as sorted text, with the values that change on every build masked (product code,
//! product version, file sizes and hashes, streams). `installer/expected/tables.txt` holds the reviewed copy;
//! any other difference fails `cargo xtask msi` until the diff is reviewed and blessed.

use super::model::Package;
use perfy_win::msi::Field;
use std::collections::BTreeMap;

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

/// The value written for one cell of `table`.`column`.
fn masked(table: &str, column: &str, field: &Field, version: &str) -> String {
    match (table, column, field) {
        (_, _, Field::Stream(_)) => "<stream>".to_owned(),
        ("File", "FileSize", _) => "<size>".to_owned(),
        ("MsiFileHash", c, _) if c.starts_with("HashPart") => "<hash>".to_owned(),
        _ => {
            let text = field.text();
            if !version.is_empty() && text == version {
                "<version>".to_owned()
            } else {
                escape(&text)
            }
        }
    }
}

/// The golden text of `package`.
pub fn render(package: &Package) -> String {
    let version = package.property("ProductVersion").unwrap_or_default();
    let mut out = String::from(
        "# Perfy MSI tables (cargo xtask msi). Masked: <version>, <product code>, <size>, <hash>, <stream>.\n",
    );
    for (name, table) in &package.tables {
        out.push_str(&format!("\n[{name}]\n"));
        let header: Vec<String> = table
            .columns
            .iter()
            .zip(&table.types)
            .map(|(c, t)| format!("{c}:{t}"))
            .collect();
        out.push_str(&format!("columns: {}\n", header.join(" | ")));
        let mut rows: Vec<String> = table
            .rows
            .iter()
            .map(|row| {
                let cells: Vec<String> = table
                    .columns
                    .iter()
                    .zip(row)
                    .map(|(column, field)| {
                        if name == "Property"
                            && column == "Value"
                            && row.first().map(Field::text).as_deref() == Some("ProductCode")
                        {
                            "<product code>".to_owned()
                        } else {
                            masked(name, column, field, &version)
                        }
                    })
                    .collect();
                format!("row: {}", cells.join(" | "))
            })
            .collect();
        rows.sort();
        for r in rows {
            out.push_str(&r);
            out.push('\n');
        }
    }
    out
}

/// The lines of each `[table]` section (the text before the first section under the empty name).
fn sections(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut current = String::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = name.to_owned();
            out.entry(current.clone()).or_default();
        } else if !line.is_empty() {
            out.entry(current.clone())
                .or_default()
                .push(line.to_owned());
        }
    }
    out
}

/// The differences between the expected and the rendered text, table by table and row by row, counting
/// repeated rows (C1-F02: a row removed from one table is reported even when another table holds the same
/// text). Each line names its table. When no row differs but the texts do (order, blank lines), one line says
/// so; an empty result means the texts are equal.
pub fn diff(expected: &str, got: &str) -> Vec<String> {
    let e = sections(expected);
    let g = sections(got);
    let mut tables: Vec<&String> = e.keys().chain(g.keys()).collect();
    tables.sort();
    tables.dedup();
    let mut out = Vec::new();
    for table in tables {
        let label = if table.is_empty() {
            "(header)".to_owned()
        } else {
            format!("[{table}]")
        };
        let mut left: Vec<&String> = e.get(table).map(|v| v.iter().collect()).unwrap_or_default();
        if !g.contains_key(table) {
            out.push(format!("- {label} (the whole table)"));
        }
        if !e.contains_key(table) {
            out.push(format!("+ {label} (the whole table)"));
        }
        for line in g.get(table).into_iter().flatten() {
            match left.iter().position(|l| *l == line) {
                Some(at) => {
                    left.remove(at);
                }
                None => out.push(format!("+ {label} {line}")),
            }
        }
        for line in left {
            out.push(format!("- {label} {line}"));
        }
    }
    if out.is_empty() && expected != got {
        out.push("the texts differ in line order or blank lines only".into());
    }
    out
}

#[cfg(test)]
fn unescape(cell: &str) -> String {
    let mut out = String::new();
    let mut chars = cell.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// Splits a rendered row on unescaped ` | ` separators.
#[cfg(test)]
fn split_row(row: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = row.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            current.push(c);
            if let Some(n) = chars.next() {
                current.push(n);
            }
        } else if c == '|' {
            cells.push(current.trim_end_matches(' ').to_owned());
            current.clear();
            if chars.peek() == Some(&' ') {
                chars.next();
            }
        } else {
            current.push(c);
        }
    }
    cells.push(current);
    cells.iter().map(|c| unescape(c)).collect()
}

/// Reads a rendered golden back into a package (masked values stay masked; streams are empty), so that the
/// rules can be tested on the reviewed tables and on variants of them.
#[cfg(test)]
pub fn parse(text: &str) -> Package {
    use perfy_win::msi::Table;
    let mut package = Package::default();
    let mut current: Option<Table> = None;
    for line in text.lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if let Some(t) = current.take() {
                package.tables.insert(t.name.clone(), t);
            }
            current = Some(Table {
                name: name.to_owned(),
                columns: Vec::new(),
                types: Vec::new(),
                rows: Vec::new(),
            });
        } else if let (Some(t), Some(cols)) = (current.as_mut(), line.strip_prefix("columns: ")) {
            for col in cols.split(" | ") {
                let (name, kind) = col.split_once(':').unwrap_or((col, "s0"));
                t.columns.push(name.to_owned());
                t.types.push(kind.to_owned());
            }
        } else if let (Some(t), Some(row)) = (current.as_mut(), line.strip_prefix("row: ")) {
            let cells = split_row(row);
            let fields = t
                .types
                .iter()
                .zip(cells.iter().chain(std::iter::repeat(&String::new())))
                .map(|(kind, cell)| {
                    let class = kind.chars().next().unwrap_or('s').to_ascii_lowercase();
                    if class == 'v' {
                        Field::Stream(Vec::new())
                    } else if cell.is_empty() {
                        Field::Null
                    } else if class == 'i' {
                        cell.parse()
                            .map_or_else(|_| Field::Str(cell.clone()), Field::Int)
                    } else {
                        Field::Str(cell.clone())
                    }
                })
                .collect();
            t.rows.push(fields);
        }
    }
    if let Some(t) = current.take() {
        package.tables.insert(t.name.clone(), t);
    }
    package
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_win::msi::Table;

    /// Regression (C1-F02, BC-31): a row removed from InstallExecuteSequence whose text also occurs in
    /// InstallUISequence is reported with its table; a duplicated row is reported; equal texts give nothing.
    #[test]
    fn the_diff_compares_rows_per_table_and_counts_them() {
        let golden =
            include_str!("../../../../installer/expected/tables.txt").replace("\r\n", "\n");
        assert!(diff(&golden, &golden).is_empty());
        let row = "row: LaunchConditions |  | 100\n";
        let at = golden.find("[InstallExecuteSequence]").unwrap();
        let cut = at + golden[at..].find(row).unwrap();
        let removed = format!("{}{}", &golden[..cut], &golden[cut + row.len()..]);
        assert!(
            golden[..at].contains(row) || golden[cut + row.len()..].contains(row),
            "shared text"
        );
        assert_eq!(
            diff(&golden, &removed),
            ["- [InstallExecuteSequence] row: LaunchConditions |  | 100"]
        );
        let doubled = format!("{}{row}{}", &golden[..cut], &golden[cut..]);
        assert_eq!(
            diff(&golden, &doubled),
            ["+ [InstallExecuteSequence] row: LaunchConditions |  | 100"]
        );
        let reordered = golden.replacen("\n\n[", "\n\n\n[", 1);
        assert_eq!(
            diff(&golden, &reordered).len(),
            1,
            "a text difference is never silent"
        );
    }

    #[test]
    fn volatile_values_are_masked_and_separators_escaped() {
        let mut p = Package::default();
        p.tables.insert(
            "Property".into(),
            Table {
                name: "Property".into(),
                columns: vec!["Property".into(), "Value".into()],
                types: vec!["s72".into(), "l0".into()],
                rows: vec![
                    vec![Field::Str("ProductCode".into()), Field::Str("{A}".into())],
                    vec![
                        Field::Str("ProductVersion".into()),
                        Field::Str("0.1.9".into()),
                    ],
                    vec![Field::Str("X".into()), Field::Str("a|b\\c".into())],
                ],
            },
        );
        let text = render(&p);
        assert!(text.contains("row: ProductCode | <product code>"), "{text}");
        assert!(text.contains("row: ProductVersion | <version>"), "{text}");
        assert!(text.contains("row: X | a\\|b\\\\c"), "{text}");
        assert!(diff(&text, &text).is_empty());
        let back = parse(&text);
        assert_eq!(render(&back), text);
        assert_eq!(diff("a\nb", "a\nc"), ["+ (header) c", "- (header) b"]);
    }
}
