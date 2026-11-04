//! The catalogue table of docs/design/metrics.md is generated from `perfy_model::metrics::METRICS`.
//! `PERFY_BLESS=1` rewrites the table between its markers.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_model::metrics::markdown_table;
use std::path::{Path, PathBuf};

const BEGIN: &str = "<!-- metrics:begin";
const END: &str = "<!-- metrics:end -->";

fn doc_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/design/metrics.md")
}

/// The document split around the generated block: (up to and including the begin marker line, block, rest).
fn split(doc: &str) -> (String, String, String) {
    let begin = doc.find(BEGIN).expect("metrics.md has the begin marker");
    let after_begin = begin
        + doc[begin..]
            .find('\n')
            .expect("the begin marker ends its line")
        + 1;
    let end = doc[after_begin..]
        .find(END)
        .map(|i| after_begin + i)
        .expect("metrics.md has the end marker after the begin marker");
    (
        doc[..after_begin].to_owned(),
        doc[after_begin..end].to_owned(),
        doc[end..].to_owned(),
    )
}

#[test]
fn the_catalogue_table_matches_the_code() {
    let path = doc_path();
    let doc = std::fs::read_to_string(&path)
        .expect("read docs/design/metrics.md")
        .replace("\r\n", "\n");
    let (head, block, tail) = split(&doc);
    let table = markdown_table();
    if std::env::var("PERFY_BLESS").is_ok_and(|v| v == "1") {
        std::fs::write(&path, format!("{head}{table}{tail}")).expect("write metrics.md");
        return;
    }
    assert!(
        block == table,
        "docs/design/metrics.md is out of date with perfy_model::metrics::METRICS; run \
         PERFY_BLESS=1 cargo test -p perfy-model --test metrics_doc\n--- document\n{block}\n--- code\n{table}"
    );
}
