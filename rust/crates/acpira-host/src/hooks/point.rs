use std::time::Duration;

use serde::{Deserialize, Deserializer};

/// A host-controlled lifecycle point shared by workspace commands, decision rules and plugin runtimes.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum HookPoint {
  Prompt,
  Edit,
  Permission,
  RelayBefore,
  RelayAfter,
  TurnAfter,
  CompactBefore,
}

impl HookPoint {
  pub const ALL: [Self; 7] =
    [Self::Prompt, Self::Edit, Self::Permission, Self::RelayBefore, Self::RelayAfter, Self::TurnAfter, Self::CompactBefore];

  pub const fn config_key(self) -> &'static str {
    match self {
      Self::Prompt => "beforePrompt",
      Self::Edit => "beforeEdit",
      Self::Permission => "beforePermission",
      Self::RelayBefore => "beforeRelay",
      Self::RelayAfter => "afterRelay",
      Self::TurnAfter => "afterTurn",
      Self::CompactBefore => "beforeCompact",
    }
  }

  /// Alternate spellings accepted both at the top level and in a decision's `on` field.
  pub const fn aliases(self) -> &'static [&'static str] {
    match self {
      Self::Prompt => &["prompt", "prompt.before"],
      Self::Edit => &["edit", "edit.before"],
      Self::Permission => &["permission", "permission.before"],
      Self::RelayBefore => &["relay.before"],
      Self::RelayAfter => &["relay.after"],
      Self::TurnAfter => &["turn.after"],
      Self::CompactBefore => &["compact.before"],
    }
  }

  pub fn parse(name: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|p| p.config_key() == name || p.aliases().contains(&name))
  }

  pub const fn claude_event_name(self) -> &'static str {
    match self {
      Self::Prompt => "UserPromptSubmit",
      Self::Edit => "PreToolUse",
      Self::Permission => "PermissionRequest",
      Self::RelayBefore => "SubagentStart",
      Self::RelayAfter => "SubagentStop",
      Self::TurnAfter => "Stop",
      Self::CompactBefore => "PreCompact",
    }
  }

  /// Runtime registrations, with legacy names first. An edit audit has no MCP `tool.before` call.
  pub const fn runtime_names(self) -> &'static [&'static str] {
    match self {
      Self::Edit => &[],
      _ => self.aliases(),
    }
  }

  pub const fn default_timeout(self) -> Duration {
    Duration::from_secs(match self {
      Self::Prompt | Self::Permission | Self::RelayBefore | Self::CompactBefore => 10,
      Self::Edit => 30,
      Self::RelayAfter => 60,
      Self::TurnAfter => 120,
    })
  }

  /// Whether a passing handler can add context to the operation.
  pub const fn allows_context(self) -> bool {
    matches!(self, Self::Prompt | Self::RelayBefore | Self::RelayAfter | Self::CompactBefore)
  }
}

impl<'de> Deserialize<'de> for HookPoint {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    let name = String::deserialize(deserializer)?;
    Self::parse(&name).ok_or_else(|| serde::de::Error::custom(format!("unknown hook point `{name}`")))
  }
}
