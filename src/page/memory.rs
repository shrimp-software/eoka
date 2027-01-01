//! Frees a tab's old documents while the machine is nearly out of memory.
//!
//! Chrome keeps the documents a tab has left until its renderer collects its
//! garbage, several per tab when a tab stays on one site. It does not see a
//! container's limit, so the kernel can kill renderers over memory that
//! nobody uses.

use crate::cdp::Session;

/// Less than this free, or a quarter of the limit if that is smaller, is tight.
#[cfg(any(target_os = "linux", test))]
const RESERVE: u64 = 512 * 1024 * 1024;

/// Before a navigation: ask the page's renderer to collect its garbage if the
/// Chrome eoka started is about to run out of memory. Not waited for.
pub(crate) fn make_room(session: &Session) {
    #[cfg(target_os = "linux")]
    if session.transport().owns_chrome() && tight(std::path::Path::new("/")) {
        collect(session);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = session;
}

#[cfg(any(target_os = "linux", test))]
fn collect(session: &Session) {
    use std::sync::atomic::Ordering;
    // A page that hangs, shows a dialog or has a huge heap has not answered the
    // last one yet: another would only add to what it has to do.
    if session.collecting().swap(true, Ordering::Relaxed) {
        return;
    }
    let session = session.clone();
    crate::util::spawn_started(async move {
        let collected = session
            .transport()
            .send_to_session_str::<_, serde_json::Value>(
                session.session_id().as_str(),
                "HeapProfiler.collectGarbage",
                &serde_json::json!({}),
            )
            .await;
        session.collecting().store(false, Ordering::Relaxed);
        if let Err(error) = collected {
            tracing::debug!("collecting a page's garbage failed: {error}");
        }
    });
}

/// Whether the machine, or a control group this process is in, is nearly out
/// of memory. `root` is `/` outside tests. What cannot be read has no limit.
#[cfg(any(target_os = "linux", test))]
fn tight(root: &std::path::Path) -> bool {
    let read = |path: &std::path::Path| std::fs::read_to_string(path).unwrap_or_default();
    let meminfo = read(&root.join("proc/meminfo"));
    let (total, available) = (
        field(&meminfo, "MemTotal:").map(|kib| kib.saturating_mul(1024)),
        field(&meminfo, "MemAvailable:").map(|kib| kib.saturating_mul(1024)),
    );
    if let (Some(total), Some(available)) = (total, available) {
        if available < RESERVE.min(total / 4) {
            return true;
        }
    }
    let groups = read(&root.join("proc/self/cgroup"));
    groups.lines().any(|line| {
        let mut parts = line.splitn(3, ':').skip(1);
        let (Some(controllers), Some(path)) = (parts.next(), parts.next()) else {
            return false;
        };
        let (mount, limit, usage, cache) = if controllers.is_empty() {
            (
                "sys/fs/cgroup",
                "memory.max",
                "memory.current",
                "inactive_file",
            )
        } else if controllers.split(',').any(|name| name == "memory") {
            (
                "sys/fs/cgroup/memory",
                "memory.limit_in_bytes",
                "memory.usage_in_bytes",
                "total_inactive_file",
            )
        } else {
            return false;
        };
        let mount = root.join(mount);
        let group = mount.join(path.trim_start_matches('/'));
        // A parent's limit holds as well. In a container the path can be the
        // host's, which is not mounted: the mount itself is the group then.
        group
            .ancestors()
            .take_while(|dir| dir.starts_with(&mount))
            .any(|dir| {
                let number = |name: &str| read(&dir.join(name)).trim().parse::<u64>().ok();
                let (Some(limit), Some(usage)) = (number(limit), number(usage)) else {
                    return false;
                };
                let most = limit.saturating_sub(RESERVE.min(limit / 4));
                // The kernel drops unused file cache before it kills anything.
                usage > most
                    && usage
                        .saturating_sub(field(&read(&dir.join("memory.stat")), cache).unwrap_or(0))
                        > most
            })
    })
}

/// The number after `name` at the start of a line.
#[cfg(any(target_os = "linux", test))]
fn field(text: &str, name: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some(name)).then(|| words.next()?.parse().ok())?
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::test_peer::{connect, next_command, send_json};
    use crate::cdp::Connection;
    use serde_json::json;

    /// A tab on a fake Chrome.
    async fn tab() -> (Session, crate::cdp::test_peer::Peer) {
        let (transport, mut peer) = connect(None, std::time::Duration::from_secs(5), true).await;
        let attach = tokio::spawn(async move {
            let connection = Connection::new(transport);
            connection.attach_to_target("main").await.unwrap()
        });
        let command = next_command(&mut peer).await;
        send_json(
            &mut peer,
            json!({"id":command["id"],"result":{"sessionId":"s-main"}}),
        )
        .await;
        (attach.await.unwrap(), peer)
    }

    #[tokio::test]
    async fn the_page_is_asked_before_the_next_command_and_not_waited_for() {
        let (session, mut peer) = tab().await;
        collect(&session);
        // The page has not answered yet: no second one.
        collect(&session);
        let next = session.clone();
        tokio::spawn(async move {
            next.send::<_, serde_json::Value>("Page.navigate", &json!({}))
                .await
        });
        let command = next_command(&mut peer).await;
        assert_eq!(command["method"], "HeapProfiler.collectGarbage");
        assert_eq!(command["sessionId"], "s-main");
        // No answer to the first: the navigation does not need one.
        assert_eq!(next_command(&mut peer).await["method"], "Page.navigate");
    }

    const MIB: u64 = 1024 * 1024;

    fn machine(name: &str, available: u64, files: &[(&str, String)]) -> bool {
        let root = std::env::temp_dir().join(format!("eoka-memory-{name}-{}", std::process::id()));
        let meminfo = format!(
            "MemTotal: {} kB\nMemAvailable: {} kB\n",
            16 * 1024 * 1024,
            available / 1024
        );
        for (path, text) in files.iter().cloned().chain([("proc/meminfo", meminfo)]) {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let tight = tight(&root);
        std::fs::remove_dir_all(&root).unwrap();
        tight
    }

    #[test]
    fn a_machine_is_tight_only_when_nearly_full() {
        assert!(!machine("roomy", 4096 * MIB, &[]));
        assert!(machine("full", 300 * MIB, &[]));
    }

    #[test]
    fn a_container_is_tight_at_its_own_limit() {
        let v2 = |used: u64, cache: u64| {
            [
                ("proc/self/cgroup", "0::/app/job\n".to_owned()),
                ("sys/fs/cgroup/app/memory.max", (1500 * MIB).to_string()),
                ("sys/fs/cgroup/app/memory.current", (used * MIB).to_string()),
                (
                    "sys/fs/cgroup/app/memory.stat",
                    format!("anon 1\ninactive_file {}\n", cache * MIB),
                ),
                ("sys/fs/cgroup/app/job/memory.max", "max\n".to_owned()),
            ]
        };
        assert!(!machine("v2-half", 9000 * MIB, &v2(800, 0)));
        assert!(machine("v2-full", 9000 * MIB, &v2(1300, 10)));
        assert!(!machine("v2-cache", 9000 * MIB, &v2(1300, 600)));
        let v1 = [
            (
                "proc/self/cgroup",
                "5:cpu:/\n4:memory:/docker/abc\n0::/\n".to_owned(),
            ),
            (
                "sys/fs/cgroup/memory/memory.limit_in_bytes",
                (1000 * MIB).to_string(),
            ),
            (
                "sys/fs/cgroup/memory/memory.usage_in_bytes",
                (900 * MIB).to_string(),
            ),
        ];
        assert!(machine("v1-full", 9000 * MIB, &v1));
    }
}
