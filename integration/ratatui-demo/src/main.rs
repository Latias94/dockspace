//! Interactive terminal entrypoint (plus `--smoke` headless verification mode).

use std::io::{self, Write as _};
use std::time::Duration;

use dockspace_ratatui_demo::{RatatuiDockApp, split_status_bar};
use ratatui::Terminal;
use ratatui::backend::{Backend, TestBackend};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};

struct TerminalCleanupGuard;

impl Drop for TerminalCleanupGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        let _ = execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
        let _ = stdout.flush();
        let _ = disable_raw_mode();
    }
}

fn should_quit(key: KeyEvent) -> bool {
    if key.kind == KeyEventKind::Release {
        return false;
    }
    match key.code {
        KeyCode::Char('q' | 'Q') => true,
        KeyCode::Char('c' | 'C' | 'd' | 'D') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            true
        }
        _ => false,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|arg| arg == "--smoke") {
        return run_headless_smoke();
    }
    run_interactive_terminal()
}

fn run_headless_smoke() -> Result<(), Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    let mut app = RatatuiDockApp::demo()?;
    let (dock_area, _) = split_status_bar(terminal.get_frame().area());
    let layout = app.solve(dock_area)?;
    terminal.draw(|frame| app.draw(frame, &layout))?;
    let rendered = buffer_to_text(terminal.backend().buffer());
    assert!(rendered.contains("editor.rs"));
    assert!(rendered.contains("Cargo.toml"));
    assert!(rendered.contains("Terminal"));
    println!("ratatui-demo v0.3.0 headless smoke passed (100x30 buffer rendered).");
    Ok(())
}

fn run_interactive_terminal() -> Result<(), Box<dyn std::error::Error>> {
    let app = RatatuiDockApp::demo()?;
    enable_raw_mode()?;
    let _cleanup = TerminalCleanupGuard;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let result = run_loop(&mut terminal, app, event::poll, event::read);
    let _ = terminal.show_cursor();
    result
}

fn run_loop<B: Backend>(
    terminal: &mut Terminal<B>,
    mut app: RatatuiDockApp,
    mut poll_event: impl FnMut(Duration) -> io::Result<bool>,
    mut read_event: impl FnMut() -> io::Result<Event>,
) -> Result<(), Box<dyn std::error::Error>>
where
    B::Error: 'static,
{
    let mut resized = true;
    loop {
        if resized || app.needs_redraw() {
            resized = false;
            let sz = terminal.size()?;
            let area = ratatui::layout::Rect::new(0, 0, sz.width, sz.height);
            let (dock_area, _) = split_status_bar(area);
            let layout = app.solve(dock_area)?;
            terminal.draw(|frame| app.draw(frame, &layout))?;
        }
        let wait = app
            .next_timer_wait()
            .map_or(Duration::from_millis(50), |d| {
                d.min(Duration::from_millis(50))
            });
        if !poll_event(wait)? {
            let _ = app.tick();
            continue;
        }
        match read_event()? {
            Event::Key(key) if should_quit(key) => break,
            Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Char('m' | 'M') => app.toggle_modal(),
                KeyCode::Char('b' | 'B') => app.toggle_bottom_dock(),
                KeyCode::Char('r' | 'R') => app = RatatuiDockApp::demo()?,
                _ => {}
            },
            Event::Mouse(mouse) => app.handle_mouse(mouse)?,
            Event::Resize(_, _) => resized = true,
            _ => {}
        }
    }
    Ok(())
}

fn buffer_to_text(buf: &ratatui::buffer::Buffer) -> String {
    let mut text = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            text.push_str(buf[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}
