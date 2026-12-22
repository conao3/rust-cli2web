use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use std::env;
use std::fs;
use std::io;
use std::process::Command;
use std::time::Duration;

fn run_probe_command() -> String {
    let script = concat!(
        "echo \"Kernel: $(uname -srm)\"; ",
        "echo \"PID: $$  UID: $(id -u)  CWD: $(pwd)\"; ",
        "echo \"Files in /demo/work:\"; ",
        "ls -lh /demo/work | sed 's/^/  /' ; ",
        "echo \"Memory:\"; ",
        "head -n 3 /proc/meminfo | sed 's/^/  /'"
    );
    match Command::new("/bin/sh").args(["-c", script]).output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            format!(
                "[fork/exec /bin/sh -> exit {}]\n{}{}",
                out.status.code().unwrap_or(-1),
                stdout,
                stderr
            )
        }
        Err(err) => format!("Failed to spawn subprocess: {err}"),
    }
}

fn load_workspace_files() -> Vec<(String, String)> {
    let mut entries: Vec<String> = fs::read_dir(".")
        .ok()
        .into_iter()
        .flat_map(|rd| rd.flatten())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();

    if entries.is_empty() {
        return vec![(
            "(empty)".to_string(),
            "No sample files found in current directory.".to_string(),
        )];
    }

    entries
        .into_iter()
        .map(|name| {
            let content = fs::read_to_string(&name)
                .unwrap_or_else(|e| format!("<unable to read {name}: {e}>"));
            (name, content)
        })
        .collect()
}

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(err);
        }
        let backend = CrosstermBackend::new(stdout);
        match Terminal::new(backend) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(err) => {
                let _ = execute!(io::stdout(), LeaveAlternateScreen);
                let _ = disable_raw_mode();
                Err(err)
            }
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--probe" || a == "-p") {
        println!("\x1b[1;36m=== demo-tui --probe (real Linux subprocess) ===\x1b[0m");
        print!("{}", run_probe_command());
        return Ok(());
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("demo-tui: interactive ratatui TUI & Linux subprocess demo for cli2web");
        println!();
        println!("Usage:");
        println!("  demo-tui           Launch the interactive TUI");
        println!("  demo-tui --probe   Run a non-interactive Linux subprocess check");
        println!("  demo-tui --help    Show this help message");
        return Ok(());
    }

    let files = load_workspace_files();
    let mut list_state = ListState::default();
    list_state.select(Some(0));
    let mut probe_output = run_probe_command();
    let mut run_count: u32 = 1;

    let mut guard = TerminalGuard::enter()?;

    let res = (|| -> io::Result<()> {
        loop {
            let size = guard.terminal.size()?;
            guard.terminal.draw(|f| {
                let outer = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Length(3),
                        Constraint::Min(8),
                        Constraint::Length(3),
                    ])
                    .split(f.area());

                let header = Paragraph::new(Line::from(vec![
                    Span::styled(
                        " demo-tui ",
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("  Real Linux 7.x on WebAssembly (unkernel)  "),
                    Span::styled(
                        format!(
                            "PTY {}x{}  Subprocess runs: {}",
                            size.width, size.height, run_count
                        ),
                        Style::default().fg(Color::Green),
                    ),
                ]))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title("cli2web Live Demo"),
                );
                f.render_widget(header, outer[0]);

                let body = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(30), Constraint::Percentage(70)])
                    .split(outer[1]);

                let items: Vec<ListItem> = files
                    .iter()
                    .map(|(name, _)| ListItem::new(format!(" {name}")))
                    .collect();
                let list = List::new(items)
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title("Sample Files (/demo/work)"),
                    )
                    .highlight_style(
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Blue)
                            .add_modifier(Modifier::BOLD),
                    )
                    .highlight_symbol("▶");
                f.render_stateful_widget(list, body[0], &mut list_state);

                let right = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
                    .split(body[1]);

                let idx = list_state.selected().unwrap_or(0).min(files.len() - 1);
                let (selected_name, selected_content) = &files[idx];
                let preview = Paragraph::new(selected_content.as_str())
                    .wrap(Wrap { trim: false })
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(format!("Preview: {selected_name}")),
                    );
                f.render_widget(preview, right[0]);

                let probe = Paragraph::new(probe_output.as_str())
                    .style(Style::default().fg(Color::LightGreen))
                    .wrap(Wrap { trim: false })
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title("Live fork/exec Probe (press 'r' to re-run)"),
                    );
                f.render_widget(probe, right[1]);

                let footer = Paragraph::new(Line::from(vec![
                    Span::styled(
                        " ↑/↓ or j/k ",
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("select file  "),
                    Span::styled(
                        " r ",
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("re-run fork/exec probe  "),
                    Span::styled(
                        " q / Ctrl-C ",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("quit to Linux shell"),
                ]))
                .block(Block::default().borders(Borders::ALL));
                f.render_widget(footer, outer[2]);
            })?;

            if event::poll(Duration::from_millis(200))? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
                        KeyCode::Char('q') | KeyCode::Esc => break,
                        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            break;
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            let i = list_state.selected().unwrap_or(0);
                            let next = if i + 1 >= files.len() { 0 } else { i + 1 };
                            list_state.select(Some(next));
                        }
                        KeyCode::Up | KeyCode::Char('k') => {
                            let i = list_state.selected().unwrap_or(0);
                            let prev = if i == 0 { files.len() - 1 } else { i - 1 };
                            list_state.select(Some(prev));
                        }
                        KeyCode::Char('r') | KeyCode::Enter => {
                            run_count += 1;
                            probe_output = run_probe_command();
                        }
                        _ => {}
                    },
                    Event::Resize(_, _) => {}
                    _ => {}
                }
            }
        }
        Ok(())
    })();

    drop(guard);

    if let Err(err) = res {
        eprintln!("demo-tui error: {err}");
    } else {
        println!(
            "\x1b[32m[demo-tui]\x1b[0m Exited cleanly after {run_count} subprocess probe(s). Try `demo-tui --probe`!"
        );
    }
    Ok(())
}
