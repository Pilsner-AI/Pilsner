// Linux namespace-local process identity, listener ownership, and memory sampling.
use std::{collections::BTreeSet, env, fs, io, path::Path};

struct Process {
    pid: u32,
    parent: u32,
    start: u64,
}

fn process(pid: u32) -> io::Result<Process> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let fields: Vec<_> = stat
        .rsplit_once(") ")
        .ok_or(io::ErrorKind::InvalidData)?
        .1
        .split_whitespace()
        .collect();
    let (parent, start) = (fields.get(1), fields.get(19));
    Ok(Process {
        pid,
        parent: parent
            .and_then(|x| x.parse().ok())
            .ok_or(io::ErrorKind::InvalidData)?,
        start: start
            .and_then(|x| x.parse().ok())
            .ok_or(io::ErrorKind::InvalidData)?,
    })
}

fn memory(pid: u32) -> io::Result<(u64, u64)> {
    let content = fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))?;
    let get = |label: &str| {
        content
            .lines()
            .find_map(|line| {
                line.strip_prefix(label)?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
            .ok_or(io::ErrorKind::InvalidData)
    };
    Ok((get("Rss:")?, get("Pss:")?))
}

fn probe(root: u32, exe: &Path, stamp: Option<u64>, sample_memory: bool) -> io::Result<()> {
    let root_record = process(root)?;
    if fs::read_link(format!("/proc/{root}/exe"))? != exe
        || stamp.is_some_and(|s| s != root_record.start)
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let available: Vec<_> = fs::read_dir("/proc")?
        .filter_map(|entry| {
            let pid = entry.ok()?.file_name().to_str()?.parse().ok()?;
            process(pid).ok()
        })
        .collect();
    let mut verified = BTreeSet::from([root]);
    loop {
        let before = verified.len();
        for node in &available {
            if verified.contains(&node.parent) && node.start >= root_record.start {
                verified.insert(node.pid);
            }
        }
        if before == verified.len() {
            break;
        }
    }
    let mut inodes = BTreeSet::new();
    let (mut rss, mut pss) = (0, 0);
    for &pid in &verified {
        if sample_memory {
            let (r, p) = memory(pid)?;
            rss += r;
            pss += p;
        }
        if let Ok(descriptors) = fs::read_dir(format!("/proc/{pid}/fd")) {
            for fd in descriptors.flatten() {
                if let Ok(link) = fs::read_link(fd.path())
                    && let Some(inode) = link
                        .to_str()
                        .and_then(|s| s.strip_prefix("socket:["))
                        .and_then(|s| s.strip_suffix(']'))
                {
                    inodes.insert(inode.to_owned());
                }
            }
        }
    }
    let mut ports = BTreeSet::new();
    for line in fs::read_to_string("/proc/net/tcp")?.lines().skip(1) {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.get(3) == Some(&"0A")
            && fields.get(9).is_some_and(|inode| inodes.contains(*inode))
        {
            if let Some(address) = fields[1].strip_prefix("0100007F:") {
                ports.insert(
                    u16::from_str_radix(address, 16).map_err(|_| io::ErrorKind::InvalidData)?,
                );
            }
        }
    }
    if process(root)?.start != root_record.start {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let ports: Vec<_> = ports.iter().map(u16::to_string).collect();
    let pids: Vec<_> = verified.iter().map(u32::to_string).collect();
    println!(
        "{{\"start\":{},\"ports\":[{}],\"pids\":[{}],\"rss_kib\":{rss},\"pss_kib\":{pss}}}",
        root_record.start,
        ports.join(","),
        pids.join(",")
    );
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() != 4 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let pid = args[0].parse().map_err(|_| io::ErrorKind::InvalidInput)?;
    let stamp = args[2]
        .parse::<u64>()
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    probe(
        pid,
        Path::new(&args[1]),
        (stamp != 0).then_some(stamp),
        args[3] == "memory",
    )
}
