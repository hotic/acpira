//! The Android driver. The app's accessibility service does the reading and the touching inside the app's own
//! process, the only place Android lets it happen; this side, the engine's child like every driver, asks it over a
//! socket (`link.rs`) and turns the answers into what `core.rs` needs (`driver.rs`).

mod driver;
mod link;

use crate::core::Platform as _;

pub fn run(args: &[String]) -> i32 {
  match args.first().map(String::as_str) {
    Some("check") => println!("{}", driver::Phone::new().status()),
    Some("serve") => crate::core::serve(driver::Phone::new()),
    _ => {
      eprintln!("usage: acpira computer-use serve | check");
      return 2;
    }
  }
  0
}
