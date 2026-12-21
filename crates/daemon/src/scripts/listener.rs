//! Confirm that the service's own process tree holds its IPv4 listener.
#[cfg(target_os = "linux")]
pub(super) fn owns_port(pid: u32, port: u16, root: &std::path::Path) -> bool {
    use std::{collections::HashSet, fs, io::Read, path::PathBuf};

    const TABLE_LIMIT: u64 = 4 * 1024 * 1024;
    const PROCESS_LIMIT: usize = 256;
    const FD_LIMIT: usize = 16_384;
    let read = |path: &str, limit| -> Option<String> {
        let mut output = String::new();
        fs::File::open(path)
            .ok()?
            .take(limit + 1)
            .read_to_string(&mut output)
            .ok()?;
        (output.len() as u64 <= limit).then_some(output)
    };
    // A saved terminal path alone does not detect a renamed or replaced checkout.
    if !fs::read_link(format!("/proc/{pid}/cwd")).is_ok_and(|cwd| cwd.starts_with(root)) {
        return false;
    }
    let Some(table) = read("/proc/net/tcp", TABLE_LIMIT) else {
        return false;
    };
    let local = u32::from_ne_bytes(std::net::Ipv4Addr::LOCALHOST.octets());
    let loopback = format!("{local:08X}:{port:04X}");
    let wildcard = format!("00000000:{port:04X}");
    let mut sockets = HashSet::new();
    for line in table.lines().skip(1) {
        let mut fields = line.split_ascii_whitespace();
        let Some(address) = fields.nth(1) else {
            continue;
        };
        if (address == loopback || address == wildcard) && fields.nth(1) == Some("0A") {
            // Reject ambiguous SO_REUSEPORT listeners unless the service owns them all.
            let Some(inode) = fields.nth(5).filter(|value| *value != "0") else {
                return false;
            };
            sockets.insert(format!("socket:[{inode}]"));
        }
    }
    if sockets.is_empty() {
        return false;
    }
    let mut stack = vec![pid];
    let mut seen = HashSet::new();
    let mut examined = 0;
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        if seen.len() > PROCESS_LIMIT {
            return false;
        }
        let proc = PathBuf::from(format!("/proc/{pid}"));
        if let Ok(fds) = fs::read_dir(proc.join("fd")) {
            for fd in fds.flatten() {
                examined += 1;
                if examined > FD_LIMIT {
                    return false;
                }
                if let Ok(value) = fd.path().read_link()
                    && let Some(socket) = value.to_str()
                {
                    sockets.remove(socket);
                }
            }
        }
        if sockets.is_empty() {
            return true;
        }
        if let Ok(tasks) = fs::read_dir(proc.join("task")) {
            for task in tasks.flatten() {
                examined += 1;
                if examined > FD_LIMIT {
                    return false;
                }
                if let Some(children) = task
                    .path()
                    .join("children")
                    .to_str()
                    .and_then(|path| read(path, 16_384))
                {
                    stack.extend(
                        children
                            .split_ascii_whitespace()
                            .filter_map(|pid| pid.parse::<u32>().ok()),
                    );
                    if stack.len() > PROCESS_LIMIT {
                        return false;
                    }
                }
            }
        }
    }
    false
}

#[cfg(not(target_os = "linux"))]
pub(super) fn owns_port(_: u32, _: u16, _: &std::path::Path) -> bool {
    false
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{
        net::{Ipv4Addr, TcpListener},
        process::{self, Command},
    };

    #[test]
    fn requires_the_listener_to_belong_to_the_service() -> std::io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let root = std::env::current_dir()?;
        let mut unrelated = Command::new("/bin/sleep").arg("30").spawn()?;
        let current_owns = owns_port(process::id(), port, &root);
        let unrelated_owns = owns_port(unrelated.id(), port, &root);
        unrelated.kill()?;
        unrelated.wait()?;
        assert!(current_owns);
        assert!(!unrelated_owns);
        Ok(())
    }
}
