//! The help that flow-wrap and flow-watchdog print.

use super::*;

#[test]
fn binaries_show_help_on_stdout() {
    for binary in [WRAP, WATCHDOG] {
        for option in [cli::HELP, cli::SHORT_HELP] {
            let mut help = Command::new(binary);
            help.arg(option).env_remove(BOARD_KEY_ENV);
            help_text(&mut help);
            if binary == WRAP {
                help_text(help.env(BOARD_KEY_ENV, "fixture-help"));
            }
        }
    }

    // flow-wrap's help names the owner's push answers too, also after one of them.
    let mut help = Command::new(WRAP);
    help.args([cli::PUSH_APPROVED, cli::HELP])
        .env_remove(BOARD_KEY_ENV);
    let text = help_text(&mut help);
    assert!(
        text.contains(cli::PUSH_APPROVED) && text.contains(cli::PUSH_REFUSED),
        "{text}"
    );
}

/// The help text that `command` prints on stdout, with success and nothing on stderr.
fn help_text(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(output.status.success(), "status: {}", output.status);
    assert!(output.stdout.starts_with(b"usage:"));
    assert!(output.stderr.is_empty());
    String::from_utf8(output.stdout).unwrap()
}
