use ccometixline::cli::{Cli, Command, ModAction, PreviewArgs};
use ccometixline::config::{Config, DepthSetting, LoadNote};
use ccometixline::env::{AutoCompact, ClaudeSettings};
use ccometixline::hosting;
use ccometixline::input::{Input, MAX_INPUT_BYTES, SubagentInput};
use ccometixline::metrics::{Commands, GitSource};
use ccometixline::models::Registry;
use ccometixline::render::ansi::{self, EmitOptions};
use ccometixline::render::span::{Span, Style};
use ccometixline::scenarios;
use ccometixline::state::{self, StateView};
use ccometixline::statusline::{self, Frame};
use ccometixline::style::palette::Token;
use chrono::{Local, Utc};
use std::io::{self, IsTerminal, Read};

fn main() {
    let cli = Cli::parse_args();

    match cli.command {
        Some(Command::Preview(args)) => return preview(args),
        Some(Command::Update) => return update(),
        Some(Command::Hosting) => return hosting_status(),
        Some(Command::HostingRefresh { what, project }) => {
            return hosting::refresh_command(&what, project.as_deref());
        }
        Some(Command::Mod { action }) => return companion(action.unwrap_or(ModAction::Status)),
        Some(Command::RefreshGit { dir }) => return state::git_cache::refresh(&dir),
        Some(Command::UpdateCheck) => {
            state::update::check(Utc::now().timestamp());
            return;
        }
        Some(Command::RefreshCmd {
            cwd,
            session,
            timeout_ms,
            run,
        }) => {
            let timeout = std::time::Duration::from_millis(timeout_ms);
            return state::cmd_cache::refresh(&run, cwd.as_deref(), session.as_deref(), timeout);
        }
        None => {}
    }

    if cli.config || io::stdin().is_terminal() {
        if !io::stdout().is_terminal() {
            eprintln!("ccline: the configuration TUI needs a terminal.");
            std::process::exit(1);
        }
        if let Err(e) = ccometixline::tui::run() {
            eprintln!("ccline: {e}");
            std::process::exit(1);
        }
        return;
    }

    run(cli.subagent);
}

fn run(subagent: bool) {
    let mut text = String::new();
    let _ = io::stdin()
        .take(MAX_INPUT_BYTES as u64)
        .read_to_string(&mut text);
    let tasks = SubagentInput::detect(&text).or_else(|| {
        // Asked for explicitly but not a task list: there is nothing to draw.
        subagent.then(SubagentInput::default)
    });
    if let Some(payload) = tasks {
        return run_subagent(&payload, &text);
    }
    let mut input = match Input::parse(&text) {
        Ok(input) => input,
        Err(e) => {
            println!("\x1b[0mccline: could not read the status line input ({e})\x1b[0m");
            return;
        }
    };
    let (config, note) = Config::load();
    let registry = Registry::load();
    let settings = ClaudeSettings::for_input(&input);
    let (now, tz) = (Utc::now().timestamp(), *Local::now().offset());
    let hosting = hosting_view(&mut input, &config, &settings, now);
    let mut view = state::observe(&input, &text, &registry, now, tz);
    view.latest_version = state::update::available(&config.update, now);
    view.hosting = hosting;
    let frame = Frame {
        now,
        tz,
        width: statusline::budget(&config, &settings),
        git: GitSource::Cached(config.git.cache_ms),
        state: view,
        compact: settings.auto_compact(),
        commands: Commands::Run {
            stdin: text.clone(),
        },
    };
    let mut lines = statusline::lines(&input, &config, &registry, frame);
    if let LoadNote::Invalid(_) = note {
        let warn = statusline::theme(&config).palette.color(Token::Warn);
        let mark = Span::styled(
            " ! ccline config",
            Style {
                fg: warn,
                ..Style::default()
            },
        );
        match lines.first_mut() {
            Some(first) => first.push(mark),
            None => lines.push(vec![mark]),
        }
    }
    let opts = EmitOptions {
        depth: config.color_depth.resolve(),
        guards: true,
    };
    println!("{}", ansi::emit(&lines, opts));
}

/// The hosting service's cached answers, after filling or refreshing the
/// session's quota windows from them (see `hosting::merge`).
fn hosting_view(
    input: &mut Input,
    config: &Config,
    settings: &ClaudeSettings,
    now: i64,
) -> Option<std::rc::Rc<hosting::View>> {
    let service = hosting::Service::detect(&config.hosting, settings)?;
    let project = ccometixline::env::project_dir(input);
    let view = service.view(
        &config.hosting,
        project.as_deref(),
        Utc::now().timestamp_millis().max(0) as u64,
    );
    let since = hosting::reported_since(input, now);
    if let Some(snapshot) = view.snapshot() {
        hosting::merge(input, snapshot, since, now);
    }
    Some(std::rc::Rc::new(view))
}

/// `ccline hosting`: the service found, and its answers asked for now.
fn hosting_status() {
    use hosting::{Fetched, Resource, Service};
    let (config, _) = Config::load();
    let project = std::env::var("CLAUDE_PROJECT_DIR").ok().or_else(|| {
        std::env::current_dir()
            .ok()
            .map(|d| d.to_string_lossy().into_owned())
    });
    let settings = ClaudeSettings::load(project.as_deref());
    let Some(service) = Service::detect(&config.hosting, &settings) else {
        eprintln!(
            "ccline: no hosting service found{}. Claude Code's ANTHROPIC_BASE_URL and its token \
             (ANTHROPIC_AUTH_TOKEN, CLAUDE_CODE_OAUTH_TOKEN or ANTHROPIC_API_KEY) are read from the \
             environment, then from the env block of Claude settings; [hosting] base_url in \
             config.toml overrides the address. The official API is never used.",
            if config.hosting.enabled {
                ""
            } else {
                " (hosting.enabled is false)"
            }
        );
        std::process::exit(1);
    };
    let problem = |f: &Fetched| match f.error.as_deref() {
        Some("offline") => "the service did not answer".to_string(),
        Some("token") => "the service refused the token".to_string(),
        Some("no_route") => "the token is not routed to an account yet".to_string(),
        Some("unsupported") => {
            "the service has no such endpoint (not a hosting service, or an older one)".to_string()
        }
        Some(other) => format!("unexpected answer ({other})"),
        None => String::new(),
    };
    println!("Service  {}", service.base);
    println!("Token    from {}", service.token_source);
    let limits = service.refresh(Resource::Limits);
    match limits.limits.as_ref() {
        Some(answer) => {
            if let Some(route) = &answer.route {
                let show = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".into());
                println!(
                    "Route    account {} · environment {} · device {}",
                    show(&route.account_id),
                    show(&route.environment_id),
                    show(&route.device_id)
                );
            }
            match &answer.limits {
                Some(snapshot) => {
                    let local = |ms: f64| {
                        chrono::DateTime::from_timestamp_millis(ms as i64)
                            .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
                            .unwrap_or_default()
                    };
                    for (name, w) in &snapshot.windows {
                        println!(
                            "Quota    {name} {}% · resets {}",
                            w.utilization
                                .map(|u| format!("{:.0}", u * 100.0))
                                .unwrap_or_else(|| "-".into()),
                            w.resets_at.map(local).unwrap_or_else(|| "-".into())
                        );
                    }
                    if let Some(at) = snapshot.observed_at {
                        println!("Seen     {}", local(at));
                    }
                }
                None => {
                    println!("Quota    none yet: the account has had no answer through the service")
                }
            }
        }
        None => println!("Quota    {}", problem(&limits)),
    }
    let link = service.refresh(Resource::Link);
    match link.link.as_ref().and_then(|l| l.runtime.as_ref()) {
        Some(runtime) if runtime.healthy => println!("Runtime  answers"),
        Some(runtime) => println!(
            "Runtime  not answering ({})",
            runtime.error.as_deref().unwrap_or("unknown")
        ),
        None => println!("Runtime  {}", problem(&link)),
    }
}

/// `subagentStatusLine`: one JSON object per task, `{"id", "content"}`.
/// Tasks whose line comes out empty are left out, so Claude Code keeps its
/// own text for them (an empty `content` would hide the task).
fn run_subagent(payload: &SubagentInput, raw: &str) {
    let (config, _) = Config::load();
    let registry = Registry::load();
    let frame = Frame {
        now: Utc::now().timestamp(),
        tz: *Local::now().offset(),
        width: None,
        git: GitSource::Cached(config.git.cache_ms),
        state: StateView::default(),
        compact: AutoCompact::default(),
        commands: Commands::Run {
            stdin: raw.to_string(),
        },
    };
    let opts = EmitOptions {
        depth: config.color_depth.resolve(),
        guards: false,
    };
    for (id, line) in statusline::subagent_lines(payload, &config, &registry, frame) {
        let content = ansi::emit(&[line], opts);
        if !content.is_empty() {
            println!("{}", serde_json::json!({ "id": id, "content": content }));
        }
    }
}

/// `ccline mod`: the companion mod's state, or installing and removing it
/// through Claude Code's own plugin commands.
fn companion(action: ModAction) {
    use ccometixline::companion::{self, Status};
    let status = companion::status();
    match action {
        ModAction::Status => {
            match &status {
                Status::NotInstalled => println!("The companion mod is not installed."),
                Status::Outdated(i) => println!(
                    "The companion mod {} is installed; this ccline has {}. Run `ccline mod install` to update it.",
                    i.version.as_deref().unwrap_or("(unknown version)"),
                    companion::version()
                ),
                Status::Current(i) => println!(
                    "The companion mod {} is installed ({} scope).",
                    companion::version(),
                    i.scope
                ),
            }
            println!(
                "It needs Claude Code 2.1.287 or newer, and writes to {}.",
                ccometixline::state::bridge::dir().display()
            );
        }
        ModAction::Install | ModAction::Uninstall => {
            let install = matches!(action, ModAction::Install);
            let steps = if install {
                companion::install_plan()
            } else {
                companion::uninstall_steps()
            };
            for s in &steps {
                println!("$ {}", companion::shown(s));
            }
            let result = if install {
                companion::install()
            } else {
                companion::uninstall()
            };
            match result {
                Ok(()) if install => println!(
                    "Installed. Restart Claude Code; set statusLine.refreshInterval (ccline's TUI can) so live data shows between turns."
                ),
                Ok(()) => println!("Removed."),
                Err(e) => {
                    eprintln!("ccline: {e}");
                    std::process::exit(1);
                }
            }
        }
    }
}

fn update() {
    use state::update::{CURRENT, RELEASES};
    println!("ccline {CURRENT} (hosting build) makes no update checks.");
    println!("Releases: {RELEASES}");
}

fn preview(args: PreviewArgs) {
    if args.list {
        println!("Scenarios:");
        for s in scenarios::SCENARIOS {
            println!("  {:<12} {}", s.name, s.summary);
        }
        return;
    }
    let (config, _) = Config::load();
    let depth = match args.color.as_str() {
        "truecolor" => DepthSetting::TrueColor,
        "256" => DepthSetting::Ansi256,
        "16" => DepthSetting::Ansi16,
        "none" => DepthSetting::None,
        _ => config.color_depth,
    }
    .resolve();
    let width = args
        .width
        .or_else(ccometixline::env::columns)
        .unwrap_or(100);
    let registry = Registry::load();
    let now = Utc::now().timestamp();
    let tz = *Local::now().offset();
    let opts = EmitOptions {
        depth,
        guards: true,
    };

    let render = |input: &Input, git: GitSource, state: StateView, compact: AutoCompact| {
        let frame = Frame {
            now,
            tz,
            width: Some(width),
            git,
            state,
            compact,
            commands: Commands::Show,
        };
        ansi::emit(&statusline::lines(input, &config, &registry, frame), opts)
    };
    let scenario = |s: &scenarios::Scenario| {
        render(
            &s.input(now),
            GitSource::Fixed(s.git()),
            s.state(now),
            AutoCompact::default(),
        )
    };

    if args.subagent {
        let frame = Frame {
            now,
            tz,
            width: Some(width),
            git: GitSource::Fixed(None),
            state: StateView::default(),
            compact: AutoCompact::default(),
            commands: Commands::Show,
        };
        let mut payload = scenarios::subagent(now);
        payload.columns = Some(width);
        for (id, line) in statusline::subagent_lines(&payload, &config, &registry, frame) {
            println!("\x1b[2m{id:>3} │\x1b[0m {}", ansi::emit(&[line], opts));
        }
        return;
    }
    if args.all {
        for s in scenarios::SCENARIOS {
            println!("\x1b[2m── {} · {}\x1b[0m", s.name, s.summary);
            println!("{}\n", scenario(s));
        }
        return;
    }
    if let Some(s) = scenarios::find(&args.scenario) {
        println!("{}", scenario(s));
        return;
    }
    match std::fs::read_to_string(&args.scenario).map(|t| Input::parse(&t)) {
        Ok(Ok(input)) => {
            // A real payload renders against the live environment, but
            // previewing must not record anything.
            let compact = ClaudeSettings::for_input(&input).auto_compact();
            println!(
                "{}",
                render(&input, GitSource::Live, StateView::default(), compact)
            )
        }
        Ok(Err(e)) => eprintln!("ccline: {} is not status line JSON: {e}", args.scenario),
        Err(_) => eprintln!(
            "ccline: no scenario or file named {:?}; see `ccline preview --list`",
            args.scenario
        ),
    }
}
