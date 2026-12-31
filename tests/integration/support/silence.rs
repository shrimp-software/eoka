//! What Chrome was doing when a test failed because it, or a page, was silent.
//!
//! On macOS runners a new page or browser now and then answers nothing for as
//! long as a test waits, while the tests beside it run as ever. A second try
//! passes, so only the first can tell why.

/// Prints the stacks of this test's Chrome when it panics over a silence. A
/// no-op outside CI and on other platforms.
#[cfg(target_os = "macos")]
pub(super) fn record() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if std::env::var_os("CI").is_none() {
            return;
        }
        let usual = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            usual(info);
            let why = info.to_string();
            let silent = ["liveness probe", "DevTools pipe within", "deadline"];
            if silent.iter().any(|part| why.contains(part)) {
                print_stacks();
            }
        }));
    });
}

#[cfg(not(target_os = "macos"))]
pub(super) const fn record() {}

#[cfg(target_os = "macos")]
fn print_stacks() {
    // Chrome is this process's child, and its helpers are Chrome's. The first
    // sample takes half a minute, so a few processes have to do. All threads of
    // Chrome's own are kept: its main one has been seen waiting for a lock
    // (`_pthread_rwlock_lock_slow`) that another must hold.
    const SCRIPT: &str = r#"
date; uptime; sysctl -n vm.swapusage
ps -axo pcpu,pid,ppid,stat,etime,comm -r | cut -c1-150 | head -12
for chrome in $(pgrep -P "$1"); do
  lines=1500
  for pid in $chrome $(pgrep -P $chrome | head -8); do
    echo "== $(ps -o pid=,stat=,etime=,time= -p $pid) $(ps -o command= -p $pid | grep -oE -- '--(utility-sub-)?type=[A-Za-z._-]+' | tr '\n' ' ')"
    sudo -n sample $pid 1 -mayDie 2>/dev/null | sed -n '/Call graph/,/Total number/p' | sed -E 's/^[ +:|!]*[0-9]+ //' | cut -c1-160 | head -$lines
    lines=80
  done
done"#;
    let recorded = std::process::Command::new("bash")
        .args(["-c", SCRIPT, "bash", &std::process::id().to_string()])
        .output();
    match recorded {
        Ok(output) => eprintln!("{}", String::from_utf8_lossy(&output.stdout)),
        Err(error) => eprintln!("no record of the silence: {error}"),
    }
}
