//! Prints the built-in facts that end, one per line (`perfy_analyze::advice::fact_dates`), for
//! `cargo xtask facts --dates` and `cargo xtask msi`. Never shipped.

use perfy_analyze::advice::fact_dates;

fn main() {
    print!("{}", fact_dates::table(&fact_dates::builtin()));
}
