//! Single-instance forwarding: a second launch (e.g. from an `nxm://` link)
//! hands its arguments to the running instance over a localhost socket.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::engine::Engine;

const PORT_FILE: &str = "instance.port";

/// Try to send `args` to a running instance. Returns true when delivered.
pub fn forward(data_root: &Path, args: &[String]) -> bool {
    let Ok(port) = std::fs::read_to_string(data_root.join(PORT_FILE)) else { return false };
    let Ok(port) = port.trim().parse::<u16>() else { return false };
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else { return false };
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut payload = String::from("VORTEX-RS 1\n");
    for a in args {
        payload.push_str(&a.replace('\n', " "));
        payload.push('\n');
    }
    payload.push('\n');
    if stream.write_all(payload.as_bytes()).is_err() {
        return false;
    }
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).is_ok() && reply.trim() == "OK"
}

/// Listen for forwarded arguments; each is handed to `on_args` on a background thread.
pub fn listen(engine: &Arc<Engine>, on_args: impl Fn(Vec<String>) + Send + Sync + 'static) -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    std::fs::write(engine.paths.root.join(PORT_FILE), port.to_string())?;
    let on_args = Arc::new(on_args);
    std::thread::Builder::new().name("vortex-ipc".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let on_args = on_args.clone();
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut reader = BufReader::new(&stream);
                let mut header = String::new();
                if reader.read_line(&mut header).is_err() || header.trim() != "VORTEX-RS 1" {
                    return;
                }
                let mut args = Vec::new();
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) if line.trim().is_empty() => break,
                        Ok(_) => args.push(line.trim_end().to_string()),
                        Err(_) => return,
                    }
                }
                let _ = (&stream).write_all(b"OK\n");
                on_args(args);
            });
        }
    })?;
    Ok(())
}

/// Open a URL in the default browser.
pub fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        // Not `cmd /c start`: cmd would split the URL at '&'.
        std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn().map(|_| ())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn().map(|_| ())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Steam's links go to Steam itself: no desktop has to know them (Gaming Mode).
        let program = if url.starts_with("steam://") { "steam" } else { "xdg-open" };
        let mut command = std::process::Command::new(program);
        crate::runtime::leave_steam(&mut command);
        command.arg(url).spawn().map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn forward_without_instance_fails() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!super::forward(dir.path(), &["nxm://x".into()]));
    }
}
