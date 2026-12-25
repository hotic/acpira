<p align="center">
  <img src="media/readme/app-icon.png" alt="" width="120" height="120">
</p>
<h1 align="center">Acpira</h1>
<p align="center"><strong>A native workbench for coding agents.</strong></p>

<p align="center">
  <a href="https://github.com/hotic/acpira/releases/latest"><img src="https://img.shields.io/github/v/release/hotic/acpira?label=Release&amp;color=2F81F7" alt="Release"></a>
  <a href="https://testflight.apple.com/join/8Jt98JRD"><img src="https://img.shields.io/badge/iOS-TestFlight-007AFF" alt="iOS: TestFlight"></a>
  <a href="https://github.com/hotic/acpira/releases/latest"><img src="https://img.shields.io/badge/Android-APK-3DDC84" alt="Android: APK"></a>
  <a href="https://marketplace.visualstudio.com/items?itemName=hotic.acpira"><img src="https://vsmarketplacebadges.dev/version/hotic.acpira.svg?label=VS%20Marketplace&amp;color=007ACC" alt="VS Marketplace"></a>
  <a href="https://open-vsx.org/extension/hotic/acpira"><img src="https://img.shields.io/open-vsx/v/hotic/acpira?label=Open%20VSX&amp;color=C160EF" alt="Open VSX"></a>
  <a href="https://plugins.jetbrains.com/plugin/34192-acpira"><img src="https://img.shields.io/jetbrains/plugin/v/34192?label=JetBrains&amp;color=FE315D" alt="JetBrains Plugin"></a>
</p>

Acpira is built on [ACP](https://agentclientprotocol.com) with a Rust core. It runs Claude Code and Codex on your own login and their own harness, or its built-in agent on any model API. The same engine powers a native desktop app, extensions for VS Code, Cursor, and IntelliJ IDEA, and paired phone apps for iPhone and Android.

**English** ｜ [简体中文](README.zh.md) ｜ [Website](https://acpira.com)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/hotic/acpira/main/media/readme/hero-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/hotic/acpira/main/media/readme/hero-light.png">
  <img src="media/readme/hero-light.png" alt="The Acpira desktop app: sessions grouped by project, a finished Kimi Code turn with its execution history open, and the model controls." width="960">
</picture>

- **An agent of its own.** The built-in agent reads, edits, runs commands, searches the web, and plans with any OpenAI- or Anthropic-compatible endpoint. Vendor CLIs keep their own harness and run beside it.
- **Cross-agent delegation.** Summon any agent from another with `@name`. It works inside the running turn and reports back, and in Team mode the built-in agent calls on others by itself. Skills, MCP servers, instructions, and workspace hooks are shared across all of them.
- **Hot-pluggable, self-extending plugins.** A plugin is a folder that adds tools, hooks, MCP servers, panels, themes, or a whole agent. Agents can write their own, each one goes live on the spot, and every version waits for your confirmation and can be rolled back.
- **Remote built in.** Open folders on SSH hosts from the desktop app. Pair a phone with your computer by scanning a code, with no account needed.
- **A clear record of the work.** File reads, diffs, and command output appear in the conversation. Queue or steer follow-ups while the agent works, and approve plans and actions in place.
- **Small and native.** The engine is written in Rust, and the desktop app renders with the system WebView.

<table width="100%">
  <tr>
    <th width="50%">Execution and steering</th>
    <th width="50%">Add and switch agents</th>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="media/readme/steps.gif">
        <img src="media/readme/steps.gif" width="100%" alt="A Codex turn reads files and edits code. A message sent mid-turn joins it, the turn runs the tests and folds into one row, and the edit's diff opens on click.">
      </a>
    </td>
    <td width="50%" valign="top">
      <a href="media/readme/agents.gif">
        <img src="media/readme/agents.gif" width="100%" alt="From a Claude Code session, OpenCode is installed from its card on the Agents page. A new session then picks OpenCode on its start page and runs the tests.">
      </a>
    </td>
  </tr>
  <tr>
    <td valign="top">Reads, edits, and test runs appear as they happen. A message sent while the agent works joins the running turn, and the finished turn folds into one row that opens again on click.</td>
    <td valign="top">Install an agent from its settings, then pick it on a new session's start page.</td>
  </tr>
  <tr>
    <th width="50%">Cross-agent subagents</th>
    <th width="50%">Built-in agent</th>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="media/readme/summon.gif">
        <img src="media/readme/summon.gif" width="100%" alt="A Claude session summons Codex and Grok subagents with @ mentions. Both work inside the running turn and report back.">
      </a>
    </td>
    <td width="50%" valign="top">
      <a href="media/readme/builtin.gif">
        <img src="media/readme/builtin.gif" width="100%" alt="With no model yet, Add model opens the built-in agent's settings. An OpenRouter endpoint is added with its key, two of its listed models are added, and the chat's model picker offers them.">
      </a>
    </td>
  </tr>
  <tr>
    <td valign="top">Summon subagents on other agent CLIs with <code>@name</code>. Each one reports back to the conversation.</td>
    <td valign="top">Connect an OpenAI- or Anthropic-compatible endpoint with its key, add models from its list, and pick them in the chat.</td>
  </tr>
</table>

*Captured from Acpira's interface with scripted example sessions. Steering is turned on in Settings → General → Steer messages sent while running. Click an image for a larger view.*

## Where it runs

The desktop app and the IDE plugins run the same engine and share sessions, accounts, and settings in `~/.acpira`. The iPhone and Android apps drive the engine on your computer.

| | Platforms | Get it |
| --- | --- | --- |
| **Desktop app** | macOS on Apple silicon, Windows x64, and Linux x64 as a preview | [GitHub Releases](https://github.com/hotic/acpira/releases/latest) |
| **VS Code and Cursor** | macOS, Linux, Alpine, and Windows on x64 and arm64 | [Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=hotic.acpira), [Open VSX](https://open-vsx.org/extension/hotic/acpira) |
| **IntelliJ IDEA** 2026.1 and later | macOS, Linux, and Windows, including remote development | [JetBrains Marketplace](https://plugins.jetbrains.com/plugin/34192-acpira) |
| **iPhone** | iOS, paired with a computer running Acpira | [Join the TestFlight beta](https://testflight.apple.com/join/8Jt98JRD) |
| **Android** | Android 10 and later, paired with a computer running Acpira | APK on [GitHub Releases](https://github.com/hotic/acpira/releases/latest), not yet on Google Play |
| **HarmonyOS** | HarmonyOS, paired with a computer running Acpira | In development, not yet on AppGallery |

The desktop app adds a tool panel beside the conversation with files, terminals, and a browser, plus SSH remote folders and device pairing. The Linux build ships as deb, rpm, and AppImage packages and is still a preview.

<table width="100%">
  <tr>
    <th width="50%">VS Code</th>
    <th width="50%">IntelliJ IDEA</th>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="media/readme/vscode.gif">
        <img src="media/readme/vscode.gif" width="100%" alt="In the VS Code side bar, a Kimi Code turn reads, edits, and runs the tests. Its file link then opens Search.tsx in the editor at the changed lines.">
      </a>
    </td>
    <td width="50%" valign="top">
      <a href="media/readme/intellij.gif">
        <img src="media/readme/intellij.gif" width="100%" alt="In an IntelliJ IDEA tool window, the same turn runs. The edit's diff opens in place, and its file link moves the editor to the change.">
      </a>
    </td>
  </tr>
  <tr>
    <td valign="top">The extension sits in the side bar, and file links in the conversation open the editor at the change.</td>
    <td valign="top">The plugin runs as a tool window beside the editor, with the same conversation and diffs.</td>
  </tr>
</table>

*The IDE clips run the extension and the plugin inside VS Code and IntelliJ IDEA, driven by a scripted agent.*

## Why keep the native agents?

A harness helps determine how much of a model's capability reaches a real task. It runs the agentic loop: calling the model, executing tools, feeding results back, and managing the context for the next step. With the same model, differences in that loop can change task success, cost, and speed.

Acpira connects to agent CLIs through [ACP](https://agentclientprotocol.com) and keeps model calls and execution in the selected agent. Claude Code, Codex, Kimi Code, and the others each continue to own their tools and context compaction. Acpira handles the work around them: diffs, execution details, to-dos, approvals, queued follow-ups, accounts, and the context budget.

Some models have no harness of their own. For those, Acpira's built-in agent runs inside its engine and covers the everyday loop of reading, editing, running commands, searching the web, and planning. Pick it when a model only offers an API, and pick the vendor's CLI when one exists.

<details>
<summary>Related evaluations</summary>

The following evaluations examine model–harness combinations across different workloads. Their scores use different definitions and should be compared within each study.

| Evaluation | Scope | Findings or methodology |
| --- | --- | --- |
| [Artificial Analysis Coding Agent Index](https://artificialanalysis.ai/agents/coding-agents) | Independent evaluation across DeepSWE, Terminal-Bench 2.1, and SWE-Atlas-QnA | Includes a fixed-model **Claude Opus 4.7 harness comparison**, alongside cost, tokens, and runtime. Each task is evaluated three times. |
| [FrontierHarness Eval v1.0](https://frontierharness.org/) | Kimi K3; 30 software-engineering tasks; 9 harnesses across 12 configurations | Pass rates ranged from **50.0% to 66.7%**. [Published results and methodology](https://github.com/frontier-harness-eval/eval). |
| [Composio's eight-harness comparison](https://composio.dev/content/best-ai-agent-harnesses) | Kimi K3 via OpenRouter; 25 business-application tasks; shared MCP tools | Pass rates ranged from **68% to 88%**. Estimated total API cost ranged from **$9.28 to $35.37** on the shared 24-task usage subset. |
| [PawBench v1.0](https://github.com/agentscope-ai/PawBench) | AgentScope/OpenJudge evaluation; 9 models × 3 harnesses × 150 tasks | With Qwen3.6-35B-A3B fixed, overall scores ranged from **56.7 to 68.3**. Grading combines automated checks and model judging; the suite includes its authors' QwenPaw harness. |
| [Harness-Bench](https://arxiv.org/html/2605.27922v1) | Research preprint; 106 offline tasks; 8 model backends × 6 configurable harnesses | Aggregate scores ranged from **52.4 to 76.2**, averaged across the same model pool. Scores include completion and process quality; this is a configuration comparison, not a single-model pass-rate gap. |

See [evaluation notes](docs/harness-evaluations.md) for sources, metrics, and additional comparisons.

</details>

## Plugins

A plugin is a folder under `~/.acpira/plugins/<id>/` with one `plugin.json`. It can add script tools, MCP servers, hooks on prompts, edits, and the built-in agent's loop, slash commands, skills, model sources, a theme, a tab in the desktop tool panel, or a specialised agent built on the built-in loop.

- **Hot-pluggable.** Once confirmed, a plugin applies to every open window at once. Nothing builds and nothing reloads.
- **You confirm every version.** A plugin runs only after you confirm it, and the confirmed version is frozen. Later edits wait for a new confirmation, and earlier versions stay available to roll back to.
- **Self-extending.** An agent can draft a plugin for itself and propose it. You confirm it on a card in the conversation.
- **Safe mode.** One switch unloads every user plugin at once, even when a broken plugin covers the interface.

`acpira plugin new` scaffolds a plugin in TypeScript or Python. The Plugins settings page lists, confirms, rolls back, and removes them. The format is described in [the plugin notes](docs/dev/plugins.md).

## Remote access

- **SSH hosts.** Add hosts from `~/.ssh/config` on the Connections settings page of the desktop app, then open folders on them like local ones. Local run keeps sign-ins and the built-in agent on your computer and runs only tools on the host. Remote run uses the host's own sign-ins and every agent installed there. Each host folder keeps one session history. VS Code and IntelliJ IDEA keep using their own remote development.
- **Paired devices.** The Devices card shows a pairing code. Scan it with the iPhone or Android app and the phone can drive the sessions on your computer: chat, approvals, plans, terminals, and reviews. Pairing needs no account. The connection goes over your LAN at home, over Tailscale or a direct link when one is reachable, and through a relay otherwise, end-to-end encrypted on every path. Remote access runs on macOS, Linux, and Windows.

## Agents

The **Acpira** agent is built in and needs only a model endpoint and its key; see [Built-in agent](#built-in-agent). Other agents are official CLIs driven over ACP. Install the CLI and keep it on `PATH`:

- [Claude Code](https://code.claude.com): `claude-agent-acp` (`npm install -g @agentclientprotocol/claude-agent-acp`)
- [Codex](https://developers.openai.com/codex): `codex-acp` (`npm install -g @agentclientprotocol/codex-acp`)
- AstraCode: `astracode` (`astracode acp`), a Codex fork. Put the `astracode` binary on `PATH`.
- [Grok](https://x.ai): `grok` (`grok agent stdio`)
- [Devin](https://devin.ai): `devin` (`devin acp`)
- [Kimi Code](https://www.kimi.com): `kimi` (`kimi acp`)
- [OpenCode](https://opencode.ai): `opencode` (`opencode acp`)
- [DSH](https://deepseekdocs.com/en/docs/guides/acp-automation-server): `dsh` (`npm install -g @deepseek-ai/dsh`)
- [Pi](https://github.com/svkozak/pi-acp): `pi` and `pi-acp` (`npm install -g @earendil-works/pi-coding-agent pi-acp`)
- [Antigravity](https://antigravity.google/docs/ide/extensions) runs `agy acp`. With `agy` 1.6.1 and its default Google endpoint, Acpira forwards Cloud Code requests through a per-process loopback listener so Gemini can reuse prompt prefixes across native forks. Set `ACPIRA_AGY_FORK_CACHE=0` in the agent environment and restart the agent to disable forwarding. Cache hits depend on Google and the shared history.
- [Droid](https://factory.ai/product/cli): `droid` (`droid exec --output-format acp`). The copy inside the Factory desktop app is found too.
- [Hermes Agent](https://hermes-agent.nousresearch.com): `hermes` (`hermes acp`)
- [Oh My Pi](https://github.com/can1357/oh-my-pi): `omp` (`omp acp`)
- [FX](https://fx.sh): `fx` (`fx acp`)
- Any other ACP-compatible command, added in `~/.acpira/agents.json`

An agent without a CLI is greyed out in the menus. Its settings page installs it in the background with a streamed log, or shows the vendor's install command to copy or run in a terminal. Acpira notices a newly installed CLI on its own. If your network needs a proxy, set **Network proxy** in General settings. It applies to agents, their model requests, sign-ins, and installs.

Agent launch definitions belong to the machine running the agents and live in its `~/.acpira/agents.json`. The file maps agent ids to definitions, for example:

```json
{
  "opencode-custom": {
    "name": "OpenCode (custom)",
    "command": "opencode",
    "args": ["acp"]
  }
}
```

Optional fields include `env`, `login`, `install`, `requires`, `subagents` and `terminalAuth`. Using a built-in id replaces its entire definition. Save changes to apply them to new sessions. An empty `{}` restores built-in definitions. In a remote workspace, Acpira reads the remote `~/.acpira/agents.json`; local Agent settings are not inherited.

## Install

- **Desktop app.** Download the dmg for macOS, the zip for Windows, or the deb, rpm or AppImage for Linux (x64, a preview) from the [latest release](https://github.com/hotic/acpira/releases/latest). The macOS app is signed and notarized. The Windows app is a single portable, code-signed `Acpira.exe`. The macOS and Windows apps update themselves; the Linux packages do not yet.
- **VS Code and Cursor.** Install **Acpira** from the [Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=hotic.acpira) or [Open VSX](https://open-vsx.org/extension/hotic/acpira). Each release also attaches platform `.vsix` packages (**Extensions: Install from VSIX…**). Open it from the Acpira icon in the **Activity Bar**; if it is hidden, right-click the Activity Bar and enable **Acpira**. The view can be dragged to the secondary sidebar.
- **iPhone.** Open the [TestFlight invite](https://testflight.apple.com/join/8Jt98JRD) on an iPhone or scan the QR code below to install the beta. Then pair it with a computer as described in [Remote access](#remote-access).

  <a href="https://testflight.apple.com/join/8Jt98JRD"><img src="media/readme/testflight-card.png" width="320" alt="Acpira iPhone beta — scan the QR code or open the TestFlight invite"></a>

- **Android.** Download the `android.apk` from the [latest release](https://github.com/hotic/acpira/releases/latest) and install it on Android 10 or later, then pair it with your computer as described in [Remote access](#remote-access).
- **IntelliJ IDEA.** Install the plugin from the [JetBrains Marketplace](https://plugins.jetbrains.com/plugin/34192-acpira). The plugin carries the native backend for every supported platform and supports remote development with different client and backend operating systems. Open the **Acpira** tool window on the right; its title bar action opens a conversation as an editor tab.

## Get started

1. Install an agent CLI and sign in, or add a model source to the built-in agent. Add or switch accounts from the agent menu; see [Accounts](#accounts).
2. Open a conversation. In the desktop app, pick a project or start a chat without one.
3. Choose an agent, mode, and model from the toolbar below the composer, then send a message. Follow-ups sent mid-turn are queued. The square button cancels the current turn.

### Built-in agent

The **Acpira** agent sits first in the agent list. It talks to any OpenAI Chat Completions, OpenAI Responses, or Anthropic Messages endpoint.

- **Model sources.** Add an endpoint with its base URL and key on the agent's settings page. Acpira checks the connection, fetches the model list, and tests a model with one small request. Ollama and LM Studio servers running on this machine are offered with one click. Keys are kept in Acpira's secrets file.
- **Tools.** It reads and edits files, runs commands and background jobs, searches the workspace, keeps a to-do list, and fetches or searches the web. Web search is free by default, or uses Jina with your own key.
- **Plan mode and permissions.** Plan mode writes only a plan, then hands it to the usual approval card. Edits and commands ask first by default. The Permissions section switches to auto-edit or full access.
- **Context.** `AGENTS.md` files are included, and skills from `~/.agents` and the project's `.agents` work as slash commands. Long sessions compact on their own or with `/compact`.
- **Extras.** A Fast switch appears for models with a premium speed tier. A small model from Quick tasks can name new sessions.

It has been tested on GPT, Claude, Gemini, GLM, MiniMax, and DeepSeek endpoints. Other endpoints should work but are not yet verified.

### Images and files

- Paste or drop images (PNG, JPEG, GIF, or WebP, up to 10 MB). They are sent with the message.
- Drag files into the composer, or type `@` to search the workspace. The agent reads those files itself. Image files dropped this way are sent as images.
- Text files dropped from the system file manager (up to 256 KB) are embedded in the message. Binary files are not supported.

### Sessions and history

- Sessions, accounts, and secrets live in `~/.acpira` (set `ACPIRA_HOME` to override). The desktop app and every IDE share this directory, also while open at the same time.
- After a restart, Acpira resumes the session when the agent allows it; otherwise the transcript remains available as read-only history.
- **Import** in the history list shows the agent's own sessions for the current project and brings one into Acpira with its history replayed, when the agent can list and load sessions.
- Edit or retry an earlier message, fork a new session from a finished reply, or export a conversation as Markdown or JSON.
- Subagents started by Devin, Kimi Code, or Claude get their own transcript, approvals, and inspector instead of being mixed into the main conversation.
- When context usage is high, Acpira can send `/compact` automatically; you can also compact from the context panel. Compaction and provider retries appear as rows in the transcript.
- Codex and Claude sessions can work toward a goal. Hover a prompt and click its goal icon to set one. The goal strip then shows it and lets you resume or clear it.

### Accounts

Acpira can store several logins for Devin, Codex, and Claude and bind one account to each session. Credentials are supplied when a session starts, so picking a different account starts a new session. Grok and Kimi Code show the quota of their existing CLI login.

- The lower half of the agent menu lists saved accounts. Pick one to start a new session with it. **Import CLI login** reads the CLI's existing local login (for Devin, `~/.local/share/devin/credentials.toml`). **Sign in in terminal** runs the agent's login command in an isolated directory and does not change your existing local login. This also works on remote servers: copy the link and paste the code.
- Secrets are stored in `secrets.json` (file mode 600), not the OS keychain. `accounts.json` keeps metadata such as email and plan. Transcripts store only the account id.
- Each session is bound to one account. A **this session only** option on the sign-in notice (for example Devin's **Sign in with browser**) authenticates the current process only and is not saved.
- **Automatic account switch** (General settings, off by default) moves a task to another saved account when the bound one runs out of quota mid-turn, then continues the same agent session. Pick the next account by earliest reset, most remaining quota, or list order.

Agents without an account list still use their own CLI login.

### Shared configuration and hooks

- **Shared skills, MCP, and prompts.** Keep one set in `~/.agents` and in the project's `.agents/skills`, `.mcp.json`, and `AGENTS.md`. Acpira links them into each agent's own format. The **Shared** settings page creates and removes skills, manages MCP servers, edits the shared prompt, and can make every agent use it, with undo.
- **MCP injection.** Shared MCP servers are passed to every session over ACP. No CLI's configuration is edited.
- **Workspace hooks.** A project's `.agents/hooks.json` can add context, check prompts before they are sent, check edits before their approval card, and review each finished turn. It works the same for every agent. Hook scripts answer like Claude Code hooks, so existing ones can be reused.
- **Subagents.** Define cross-agent subagents on the **Orchestration** settings page with their CLI, model, effort, and mode.

### Settings

Each agent has a settings page with its install and sign-in state, adapter version, model visibility, and a read-only view of the MCP servers, skills, rules, and config files the agent loads from its own configuration. Agents can be reordered or switched off in the settings navigation. The Appearance page adjusts theme, type sizes, density, and motion.

General settings also hold notifications, the network proxy, and a CPU cap. Notifications play a chime or show a system notification when a session needs you or finishes while you look elsewhere. Both are off by default. The CPU cap keeps agents at low priority on Windows.

## Roadmap

- One place to configure models and sync settings to different agents. The built-in agent's model sources are the first step.
- Installing skills from Git repositories and URLs into the shared set.
- Per-agent instructions on top of the shared prompt.
- The phone apps on the App Store, Google Play, and AppGallery.

See the [roadmap](docs/roadmap.md) for the planned directions.

## Development

Install Node.js 22 or newer and run `pnpm install` before building, including when working only on a native target. Builds reject any source definition longer than 1,000 lines; `pnpm check:source-units` runs the same check across the checkout without compiling.

```sh
pnpm install
pnpm build          # VS Code shell (esbuild) + webview (Vite)
pnpm probe grok     # run initialize + session/new against a CLI directly
pnpm probe devin --import-local "Reply pong"   # via the account layer: import local login → authenticate → one turn
pnpm typecheck && pnpm test
pnpm package        # one build, then this platform's .vsix and (arm64 Mac) the desktop app; package:vsix / package:desktop for one
pnpm install:local  # install them: the .vsix into VS Code / Cursor, Acpira.app into /Applications
(cd rust && cargo test --workspace)                  # the engine
cd apps/intellij && ./gradlew test buildPlugin verifyPlugin   # IntelliJ plugin; buildMarketplacePlugin for the universal ZIP; buildPluginVariants for manual platform ZIPs
cd apps/desktop && node scripts/smoke.mjs            # the desktop app end to end with a fake agent
apps/ios/scripts/check.sh                            # the iOS app's tests
```

In VS Code, press F5 to launch an Extension Development Host; logs are in Output → Acpira. See [AGENTS.md](AGENTS.md) for the architecture map and protocol notes.

Stable GitHub Releases publish the platform VSIXes to Visual Studio Marketplace and Open VSX, the IntelliJ plugin to the JetBrains Marketplace, and the desktop app to the release itself. See [Publishing Acpira](docs/releasing.md) for the one-time credentials and release steps.

## License

[MIT](LICENSE) · Contact: s@asgard.sh / s@asgard.me
