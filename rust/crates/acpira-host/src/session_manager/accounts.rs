//! Accounts and installs: the account list and its actions, switching and adding accounts, unlocking credential
//! stores, logins, and agent installs in the background or in a terminal

use std::sync::Arc;

use anyhow::Result;

use acpira_shared::protocol::{AccountAction, AccountActionStatus, AccountActionVia, AddAccountVia, HostMsg};
use acpira_shared::transcript::*;

use super::{LOGIN_PATH_REFRESH, SessionManager, Viewer};
use crate::acp::agents::login_path;
use crate::acp::session::AcpSession;
use crate::acp::transport::cancel::Cancel;
use crate::i18n::{t, tp};

impl SessionManager {
  pub fn accounts(&self) -> Vec<AccountInfo> {
    self.deps.accounts.as_ref().map(|a| a.list()).unwrap_or_default()
  }

  pub fn account_actions(&self) -> Vec<AccountAction> {
    self.state.lock().account_actions.clone()
  }

  fn begin_account_action(&self, agent: &str, via: AccountActionVia) -> Option<Cancel> {
    let cancel = Cancel::new();
    let actions = {
      let mut st = self.state.lock();
      let pending = st.account_actions.iter().find(|a| a.agent == agent && a.status == AccountActionStatus::Pending);
      // A key check or import is short and non-interactive: a second action meanwhile would race it, not replace it.
      // Terminal waits (login and unlock) supersede the old wait instead, because the user may close or miss the terminal
      if pending.is_some_and(|a| matches!(a.via, AccountActionVia::Import | AccountActionVia::Key)) {
        return None;
      }
      // A terminal may have been closed without notifying this engine. Never make its wait an exclusive lock.
      if let Some(old) = st.account_attempts.insert(agent.to_owned(), cancel.clone()) {
        old.cancel();
      }
      let action = AccountAction { agent: agent.to_owned(), via, status: AccountActionStatus::Pending, error: None };
      match st.account_actions.iter().position(|a| a.agent == agent) {
        Some(i) => st.account_actions[i] = action,
        None => st.account_actions.push(action),
      }
      st.account_actions.clone()
    };
    self.emit(HostMsg::AccountActions { actions });
    Some(cancel)
  }

  fn set_account_action(&self, action: AccountAction, cancel: &Cancel) {
    let actions = {
      let mut st = self.state.lock();
      // A superseded collector may finish its cleanup after the replacement has already succeeded.
      if cancel.is_cancelled() {
        return;
      }
      st.account_attempts.remove(&action.agent);
      match st.account_actions.iter().position(|a| a.agent == action.agent) {
        Some(i) => st.account_actions[i] = action,
        None => st.account_actions.push(action),
      }
      st.account_actions.clone()
    };
    self.emit(HostMsg::AccountActions { actions });
  }

  /// Switching accounts rebinds the current session and becomes the agent's default
  pub async fn select_account(&self, v: &Viewer, account_id: &str, session_id: Option<&str>) -> Result<()> {
    let Some(accounts) = self.deps.accounts.clone() else { return Ok(()) };
    let Some(acc) = accounts.get(account_id) else { return Ok(()) };
    let rebound = if let Some(cur) = self.target(v, session_id)
      && cur.agent == acc.agent
    {
      cur.rebind_account(account_id).await?;
      Some(cur)
    } else {
      None
    };
    accounts.touch(account_id).await?;
    if let Some(cur) = rebound {
      self.note_session_controls(&cur);
    }
    self.notify_account_catalog(&acc.agent);
    Ok(())
  }

  pub async fn add_account(&self, v: &Viewer, agent: &str, via: AddAccountVia) -> Result<()> {
    let Some(accounts) = self.deps.accounts.clone() else { return Ok(()) };
    // An agent off the account layer keeps the login in its own CLI (Grok, Kimi): signing in is that CLI's login
    // command. An import (nothing stored to import from) or an agent without such a command still fails below with
    // the account layer's reason, which the view shows
    if !accounts.supports(agent) && via != AddAccountVia::Import && self.cli_login(agent).await {
      return Ok(());
    }
    let Some(cancel) = self.begin_account_action(agent, via.into()) else { return Ok(()) };
    let result = match via {
      AddAccountVia::Import => accounts.import(agent).await,
      AddAccountVia::Login => accounts.login(agent, cancel.clone()).await,
      AddAccountVia::Auto => accounts.add(agent, cancel.clone()).await,
    };
    // Auto may succeed by importing a local account without ever needing the CLI.
    let result = result.map_err(|err| {
      let registry = self.registry();
      if via != AddAccountVia::Import && registry.native_missing(agent).is_some() && let Some(def) = registry.try_get(agent) {
        registry.missing_error(def)
      } else {
        err
      }
    });
    self.settle_add(v, agent, via.into(), result, &cancel).await
  }

  /// An account from a pasted API key (the settings page): checked with the vendor, then stored like a login. A refused
  /// key ends the action with the reason and stores nothing
  pub async fn add_account_key(&self, v: &Viewer, agent: &str, key: &str) -> Result<()> {
    let Some(accounts) = self.deps.accounts.clone() else { return Ok(()) };
    let Some(cancel) = self.begin_account_action(agent, AccountActionVia::Key) else { return Ok(()) };
    let result = accounts.add_key(agent, key).await.map(Some);
    self.settle_add(v, agent, AccountActionVia::Key, result, &cancel).await
  }

  /// The end of an add: the action's outcome for every page, and a new account binds the viewer's current session of
  /// that agent when it stopped on sign-in or has none
  async fn settle_add(&self, v: &Viewer, agent: &str, via: AccountActionVia, result: Result<Option<AccountInfo>>, cancel: &Cancel) -> Result<()> {
    let action = |status, error| AccountAction { agent: agent.to_owned(), via, status, error };
    if cancel.is_cancelled() {
      return Ok(());
    }
    match result {
      Ok(None) => {
        self.set_account_action(action(
          if via == AccountActionVia::Import { AccountActionStatus::Missing } else { AccountActionStatus::Cancelled },
          None,
        ), cancel);
        Ok(())
      }
      Ok(Some(acc)) => {
        // Signing in again can reuse the same account id. Retire its pre-login processes before
        // either the current session or a background one can borrow them.
        self.pool.invalidate(Some(agent));
        let cur = self.current(v);
        if let Some(cur) = &cur
          && cur.agent == agent
          && (cur.status() == SessionStatus::AuthRequired || cur.account_id().is_none())
        {
          if let Err(e) = cur.rebind_account(&acc.id).await {
            self.set_account_action(action(AccountActionStatus::Error, Some(e.to_string())), cancel);
            return Err(e);
          }
          self.note_session_controls(cur);
        }
        // Other live sessions of this agent stopped on sign-in with no valid account (unbound, removed or unlisted)
        // move to the new account automatically too
        let cur_id = cur.as_ref().map(|s| s.id.clone());
        let accounts = self.deps.accounts.clone();
        for s in self.live_sessions().into_iter().filter(|s| {
          s.agent == agent
            && cur_id.as_deref() != Some(s.id.as_str())
            && s.status() == SessionStatus::AuthRequired
            && s.account_id().is_none_or(|id| accounts.as_ref().is_some_and(|a| a.get(&id).is_none()))
        }) {
          let id = acc.id.clone();
          let me = self.me.clone();
          tokio::spawn(async move {
            if s.rebind_account(&id).await.is_ok() && let Some(m) = me.upgrade() {
              m.note_session_controls(&s);
            }
          });
        }
        // Copies whose promotion stopped on this sign-in were given back to their standby: they go again now
        self.resume_stalled_copies(agent);
        self.notify_account_catalog(agent);
        self.set_account_action(action(AccountActionStatus::Success, None), cancel);
        Ok(())
      }
      Err(e) => {
        self.set_account_action(action(AccountActionStatus::Error, Some(e.to_string())), cancel);
        Err(e)
      }
    }
  }

  /// Unlock the agent's credential store in a terminal; once it opens, warm processes started without it are dropped
  /// and every session of the agent that stopped on sign-in reconnects on the same native session
  pub async fn unlock_credentials(&self, agent: &str) -> Result<()> {
    let Some(accounts) = self.deps.accounts.clone() else { return Ok(()) };
    let Some(cancel) = self.begin_account_action(agent, AccountActionVia::Unlock) else { return Ok(()) };
    let action = |status, error| AccountAction { agent: agent.to_owned(), via: AccountActionVia::Unlock, status, error };
    let result = accounts.unlock(agent, cancel.clone()).await;
    if cancel.is_cancelled() {
      return Ok(());
    }
    match result {
      Ok(false) => self.set_account_action(action(AccountActionStatus::Cancelled, None), &cancel),
      Ok(true) => {
        self.pool.invalidate(Some(agent));
        for s in self.live_sessions().into_iter().filter(|s| s.agent == agent && s.status() == SessionStatus::AuthRequired) {
          tokio::spawn(async move {
            let _ = s.reconnect().await;
          });
        }
        self.resume_stalled_copies(agent);
        self.set_account_action(action(AccountActionStatus::Success, None), &cancel);
      }
      Err(e) => {
        self.set_account_action(action(AccountActionStatus::Error, Some(e.to_string())), &cancel);
        return Err(e);
      }
    }
    Ok(())
  }

  /// A terminal method runs the agent binary itself in a terminal; other methods go through ACP authenticate, falling
  /// back to the registry's login command
  pub(super) async fn login(&self, s: Option<Arc<AcpSession>>, method_id: Option<&str>) -> Result<()> {
    let Some(s) = s else { return Ok(()) };
    let registry = self.registry();
    let def = registry.get(&s.agent)?.clone();
    let title = tp("host.loginTerminalTitle", &[("agent", &def.name)]);
    if let Some(term) = s.auth_method(method_id).and_then(|m| m.terminal) {
      let bin = registry.resolve_binary(&s.agent).await;
      if registry.native_missing(&s.agent).is_some() {
        return Err(registry.missing_error(&def));
      }
      let mut env: std::collections::BTreeMap<String, Option<String>> =
        def.env.clone().unwrap_or_default().into_iter().map(|(k, v)| (k, Some(v))).collect();
      for (k, v) in term.env.unwrap_or_default() {
        env.insert(k, Some(v));
      }
      let mut args = def.args.clone();
      // A saved Antigravity account signs in on its own store: without the flag and its environment the terminal
      // would replace the CLI's own login instead
      let account_env = match (s.account_id(), &self.deps.accounts) {
        (Some(a), Some(m)) => m.spawn_env_for(&s.agent, &a).await?,
        _ => None,
      };
      let store_args = crate::accounts::antigravity::spawn_args(&def.id, account_env.as_ref());
      if !store_args.is_empty() {
        env.extend(account_env.into_iter().flatten().map(|(k, v)| (k, Some(v))));
        args.extend(store_args);
      }
      args.extend(term.args);
      (self.deps.run_in_terminal)(title, bin.unwrap_or_else(|| def.command.clone()), args, (!env.is_empty()).then_some(env));
      (self.deps.toast)("info", &tp("host.loginThenRetry", &[("agent", &def.name)]));
      return Ok(());
    }
    let result: Result<()> = async {
      s.authenticate(method_id).await?;
      s.retry().await
    }
    .await;
    if let Err(e) = result {
      self.log(&format!("authenticate failed: {e}"));
      let Some(login) = &def.login else { return Err(e) };
      let bin = if login.command == def.command { registry.resolve_binary(&s.agent).await } else { None };
      if registry.native_missing(&s.agent).is_some() {
        return Err(registry.missing_error(&def));
      }
      let env: std::collections::BTreeMap<String, Option<String>> =
        def.env.clone().unwrap_or_default().into_iter().map(|(k, v)| (k, Some(v))).collect();
      (self.deps.run_in_terminal)(title, bin.unwrap_or_else(|| login.command.clone()), login.args.clone(), (!env.is_empty()).then_some(env));
      (self.deps.toast)("info", &tp("host.loginThenRetry", &[("agent", &def.name)]));
    }
    Ok(())
  }

  /// The CLI's own login (`AgentDef::login`) in a terminal, for an agent whose credentials Acpira does not store;
  /// false when the registry names no such command.
  /// The login-file watch publishes the resulting account; a session stopped on sign-in retries from its notice.
  async fn cli_login(&self, agent: &str) -> bool {
    let registry = self.registry();
    let Ok(def) = registry.get(agent).cloned() else { return false };
    let Some(login) = &def.login else { return false };
    let bin = if login.command == def.command || crate::acp::agents::registry::same_launcher(&login.command, &def.command) {
      registry.resolve_binary(agent).await
    } else {
      None
    };
    if registry.native_missing(agent).is_some() {
      // Let add_account publish the repair error instead of falling back to a bare command.
      return false;
    }
    let title = tp("host.loginTerminalTitle", &[("agent", &def.name)]);
    let env: std::collections::BTreeMap<String, Option<String>> =
      def.env.clone().unwrap_or_default().into_iter().map(|(k, v)| (k, Some(v))).collect();
    (self.deps.run_in_terminal)(title, bin.unwrap_or_else(|| login.command.clone()), login.args.clone(), (!env.is_empty()).then_some(env));
    (self.deps.toast)("info", &tp("host.loginInTerminal", &[("agent", &def.name)]));
    true
  }

  /// Run the registry's install line in the background on this engine's machine (`installer`): progress and log go to
  /// every webview, and a finished install is looked for at once instead of on the next poll
  pub(super) fn install(&self, agent: &str, install_node: bool) {
    let registry = self.registry();
    let Ok(def) = registry.get(agent) else { return };
    let Some(command) = registry.install(agent).and_then(|i| i.command) else { return };
    let name = def.name.clone();
    let messages = crate::acp::agents::installer::Messages {
      node_missing: t("host.installNeedsNode"),
      failed: Box::new(|code| match code {
        Some(code) => tp("host.installFailedCode", &[("code", &code.to_string())]),
        None => t("host.installFailed"),
      }),
      spawn: Box::new(|why| tp("host.installSpawnFailed", &[("error", why)])),
    };
    let me = self.me.clone();
    let id = agent.to_owned();
    // Idle Windows processes can keep the old npm directory locked during an update.
    if cfg!(windows) && crate::acp::agents::installer::is_npm_global(&command) {
      self.pool.invalidate(Some(agent));
    }
    self.installs.start(agent, command, registry, install_node, messages, move |ok| {
      let Some(m) = me.upgrade() else { return };
      tokio::spawn(async move {
        // The installer may have just written the rc file that puts its directory on PATH
        if ok && login_path::refresh(LOGIN_PATH_REFRESH).await {
          m.log_login_path();
        }
        // An update: warm processes run the old adapter, and the cached path may still point at it
        if ok {
          m.pool.invalidate(Some(&id));
          m.registry().forget_resolved(&id);
          // A fresh private Node.js unblocks every other npm-backed agent too
          if install_node {
            m.registry().probe_all().await;
          }
        }
        let found = m.registry().resolve_binary(&id).await.is_some();
        m.emit_agents();
        if ok && found {
          // Sessions of this agent that failed before the CLI existed can start now without a manual retry click.
          for s in m.live_sessions().into_iter().filter(|s| s.agent == id && s.status() == SessionStatus::Error) {
            let mgr = m.clone();
            tokio::spawn(async move {
              s.start().await;
              mgr.note_session_controls(&s);
            });
          }
        }
        // An update under live sessions: they move to the new adapter, the busy ones once they pause
        let waiting = ok && found && m.live_sessions().into_iter().filter(|s| s.agent == id && !s.adapter_updated()).count() > 0;
        let key = match (ok, found) {
          (true, true) if waiting => Some(("info", "host.installDoneBusy")),
          (true, true) => Some(("info", "host.installDone")),
          (true, false) => Some(("info", "host.installDoneNotFound")),
          _ => None,
        };
        if let Some((level, key)) = key {
          (m.deps.toast)(level, &tp(key, &[("agent", &name)]));
        }
      });
    });
  }

  /// The install line in an IDE terminal, for an installer that wants a person at the keyboard; the poll notices the
  /// new executable
  pub(super) fn install_in_terminal(&self, agent: &str) {
    let registry = self.registry();
    if registry.native_missing(agent).is_some() {
      return self.install(agent, false);
    }
    let Ok(def) = registry.get(agent) else { return };
    let Some(command) = registry.install(agent).and_then(|i| i.command) else { return };
    let (shell, flag) = if cfg!(windows) { ("powershell", "-Command") } else { ("bash", "-c") };
    (self.deps.run_in_terminal)(tp("host.installTerminalTitle", &[("agent", &def.name)]), shell.into(), vec![flag.into(), command], None);
    (self.deps.toast)("info", &tp("host.installThenDetect", &[("agent", &def.name)]));
  }
}
