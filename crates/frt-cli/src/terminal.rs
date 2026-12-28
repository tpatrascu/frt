//! Asks for something that nobody else should see.

use std::io::{self, BufRead, IsTerminal, Write};
use std::os::fd::AsRawFd;

use crate::Result;

/// Read one line. A terminal does not show it. Without one, for example on a server, the question is
/// left out too.
pub fn secret(question: &str) -> Result<String> {
    let input = io::stdin();
    let hidden = if input.is_terminal() {
        eprint!("{question}: ");
        _ = io::stderr().flush();
        Some(Hidden::new(input.as_raw_fd())?)
    } else {
        None
    };
    let mut line = String::new();
    let read = input.lock().read_line(&mut line);
    if hidden.is_some() {
        eprintln!();
    }
    let read = read.map_err(|err| format!("cannot read the input: {err}"))?;
    if read == 0 {
        return Err(format!(
            "the input has ended before the answer to '{question}'"
        ));
    }
    Ok(line.trim_end_matches(['\n', '\r']).to_owned())
}

/// Shows what is typed again when it is dropped.
struct Hidden {
    terminal: i32,
    before: libc::termios,
}

impl Hidden {
    fn new(terminal: i32) -> Result<Self> {
        let error = || {
            let err = io::Error::last_os_error();
            format!("the terminal cannot hide what you type: {err}")
        };
        // SAFETY: both calls only use the struct while they run.
        unsafe {
            let mut before: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(terminal, &mut before) != 0 {
                return Err(error());
            }
            let mut hidden = before;
            hidden.c_lflag &= !libc::ECHO;
            if libc::tcsetattr(terminal, libc::TCSAFLUSH, &hidden) != 0 {
                return Err(error());
            }
            Ok(Self { terminal, before })
        }
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { libc::tcsetattr(self.terminal, libc::TCSAFLUSH, &self.before) };
    }
}
