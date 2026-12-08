#![expect(clippy::expect_used, reason = "Cargo supplies CARGO_MANIFEST_DIR to every build script")]

mod check_source_units;

fn main() {
  check_source_units::check();
}
