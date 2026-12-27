//! Terminal initialization and management

use anyhow::{Context, Result};
use crossterm::{
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io;

pub type Tui = Terminal<CrosstermBackend<io::Stdout>>;

/// Convert untrusted text to a single printable terminal line.
/// Split multiline output before calling this so only the UI controls line breaks.
pub fn sanitize_for_terminal(input: &str) -> String {
    input
        .chars()
        .filter_map(|c| match c {
            '\t' | '\n' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

/// Undo the modes we have started enabling, including on error or panic.
pub(super) struct RestoreGuard(Option<fn() -> Result<()>>);

impl RestoreGuard {
    pub(super) fn restore(&mut self) -> Result<()> {
        match self.0.take() {
            Some(cleanup) => cleanup(),
            None => Ok(()),
        }
    }
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// Initialize the terminal. The caller takes responsibility for calling restore.
pub fn init() -> Result<Tui> {
    let (terminal, mut guard) = init_guarded()?;
    guard.0 = None;
    Ok(terminal)
}

pub(super) fn init_guarded() -> Result<(Tui, RestoreGuard)> {
    enable_raw_mode().context("Failed to enable raw mode")?;
    // Arm cleanup before each write since a command can fail partway through.
    let mut guard = RestoreGuard(Some(restore_screen));
    execute!(io::stdout(), EnterAlternateScreen).context("Failed to enter alternate screen")?;
    guard.0 = Some(restore);
    execute!(io::stdout(), EnableMouseCapture).context("Failed to enable mouse capture")?;

    let backend = CrosstermBackend::new(io::stdout());
    let terminal = Terminal::new(backend).context("Failed to create terminal")?;

    Ok((terminal, guard))
}

/// Restore the terminal to its original state
pub fn restore() -> Result<()> {
    // On Windows mouse capture saves the console input mode with raw mode on.
    // Undo it first, and attempt every step even if an earlier one fails.
    let mouse =
        execute!(io::stdout(), DisableMouseCapture).context("Failed to disable mouse capture");
    mouse.and(restore_screen())
}

fn restore_screen() -> Result<()> {
    let screen =
        execute!(io::stdout(), LeaveAlternateScreen).context("Failed to leave alternate screen");
    let raw = disable_raw_mode().context("Failed to disable raw mode");
    screen.and(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn guard_restores_on_unwind() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let result = std::panic::catch_unwind(|| {
            let _guard = RestoreGuard(Some(|| {
                CALLS.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }));
            panic!("draw failed");
        });
        assert!(result.is_err());
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn explicit_restore_reports_errors_without_repeating_cleanup_on_drop() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let mut guard = RestoreGuard(Some(|| {
            CALLS.fetch_add(1, Ordering::Relaxed);
            anyhow::bail!("cleanup failed")
        }));
        assert!(guard.restore().is_err());
        drop(guard);
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
    }

    #[test]
    #[ignore = "requires a dedicated interactive terminal"]
    fn draw_panic_restores_console() -> Result<()> {
        use crossterm::terminal::is_raw_mode_enabled;
        use std::io::IsTerminal;

        anyhow::ensure!(io::stdin().is_terminal() && io::stdout().is_terminal());
        let initial_raw = is_raw_mode_enabled()?;
        anyhow::ensure!(!initial_raw, "start this test outside raw mode");

        let result = std::panic::catch_unwind(|| -> Result<()> {
            let (mut terminal, _guard) = init_guarded()?;
            anyhow::ensure!(is_raw_mode_enabled()?);
            terminal.draw(|_| {})?;
            terminal.draw(|_| panic!("forced draw panic"))?;
            Ok(())
        });

        assert_eq!(is_raw_mode_enabled()?, initial_raw);
        match result {
            Ok(setup) => {
                setup?;
                anyhow::bail!("draw did not panic")
            }
            Err(payload) => assert_eq!(payload.downcast_ref::<&str>(), Some(&"forced draw panic")),
        }
        Ok(())
    }
}
