//! Helpers shared by the integration tests.

use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

/// Write an executable from a separate process.
///
/// A file that this process has open for writing can be inherited by a child another test is forking at that moment.
/// Until that child calls exec, running the file fails with "Text file busy".
pub fn write_executable(path: &Path, body: impl AsRef<[u8]>) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(body.as_ref())
        .unwrap();
    assert!(writer.wait().unwrap().success());
}
