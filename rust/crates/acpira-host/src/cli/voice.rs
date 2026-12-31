//! `acpira voice` (acpira-voice worker.rs): the worker with this data root's folder and proxy

use std::path::PathBuf;

use crate::store::data_dir::{absolute, acpira_home};
use crate::store::shared_settings::SharedSettings;

pub(super) fn run(args: &[String]) -> i32 {
  let path = |name: &str| super::flag(args, name).filter(|p| !p.is_empty()).map(|p| absolute(&PathBuf::from(p)));
  let home = path("--home").unwrap_or_else(acpira_home);
  let root = home.clone();
  let proxy = move || {
    // Read again for each download: the setting may have changed since this process started
    if let Some(setting) = SharedSettings::open(&root).get("proxy").as_ref().and_then(|v| v.as_str()) {
      crate::net_proxy::set_setting(setting);
    }
    crate::net_proxy::current()
  };
  acpira_voice::worker::run(acpira_voice::worker::Opts { home, proxy: Box::new(proxy), wav: path("--wav") })
}
