//! Reading what people type in the terminal.

use anyhow::{Result, bail};
use std::io::{BufRead, IsTerminal, Write};

/// Asks for a line without showing what is typed (passwords, tokens).
pub fn read_secret(prompt: &str) -> Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let tty = std::io::stdin().is_terminal();
    if tty {
        let _ = std::process::Command::new("stty").arg("-echo").status();
    }
    let mut line = String::new();
    let r = std::io::stdin().lock().read_line(&mut line);
    if tty {
        let _ = std::process::Command::new("stty").arg("echo").status();
        println!();
    }
    r?;
    Ok(line.trim().to_owned())
}

/// Asks for a token from `claude setup-token` without showing what is
/// typed, or reads it from stdin. A token pasted onto several lines (a
/// terminal that wrapped it copies it so) is read whole, up to an empty
/// line: one line alone would leave the rest for the shell to run. The
/// prompt shows only in a terminal, so that what a script pipes in leaves
/// the output (`--json`) as it is.
pub fn read_setup_token(prompt: &str) -> Result<String> {
    let tty = std::io::stdin().is_terminal();
    if tty {
        print!("{prompt}");
        std::io::stdout().flush()?;
        let _ = std::process::Command::new("stty").arg("-echo").status();
    }
    let r = setup_token_lines(&mut std::io::stdin().lock());
    if tty {
        let _ = std::process::Command::new("stty").arg("echo").status();
        println!();
    }
    r
}

/// The lines of a token from `claude setup-token` that `input` holds next.
fn setup_token_lines(input: &mut impl BufRead) -> Result<String> {
    let mut text = String::new();
    loop {
        let mut line = String::new();
        let read = input.read_line(&mut line)?;
        text.push_str(&line);
        if read == 0 || line.trim().is_empty() || !fctl_domain::claude::setup_token_goes_on(&text) {
            return Ok(text);
        }
    }
}

/// Asks for a line, in a terminal; `what` names the flag that answers it
/// without one.
pub fn read_line(prompt: &str, what: &str) -> Result<String> {
    if !std::io::stdin().is_terminal() {
        bail!("pass {what}: there is no terminal to ask in");
    }
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_token_wrapped_onto_lines_whole() -> Result<()> {
        let token = format!("sk-ant-oat01-{}", "a".repeat(95));
        let wrapped = format!(
            "{}\n  {}\n{}\nnext\n",
            &token[..40],
            &token[40..80],
            &token[80..]
        );
        let mut input = std::io::Cursor::new(wrapped);
        let read = setup_token_lines(&mut input)?;
        assert_eq!(
            fctl_domain::claude::setup_token(&read).as_deref(),
            Ok(token.as_str())
        );
        // What comes after it stays to be read.
        let mut rest = String::new();
        input.read_line(&mut rest)?;
        assert_eq!(rest, "next\n");
        Ok(())
    }

    #[test]
    fn stops_at_an_empty_line_or_the_end() -> Result<()> {
        let short = "sk-ant-oat01-abc\n\nnext\n";
        let mut input = std::io::Cursor::new(short);
        assert_eq!(setup_token_lines(&mut input)?, "sk-ant-oat01-abc\n\n");
        assert_eq!(
            setup_token_lines(&mut std::io::Cursor::new("sk-ant-oat01-abc"))?,
            "sk-ant-oat01-abc"
        );
        // Something else is one line.
        assert_eq!(
            setup_token_lines(&mut std::io::Cursor::new("hunter2\nnext\n"))?,
            "hunter2\n"
        );
        Ok(())
    }
}
