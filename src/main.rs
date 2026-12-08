//! lmstudio-ratatui — an LM Studio-style TUI for remote LM Studio-compatible servers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{self, Event as InputEvent};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{execute, queue};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use lmstudio_ratatui::api::{LmsApi, LmStudioClient, MockServer};
use lmstudio_ratatui::app::App;
use lmstudio_ratatui::config::Config;
use lmstudio_ratatui::ui;
use lmstudio_ratatui::worker::{self, Command};

struct Args {
    url: Option<String>,
    api_key: Option<String>,
    demo: bool,
    config_path: PathBuf,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        url: None,
        api_key: None,
        demo: false,
        config_path: Config::default_path(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--url" | "-u" => args.url = Some(it.next().ok_or("--url requires a value")?),
            "--api-key" => args.api_key = Some(it.next().ok_or("--api-key requires a value")?),
            "--config" => {
                let p = it.next().ok_or("--config requires a value")?;
                args.config_path = PathBuf::from(p);
            }
            "--demo" => args.demo = true,
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}

fn print_usage() {
    println!(
        "lmstudio-ratatui — LM Studio-style TUI for remote servers\n\n\
         USAGE:\n    lmstudio-ratatui [OPTIONS]\n\n\
         OPTIONS:\n\
         \x20   --url, -u <URL>     server base URL (default from config or http://127.0.0.1:1234)\n\
         \x20   --api-key <KEY>     bearer token for servers that require auth\n\
         \x20   --config <PATH>     config file (default ~/.config/lmstudio-ratatui/config.json)\n\
         \x20   --demo              run against the built-in mock backend (no server needed)\n\
         \x20   -h, --help          print this help\n\n\
         KEYS: 1/2/3 views · ? help · see the in-app help for all bindings."
    );
}

fn main() {
    if let Err(e) = run() {
        // Terminal may already be restored by the panic hook; best effort.
        restore_terminal();
        eprintln!("lmstudio-ratatui: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let mut cfg = Config::load_from(&args.config_path)
        .map_err(|e| format!("cannot read config {}: {e}", args.config_path.display()))?;
    if let Some(url) = &args.url {
        cfg.base_url = url.clone();
    }
    if let Some(key) = &args.api_key {
        cfg.api_key = Some(key.clone());
    }

    // Build the backend.
    let backend: Arc<dyn LmsApi> = if args.demo {
        Arc::new(MockServer::new())
    } else {
        Arc::new(
            LmStudioClient::new(&cfg.base_url, cfg.api_key.clone())
                .map_err(|e| format!("invalid --url: {e}"))?,
        )
    };

    let (cmd_tx, ev_rx, api_thread) = worker::spawn(Arc::clone(&backend));
    let base_display = if args.demo {
        "demo".to_string()
    } else {
        cfg.base_url.clone()
    };
    let mut app = App::new(
        cmd_tx.clone(),
        &cfg,
        base_display,
        args.demo,
        args.config_path.clone(),
    );

    // Terminal setup with panic-safe restore.
    enable_raw_mode().map_err(|e| format!("raw mode: {e}"))?;
    let mut stdout = std::io::stdout();
    queue!(stdout, EnterAlternateScreen).map_err(|e| e.to_string())?;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));
    let mut terminal = Terminal::new(CrosstermBackend::new(std::io::stdout()))
        .map_err(|e| format!("terminal: {e}"))?;
    terminal.hide_cursor().map_err(|e| e.to_string())?;

    let result = event_loop(&mut terminal, &mut app, &ev_rx);

    // Clean shutdown.
    let _ = cmd_tx.send(Command::Shutdown);
    let _ = api_thread.join();
    terminal.show_cursor().ok();
    restore_terminal();
    result
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    app: &mut App,
    ev_rx: &std::sync::mpsc::Receiver<worker::Event>,
) -> Result<(), String> {
    loop {
        terminal.draw(|frame| ui::draw(frame, app)).map_err(|e| format!("draw: {e}"))?;

        if event::poll(Duration::from_millis(50)).map_err(|e| format!("poll: {e}"))? {
            if let InputEvent::Key(key) = event::read().map_err(|e| format!("read: {e}"))? {
                app.handle_key(key);
            }
        }

        // Drain all pending worker events without blocking.
        let mut progress = true;
        while progress {
            match ev_rx.try_recv() {
                Ok(ev) => app.apply_event(ev),
                Err(std::sync::mpsc::TryRecvError::Empty) => progress = false,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => progress = false,
            }
        }

        app.tick();
        if app.should_quit {
            return Ok(());
        }
    }
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let mut stdout = std::io::stdout();
    let _ = execute!(stdout, LeaveAlternateScreen);
}