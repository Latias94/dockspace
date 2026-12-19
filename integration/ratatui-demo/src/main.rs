//! Interactive terminal entrypoint (plus `--smoke` headless verification mode).

use std::io::{self, Write as _};
use std::time::Duration;

use dockspace_ratatui_demo::{RatatuiDockApp, split_status_bar};
use ratatui::Terminal;
use ratatui::backend::{Backend, TestBackend};
use ratatui::crossterm::event::{
    self, DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture, Event,
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};

struct TerminalCleanupGuard;

impl Drop for TerminalCleanupGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        let _ = execute!(
            stdout,
            DisableFocusChange,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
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
    println!(
        "ratatui-demo v{} headless smoke passed (100x30 buffer rendered).",
        env!("CARGO_PKG_VERSION")
    );
    Ok(())
}

fn run_interactive_terminal() -> Result<(), Box<dyn std::error::Error>> {
    let app = RatatuiDockApp::demo()?;
    enable_raw_mode()?;
    let _cleanup = TerminalCleanupGuard;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableFocusChange
    )?;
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
        app.tick();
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
            continue;
        }
        match read_event()? {
            Event::Key(key) if should_quit(key) => break,
            Event::Key(key)
                if key.kind != KeyEventKind::Release
                    && matches!(key.code, KeyCode::Char('r' | 'R')) =>
            {
                app = RatatuiDockApp::demo()?;
            }
            Event::Resize(_, _) => resized = true,
            event => app.handle_event(event)?,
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

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::{ItemId, TabKey};
    use dockspace_ratatui_demo::logical_point_to_cell;
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    #[test]
    fn run_loop_polls_dwell_while_the_event_queue_stays_ready() {
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = RatatuiDockApp::demo().unwrap();
        app.dockspace_mut().config_mut().hover_tab_dwell = Duration::ZERO;
        app.solve(split_status_bar(terminal.get_frame().area()).0)
            .unwrap();
        let mouse = |id, kind| {
            let tab = app
                .last_strips()
                .values()
                .flat_map(|strip| &strip.tabs)
                .find(|tab| tab.key == TabKey::Item(id))
                .unwrap();
            let (column, row) = logical_point_to_cell(tab.visible_bounds.center());
            MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            }
        };
        let outline = ItemId::const_new::<4>();
        let press = mouse(
            ItemId::const_new::<1>(),
            MouseEventKind::Down(MouseButton::Left),
        );
        let drag = mouse(outline, MouseEventKind::Drag(MouseButton::Left));
        app.handle_mouse_at(press, Duration::ZERO).unwrap();
        app.handle_mouse_at(drag, Duration::ZERO).unwrap();
        assert_eq!(app.dockspace().next_timer_deadline(), Some(Duration::ZERO));
        assert!(!app.dockspace().item_location(outline).unwrap().active);

        let mut events = [' ', 'q']
            .map(|ch| Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE)))
            .into_iter();
        run_loop(
            &mut terminal,
            app,
            |_| Ok(true),
            || {
                events
                    .next()
                    .ok_or_else(|| io::Error::other("unexpected extra event read"))
            },
        )
        .unwrap();
        assert!(buffer_to_text(terminal.backend().buffer()).contains("- RatatuiDockApp"));
    }
}
