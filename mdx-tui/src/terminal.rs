//! Terminal initialization and management

use anyhow::{Context, Result};
use crossterm::{
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::cell::Cell;
use std::sync::Once;
use std::{io, panic};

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

type Cleanup = fn() -> Result<()>;

thread_local! {
    // Only the thread running the TUI owns the console. A background worker
    // panic must not tear down the active screen.
    static PENDING_RESTORE: Cell<Option<Cleanup>> = const { Cell::new(None) };
}

fn install_panic_hook() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            // The hook runs before unwinding. Leave the alternate screen before
            // printing diagnostics, and consume the guard's cleanup only once.
            let _ = restore_pending();
            previous(info);
        }));
    });
}

fn restore_pending() -> Result<()> {
    if let Ok(Some(cleanup)) = PENDING_RESTORE.try_with(Cell::take) {
        cleanup()?;
    }
    Ok(())
}

/// Undo the modes we have started enabling, including on error or panic.
pub(super) struct RestoreGuard {
    armed: bool,
}

impl RestoreGuard {
    fn new(cleanup: Cleanup) -> Self {
        PENDING_RESTORE.set(Some(cleanup));
        Self { armed: true }
    }

    pub(super) fn restore(&mut self) -> Result<()> {
        // A suspended guard can drop after the editor's replacement guard arms.
        if std::mem::take(&mut self.armed) {
            restore_pending()?;
        }
        Ok(())
    }
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// Initialize the terminal. The caller takes responsibility for calling restore.
pub fn init() -> Result<Tui> {
    let (terminal, _guard) = init_guarded()?;
    PENDING_RESTORE.set(None);
    Ok(terminal)
}

pub(super) fn init_guarded() -> Result<(Tui, RestoreGuard)> {
    install_panic_hook();
    enable_raw_mode().context("Failed to enable raw mode")?;
    // Arm cleanup before each write since a command can fail partway through.
    let guard = RestoreGuard::new(restore_screen);
    execute!(io::stdout(), EnterAlternateScreen).context("Failed to enter alternate screen")?;
    PENDING_RESTORE.set(Some(restore));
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
            let _guard = RestoreGuard::new(|| {
                CALLS.fetch_add(1, Ordering::Relaxed);
                Ok(())
            });
            panic!("draw failed");
        });
        assert!(result.is_err());
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn panic_hook_restores_before_reporting_on_the_ui_thread() -> Result<()> {
        // Exercise process-wide hooks in a child so parallel tests keep theirs.
        const CHILD: &str = "MDX_TEST_PANIC_HOOK_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "terminal::tests::panic_hook_restores_before_reporting_on_the_ui_thread",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()?;
            let stderr = String::from_utf8(output.stderr)?;
            assert!(output.status.success(), "{stderr}");
            assert_eq!(
                stderr.lines().collect::<Vec<_>>(),
                ["report worker", "restore", "report draw"]
            );
            return Ok(());
        }

        panic::set_hook(Box::new(|info| {
            if let Some(message) = info.payload().downcast_ref::<&str>() {
                eprintln!("report {message}");
            }
        }));
        install_panic_hook();
        let _ = panic::catch_unwind(|| {
            let _guard = RestoreGuard::new(|| {
                eprintln!("restore");
                Ok(())
            });
            let _ = std::thread::spawn(|| panic!("worker")).join();
            panic!("draw");
        });
        Ok(())
    }

    #[test]
    fn explicit_restore_reports_errors_without_repeating_cleanup_on_drop() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let mut guard = RestoreGuard::new(|| {
            CALLS.fetch_add(1, Ordering::Relaxed);
            anyhow::bail!("cleanup failed")
        });
        assert!(guard.restore().is_err());
        let mut replacement = RestoreGuard::new(|| anyhow::bail!("replacement"));
        drop(guard);
        assert_eq!(
            replacement.restore().unwrap_err().to_string(),
            "replacement"
        );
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
