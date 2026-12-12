use std::collections::HashMap;
use std::os::unix::process::ExitStatusExt;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use super::{
    collect_memory_probe_output, macos_process_tree_mib, parse_macos_footprint_bytes,
    parse_ps_process_trees, run_memory_probe,
};

#[tokio::test]
async fn memory_probe_timeout_kills_and_reaps_the_child() -> Result<(), Box<dyn std::error::Error>>
{
    let mut child = Command::new("/bin/sh")
        .args(["-c", "read -r line"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    // With the writer retained, the shell builtin cannot exit on its own,
    // even once Child::wait closes the stdin handle owned by Child.
    let _stdin = child.stdin.take().ok_or("missing probe stdin")?;

    let output = tokio::time::timeout(
        Duration::from_secs(5),
        collect_memory_probe_output(&mut child, Duration::from_millis(25)),
    )
    .await?;
    assert!(
        output.is_none(),
        "a timed-out probe must not produce a sample"
    );
    let status = child.try_wait()?.ok_or("timed-out child was not reaped")?;
    assert!(
        status.signal().is_some(),
        "the probe was not terminated: {status}"
    );
    Ok(())
}

#[tokio::test]
async fn partial_footprint_probe_uses_ps_rss_for_each_missing_process()
-> Result<(), Box<dyn std::error::Error>> {
    let ps = "\
100 1 512
101 100 1535
102 100 1024
103 101 256
200 1 100
201 200 100
300 1 700
301 300 700";
    let footprint = "\
Root [100]: Footprint: 262144 B
Zero [102]: Footprint: 0 B
Grandchild [103]: Footprint: 263168 B
Child [201]: Footprint: 972800 B";
    let mut command = Command::new("/bin/sh");
    command.args([
        "-c",
        "printf '%s\\n' \"$1\"; exit 1",
        "footprint fixture",
        footprint,
    ]);
    let (status, stdout) = run_memory_probe(&mut command, Duration::from_secs(5))
        .await
        .ok_or("missing partial probe output")?;
    assert_eq!(status.code(), Some(1));

    let (trees, rss_kib) = parse_ps_process_trees(ps, &[100, 200, 300, 400]);
    let footprint_bytes = parse_macos_footprint_bytes(&String::from_utf8(stdout)?);
    // Root 100 is missing a child sample and includes a valid zero. Root 200
    // itself is missing. Root 300 is missing every footprint measurement.
    assert_eq!(
        macos_process_tree_mib(&trees, &footprint_bytes, &rss_kib),
        HashMap::from([(100, 2), (200, 2), (300, 2)])
    );
    Ok(())
}
