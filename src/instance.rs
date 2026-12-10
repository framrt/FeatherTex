use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static INSTANCE_TOKEN: OnceLock<String> = OnceLock::new();

fn instance_file_path() -> PathBuf {
    crate::recent::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("instance.port")
}

fn generate_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}_{:x}", std::process::id(), nanos)
}

fn send_paths_to_endpoint(port: u16, token: &str, paths: &[PathBuf]) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));

    let mut payload = format!("{token}\n");
    for p in paths {
        let canon = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
        payload.push_str(&canon.to_string_lossy());
        payload.push('\n');
    }
    payload.push('\n');

    if stream.write_all(payload.as_bytes()).is_err() {
        return false;
    }
    let _ = stream.flush();

    let mut reader = BufReader::new(stream);
    let mut ack = String::new();
    reader.read_line(&mut ack).is_ok() && ack.trim() == "OK"
}

/// Forwards file arguments to an already-running FeatherTex instance over loopback TCP.
/// Returns `true` if the existing instance accepted them so this process can exit immediately.
pub fn try_forward_to_running_instance(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let coord = instance_file_path();
    let Ok(raw) = std::fs::read_to_string(&coord) else {
        return false;
    };
    let mut parts = raw.split_whitespace();
    let Some(port) = parts.next().and_then(|p| p.parse::<u16>().ok()) else {
        return false;
    };
    let Some(token) = parts.next() else {
        return false;
    };
    send_paths_to_endpoint(port, token, paths)
}

/// Removes the coordination file on clean shutdown if it still belongs to this process.
pub fn cleanup_instance_file() {
    let Some(my_token) = INSTANCE_TOKEN.get() else {
        return;
    };
    let coord = instance_file_path();
    if let Ok(raw) = std::fs::read_to_string(&coord) {
        if raw.split_whitespace().nth(1) == Some(my_token.as_str()) {
            let _ = std::fs::remove_file(&coord);
        }
    }
}

fn handle_incoming_connection(stream: TcpStream, expected_token: &str) -> Option<Vec<PathBuf>> {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
    let mut reader = BufReader::new(stream);

    let mut token_line = String::new();
    reader.read_line(&mut token_line).ok()?;
    if token_line.trim() != expected_token {
        return None;
    }

    let mut paths = Vec::new();
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                let p = PathBuf::from(trimmed);
                if p.is_file() {
                    paths.push(p);
                }
                if paths.len() >= 16 {
                    break;
                }
            }
        }
    }

    let mut stream = reader.into_inner();
    let _ = stream.write_all(b"OK\n");
    let _ = stream.flush();

    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
}

fn spawn_listener_thread(tx: iced::futures::channel::mpsc::UnboundedSender<Vec<PathBuf>>) {
    let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else {
        return;
    };
    let Ok(addr) = listener.local_addr() else {
        return;
    };
    let token = INSTANCE_TOKEN.get_or_init(generate_token).clone();
    let coord = instance_file_path();
    if let Some(parent) = coord.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&coord, format!("{} {token}\n", addr.port()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&coord, std::fs::Permissions::from_mode(0o600));
    }

    for stream in listener.incoming().flatten() {
        if let Some(paths) = handle_incoming_connection(stream, &token) {
            if tx.unbounded_send(paths).is_err() {
                break;
            }
        }
    }
}

fn external_open_stream() -> impl iced::futures::Stream<Item = Vec<PathBuf>> {
    use iced::futures::{SinkExt, StreamExt};

    iced::stream::channel(16, |mut output| async move {
        let (tx, mut rx) = iced::futures::channel::mpsc::unbounded::<Vec<PathBuf>>();
        std::thread::spawn(move || spawn_listener_thread(tx));
        while let Some(paths) = rx.next().await {
            if output.send(paths).await.is_err() {
                break;
            }
        }
        std::future::pending::<()>().await;
    })
}

/// Subscription yielding file lists sent from secondary FeatherTex invocations (e.g., OS "Open with").
pub fn external_open_subscription() -> iced::Subscription<Vec<PathBuf>> {
    iced::Subscription::run(external_open_stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_paths_to_loopback_listener() {
        let dir = std::env::temp_dir().join("feathertex_instance_ipc_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let file1 = dir.join("main.tex");
        let file2 = dir.join("refs.bib");
        std::fs::write(&file1, "\\documentclass{article}\n").unwrap();
        std::fs::write(&file2, "@article{a, title={X}}\n").unwrap();

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let expected_token = "tok_test_1234";

        let handle = std::thread::spawn(move || {
            let mut results = Vec::new();
            for _ in 0..2 {
                if let Ok((stream, _)) = listener.accept() {
                    results.push(handle_incoming_connection(stream, expected_token));
                }
            }
            results
        });

        let to_send = vec![file1.clone(), file2.clone()];
        assert!(!send_paths_to_endpoint(port, "wrong_token", &to_send));
        assert!(send_paths_to_endpoint(port, expected_token, &to_send));

        let received = handle.join().unwrap();
        assert_eq!(received.len(), 2);
        assert!(received[0].is_none());
        let got = received[1].as_ref().expect("valid paths accepted");
        assert_eq!(got.len(), 2);
        assert_eq!(
            got[0],
            std::fs::canonicalize(&file1).unwrap_or(file1)
        );
        assert_eq!(
            got[1],
            std::fs::canonicalize(&file2).unwrap_or(file2)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

