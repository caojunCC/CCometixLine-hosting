# CCometixLine

[English](README.md) | [中文](README.zh.md)

A fast, composable status line for Claude Code, written in Rust, with a full-screen configurator.

![Language:Rust](https://img.shields.io/static/v1?label=Language&message=Rust&color=orange&style=flat-square)
![License:MIT](https://img.shields.io/static/v1?label=License&message=MIT&color=blue&style=flat-square)

![CCometixLine in Claude Code](assets/hero.webp)

## Hosting service edition (this fork)

This repository is a fork of [Haleclipse/CCometixLine](https://github.com/Haleclipse/CCometixLine) (MIT) for Claude Code pointed at a hosting service with `ANTHROPIC_BASE_URL`, where the service relays inference through a subscription account. What differs from upstream:

- **Account limits from the start of a session**: upstream's `quota.5h`, `quota.7d` and `quota.eta` read only the `rate_limits` Claude Code puts in the status line input, and only after the first answer; some managed clients never send it. This edition also reads the 5-hour and 7-day windows of the account the token is routed to from the service's `GET /v1/limits`, so they show before the first answer. When the service saw a newer answer on the account than this session last reported (someone else, or another device, on the same account), the service's figures win.
- **The hosting route**: the new `hosting.route` metric shows the account the token is routed to. When something is wrong it shows the state instead: `stopped` (the runtime isn't running), `runtime down` (it doesn't answer), `no route` (the token has no route), `token invalid` (the token is refused) or `offline` (the service doesn't answer).
- **No outside requests**: upstream's update checks against npm, npmmirror and GitHub are removed. Apart from the hosting service Claude Code itself uses, this edition makes no network requests; local commands such as `git` run as before.
- **Default preset `hosting`**: Unicode glyphs, no Nerd Font needed. One line with the model, context, the 5h/7d pace bars, the run-out estimate and the routed account:

```text
◆ Sonnet 4.6 │ ◔ 34% │ 5h ▀▀▀▀▀▀▀▀ 42% · 18:13 ⇣14% │ 7d ▀▀▀▀▀▀▀▀ 13% · Fri 20:00 ⇣42%        ☁ acc-team
```

In each `▀` cell of a pace bar, the upper half is the share of the limit used and the lower half the share of the window gone by. `⇡8%` means use runs 8 points ahead of the clock, `⇣` behind it, `±0%` level. If the current pace would use up a limit before it resets, the line ends with `⇥ 5h limit in 25:43`.

### How it works

- **Service address**: `[hosting] base_url` in `config.toml`; otherwise `ANTHROPIC_BASE_URL`, from the environment first, then the `env` of the Claude settings files (the project's `.claude/settings.local.json` and `.claude/settings.json`, then the user's `settings.json`). The official API (`*.anthropic.com`, `*.claude.ai`) is never contacted.
- **Token**: `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`, then `ANTHROPIC_API_KEY`, again from the environment first and then the settings `env`: the token Claude Code itself sends to the service. It goes only to that address, as an `Authorization: Bearer` header sent by curl. curl gets it on standard input, so it never appears in command-line arguments, and it isn't written to the cache.
- **Renders never wait for the network**: a render reads only the cache under `~/.claude/ccline/state/hosting/`. When the cache is due, `ccline hosting-refresh` refreshes it in the background: limits every 60 seconds by default, the runtime every 300. A service without these endpoints (404) is asked again after an hour, and `hosting.route` stays hidden meanwhile.
- `curl` must be installed; macOS, common Linux distributions and Windows 10 or later ship it.

### Configuration

```toml
[hosting]
enabled = true            # false turns hosting support off (update checks stay off)
# base_url = "https://your-service.example"   # defaults to ANTHROPIC_BASE_URL
refresh_secs = 60         # how often limits are read, 10 seconds at least
link_refresh_secs = 300   # how often the runtime is checked
```

`hosting.route` goes on any line like other metrics. Its template fields are `account`, `environment`, `device` and `state`.

### Diagnostics

`ccline hosting` shows the service address and where the token came from (never the token), asks the service once right away, and prints the route, limits and runtime state.

### What the hosting service provides

Both endpoints are read-only, on the same entry as `POST /v1/messages`, with the same inference token (`Authorization: Bearer` or `x-api-key`).

`GET /v1/limits`: the account the token is routed to, and that account's limit windows.

```json
{
  "route": { "accountId": "acc-team", "environmentId": "env-team", "deviceId": "d1" },
  "limits": {
    "observedAt": 1764576000000,
    "status": "allowed",
    "representativeClaim": "five_hour",
    "windows": {
      "5h": { "utilization": 0.42, "resetsAt": 1764584000000, "status": "allowed" },
      "7d": { "utilization": 0.13, "resetsAt": 1764900000000, "status": "allowed" }
    }
  }
}
```

- `utilization` is a 0–1 fraction; times are Unix milliseconds. `observedAt` is when the service last saw `anthropic-ratelimit-unified-*` headers on an answer for the account. `limits` is `null` until there is one.
- An invalid token gets 401 or 403; a token without a route gets 409 with `route_unassigned` in the error message.

`GET /v1/link`: whether the routed runtime answers. This edition reads only its `runtime` field, for example `{"runtime": {"healthy": false, "error": "environment_not_running"}}`.

### Install

This edition ships only through this repository's [Releases](https://github.com/caojunCC/CCometixLine-hosting/releases) and source builds; `@cometix/ccline` on npm is upstream's and doesn't have these changes. Download and setup steps are under "Install" below.

## Highlights

- **Your session at a glance**: model and effort, directory, git, context use, prompt cache countdown and hit ratio, the 5-hour and weekly limits with your pace against the clock, cost, PR and more: 30+ metrics in all.
- **Any metric, any form**: each item can be text, a progress bar, a gauge, a sparkline or a pace bar, with three text templates for when room runs short.
- **Fits the terminal**: lines wrap between items when the terminal is narrow; a right-hand group stays flush right.
- **Looks**: four skins (plain, bracket, pill, powerline), 13 palettes that follow your terminal's colors or bring their own, Nerd Font, Unicode or ASCII glyphs, and color depth from truecolor down to none.
- **Eight presets** to start from, and your own saved alongside them.
- **A configurator** that edits everything with a live preview of sample sessions, and points Claude Code at ccline for you.
- **Accurate for third-party models**: a model registry fixes names and context windows Claude Code can't know.
- **Background tasks**: the same binary draws the line under each running subagent.
- **Light**: a render costs a few milliseconds over process start; git runs in the background, never on the render path.

## Install

Download the archive for your platform from this repository's [Releases](https://github.com/caojunCC/CCometixLine-hosting/releases), or build from source. `@cometix/ccline` on npm is upstream's, without hosting service support.

<details>
<summary>Manual download</summary>

Download the archive for your platform from [Releases](https://github.com/caojunCC/CCometixLine-hosting/releases) and put the binary at `~/.claude/ccline/ccline` (`ccline.exe` on Windows).

| Platform | Archive |
|---|---|
| Linux x64 (glibc 2.35+) | `ccline-linux-x64.tar.gz` |
| Linux x64, static | `ccline-linux-x64-static.tar.gz` |
| Linux arm64 | `ccline-linux-arm64.tar.gz` |
| Linux arm64, static | `ccline-linux-arm64-static.tar.gz` |
| macOS Intel | `ccline-macos-x64.tar.gz` |
| macOS Apple Silicon | `ccline-macos-arm64.tar.gz` |
| Windows x64 | `ccline-windows-x64.zip` |

```bash
mkdir -p ~/.claude/ccline
tar -xzf ccline-macos-arm64.tar.gz
mv ccline ~/.claude/ccline/ && chmod +x ~/.claude/ccline/ccline
```

</details>

<details>
<summary>Build from source</summary>

```bash
git clone https://github.com/caojunCC/CCometixLine-hosting.git
cd CCometixLine-hosting
cargo build --release
mkdir -p ~/.claude/ccline
cp target/release/ccometixline ~/.claude/ccline/ccline
```

</details>

## Set up Claude Code

Run `ccline` in a terminal. The first run walks you through checking your font, picking a preset and pointing Claude Code at ccline; the **Claude Code** page shows the change to `settings.json` before writing it, and keeps a backup.

Or edit `~/.claude/settings.json` yourself:

```json
{
  "statusLine": {
    "type": "command",
    "command": "~/.claude/ccline/ccline",
    "padding": 0
  },
  "subagentStatusLine": {
    "type": "command",
    "command": "~/.claude/ccline/ccline"
  }
}
```

`subagentStatusLine` is optional: it draws ccline's line under each background task. `~` works on Windows too (Claude Code 2.1.47+); with a global npm install, `"command": "ccline"` also works.

## Presets

![Presets](assets/presets.webp)

| Preset | Lines | Look | What it shows |
|---|---|---|---|
| `cometix` (default) | 1 | plain, terminal colors | Classic look: model, directory, git, context and cache |
| `minimal` | 1 | plain, no icons | Model, context, cache and cost |
| `dashboard` | 3 | pill, Catppuccin Mocha | Identity and git; context, its trend, 5-hour pace and cache; code activity |
| `budget` | 2 | plain, Tokyo Night | 5-hour and weekly limits with pace and run-out, spend rates; context, compaction and cache |
| `cache-aware` | 2 | plain, Rosé Pine | The usual line; cache countdown bar, hit ratio, misses and their cause |
| `focus` | 2 | plain, Unicode | A wide context gauge, growth per turn, room before compaction, cache |
| `zen` | 1 | ASCII, no color | Works in any terminal |
| `powerline` | 1 | powerline, Tokyo Night | Powerline segments with a 5-hour gauge |

Apply one in the configurator: all of it, only its layout, or only its look. Save your own setup as a preset with `N` on the Presets page; it is a file in `~/.claude/ccline/presets/`.

## The configurator

Run `ccline` (or `ccline -c`). Six pages, switched with `1`–`6`; every change shows at once in the preview bar, drawn by the same code as the real status line.

| Page | What it does |
|---|---|
| 1 Home | Checks your setup (Claude Code version, its status line settings, `config.toml`, `models.toml`, updates) with a key to fix each problem, and shows your line with your last real session |
| 2 Presets | The gallery, each card rendered live |
| 3 Layout | Pick metrics from the library, arrange them on lines and sides, and tune the selected item: form, bar glyphs and cells, templates, icon, colors, thresholds |
| 4 Style | Skin, palette, glyphs, color depth, fill, and color overrides on top of the palette |
| 5 Models | The model registry: unrecognized ids from recent sessions, your rules with hit counts, and a tester |
| 6 Claude Code | `statusLine`, `subagentStatusLine` and `refreshInterval`, update checks, the companion mod |

![Layout page](assets/tui-layout.webp)

The icon picker covers all 10,617 icons of Nerd Fonts 3.5.1, searchable by name, class (`md-`, `fa-`, `cod-` …), codepoint or a pasted glyph.

![Icon picker](assets/tui-icons.webp)

Keys everywhere: `^S` save, `^Z` / `^Y` undo and redo, `^P` command palette, `[` `]` sample session, `-` `+` preview width, `{` color depth, `}` glyphs, `?` help, `q` quit.

## Metrics

| Category | Metrics |
|---|---|
| Identity | `model` (with reasoning effort), `output_style`, `vim`, `agent` |
| Session | `session_name`, `duration` |
| Context | `context`, `context.trend`, `context.to_compact`, `context.breakdown`¹ |
| Quota | `quota.5h`, `quota.7d`, `quota.spend`, `quota.eta` |
| Cost | `cost`, `cost.rate` (per hour), `cost.today` (all sessions) |
| Cache | `cache` (time until cold, hit ratio, misses), `cache.cold_cost` |
| Code | `dir`, `git`, `repo`, `pr`, `worktree`, `lines` |
| Activity, timing | `activity.tools`¹, `activity.agents`¹, `timing.ttft`¹, `timing.tps`¹ |
| System | `cc_version`, `update` |
| Custom | `cmd`: the first line of any shell command, cached and run in the background |

¹ Needs the companion mod and Claude Code 2.1.287+. `cache` and `quota.spend` need Claude Code 2.1.251+. The configurator marks what your Claude Code can't show and won't let you add it.

Items show only when they have something to say: the cache when Claude Code reports one, the update when a newer ccline is out, `output_style` unless it is the default.

`quota.5h` and `quota.7d` draw a two-row pace bar by default: the upper row is what you have used, the lower row how much of the window has passed. `⇡8%` means you are 8 points ahead of the clock, `⇣` behind, `±0%` on pace.

Background task lines have their own metrics: `task.label`, `task.name`, `task.status`, `task.elapsed` and `task.trend`, next to session metrics such as `model` and `context`.

## Configuration

Everything lives in `~/.claude/ccline/` (`CCLINE_HOME` moves it). The configurator writes `config.toml`; you can edit it by hand too:

```toml
preset  = "cometix"
palette = "terminal"
skin    = "plain"
glyphs  = "nerd"
separator = " | "

[[line]]
left = [
  "model",
  { metric = "dir", icon_color = "bright_yellow" },
  "git",
  { metric = "context", widget = "text", format = "{pct}%[ · {tokens} tokens]" },
  "cache",
]
right = ["update"]

[[line]]
left = [{ metric = "quota.5h", cells = 10 }, { metric = "quota.7d", cells = 10 }]
right = [{ metric = "cmd", options = { run = "kubectl config current-context", cache_s = 30 } }]
```

Each `[[line]]` has a `left` and a `right` group; the right one is flush right. An item is a metric id, or a table:

| Key | Meaning |
|---|---|
| `metric` | Metric id |
| `widget` | `text`, `bar`, `gauge`, `sparkline` or `pace` |
| `bar`, `cells` | Bar glyphs (`blocks`, `eighths`, `shapes`, `dots`, `braille`, `ascii`) and length |
| `format`, `compact`, `minimal` | Text templates: `{field}` inserts a value, `[ … ]` drops its contents when a field inside is empty |
| `icon` | Icon override; `""` for none |
| `color`, `fg`, `icon_color` | A palette token (`accent`, `warn`, `cache` …), a color name (`bright_yellow`), `#rrggbb`, `256:n` or `16:n` |
| `levels`, `coloring` | Warning thresholds such as `[[50, "warn"], [80, "crit"]]`; `steps` or `gradient` |
| `options` | Metric options, such as `dir`'s `style` or `cmd`'s `run` |

Palettes: `terminal` (follows your terminal theme), `catppuccin-mocha`, `catppuccin-latte`, `dracula`, `nord`, `tokyo-night`, `rose-pine`, `gruvbox`, `anthropic-clay`, and v1's powerline colors as `powerline-dark`, `powerline-light`, `powerline-rose-pine` and `powerline-tokyo-night`. Your own go in `palettes/*.toml`; `[palette_overrides]` changes single tokens.

A config that fails to parse never blanks the status line: ccline draws the default preset and adds `! config` at the end.

### Third-party models

Claude Code assumes a 200k window for models it doesn't know, so the context percentage of a third-party model can be wrong. `models.toml` sets the right name and window:

```toml
[[models]]
pattern = "kimi-k2"
display_name = "Kimi K2"
context_limit = 256000
match = "contains"          # contains, prefix, exact or regex

[[context_modifiers]]
pattern = "[1m]"
display_suffix = " 1M"
context_limit = 1000000
```

The Models page lists the ids it has seen that nothing recognizes, so you can add a rule with one key.

## Companion mod

On Claude Code 2.1.287+ an optional mod passes ccline what the status line input lacks: time to first token, output speed, running tools and agents, what fills the context, and the exact auto-compact point. It draws nothing itself.

```bash
ccline mod install     # or from the Claude Code page
ccline mod status
ccline mod uninstall
```

Live values need Claude Code to redraw the status line on a timer: set `refreshInterval` to 2 seconds on the Claude Code page.

## Commands

| Command | |
|---|---|
| `ccline` | Opens the configurator in a terminal; renders the status line when Claude Code pipes it a session |
| `ccline preview` | Renders your config with the built-in sample sessions (`--all`, `-s <name or JSON file>`, `--subagent`, `--list`) |
| `ccline update` | This edition doesn't check for updates; it shows the Releases address |
| `ccline hosting` | Shows the hosting service address and token source, and reads the route, limits and runtime state once now |
| `ccline mod` | Installs, updates or removes the companion mod |

## Requirements

- Claude Code 2.1.153 or newer; some metrics need newer, see above.
- A [Nerd Font](https://www.nerdfonts.com/) for icons, powerline and pills. Without one, use the `unicode` or `ascii` glyphs: the configurator's font check helps you choose.
- Git, for the `git` metric.

## Upgrading from v1

v2 is a rewrite with a new config format; it doesn't read v1's `config.toml` or themes. Pick a preset in the configurator to start; `cometix` keeps v1's look (this edition's default preset is `hosting`). `models.toml` carries over unchanged. `--theme` and the Claude Code patcher are gone.

## Development

```bash
cargo build
cargo test             # unit tests and snapshots of every preset in every sample session
cargo build --release
```

## Related projects

- [tweakcc](https://github.com/Piebald-AI/tweakcc): customize Claude Code's themes, thinking verbs and more.

## License

[MIT](LICENSE). The original author is Haleclipse ([CCometixLine](https://github.com/Haleclipse/CCometixLine)); the hosting service changes are MIT as well.

## Star History

[![Star History Chart](https://api.star-history.com/svg?repos=Haleclipse/CCometixLine&type=Date)](https://star-history.com/#Haleclipse/CCometixLine&Date)
