//! **A panic on the sim or store thread ends the process** (`DESIGN.md` L7),
//! so the supervisor starts the shard again. Without `bin/shard.rs`'s hook
//! the thread dies alone and the shard stays up, frozen, its status page
//! still answering. The real binary, because the hook is in its `main`.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn a_dead_sim_or_store_thread_takes_the_shard_with_it() {
    let dir = std::env::temp_dir().join(format!("gates-crash-exit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let content = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
    for thread in ["sim", "store"] {
        let toml = dir.join(format!("{thread}.toml"));
        std::fs::write(
            &toml,
            format!(
                "bind = \"127.0.0.1:0\"\nseed = 20260731\ncontent_dir = \"{}\"\n\
                 dev_panic = \"{thread}\"\n",
                content.display()
            ),
        )
        .expect("shard.toml");
        let log = dir.join(format!("{thread}.log"));
        let mut shard = Command::new(env!("CARGO_BIN_EXE_shard"))
            .arg(&toml)
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).expect("log"))
            .spawn()
            .expect("the shard binary starts");
        let deadline = Instant::now() + Duration::from_secs(120);
        let status = loop {
            if let Some(s) = shard.try_wait().expect("waits") {
                break Some(s);
            }
            if Instant::now() > deadline {
                let _ = shard.kill();
                let _ = shard.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let said = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            said.contains(&format!("dev_panic: the {thread} thread, as asked")),
            "the {thread} thread never panicked ({status:?}):\n{said}"
        );
        let status = status.unwrap_or_else(|| panic!("the shard outlived its {thread} thread"));
        // An abort, not the exit(1) of a boot that was refused.
        assert!(!status.success() && status.code() != Some(1), "{status}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
