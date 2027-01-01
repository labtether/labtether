use super::*;

fn d(id: &str, total: u64, free: u64, used_percent: f64) -> WindowsDiskMetric {
    let (device_id, used_bytes) = (id.into(), total.saturating_sub(free));
    WindowsDiskMetric {
        device_id,
        total_bytes: total,
        free_bytes: free,
        used_bytes,
        used_percent,
    }
}

/// Risk: bad `SystemDrive` overrides could point checks at an invalid path.
#[test]
fn sys_paths_normalizes_drive() {
    assert_eq!(default_root(Some("d:/")), PathBuf::from(r"D:\"));
    assert_eq!(default_root(Some("bad\0:")), PathBuf::from(r"C:\"));
    assert_eq!(default_root(None), PathBuf::from(r"C:\"));
    assert_eq!(SysPaths::new(r"E:\").root, PathBuf::from(r"E:\"));
}

/// Risk: mount conversion could drop roots, leak zero-size disks or drop error sources.
#[test]
fn mounts_convert_and_report_root_free() {
    let disks = [
        d("C:", 1000, 250, 75.0),
        d(r"D:\", 2000, 1500, 25.0),
        d("E:", 0, 0, 0.0),
    ];
    let list = mounts::mount_list_from(&disks);
    assert_eq!(list.mounts.len(), 2);
    assert_eq!(list.mounts[0].mount_point, r"C:\");
    assert_eq!(list.mounts[0].used, 750);
    assert_eq!(root_avail(&disks, Path::new(r"c:\")), "250");
    assert_eq!(root_avail(&disks, Path::new(r"Z:\")), "");
    let err = mounts::MountListError::MountTable(std::io::Error::other("cim"));
    assert!(err.to_string().contains("mount table") && Error::source(&err).is_some());
}

/// Risk: malformed CSV, redacted MACs, loopbacks or IPv6 zones could corrupt network/metadata output.
#[test]
fn interfaces_parse_and_pick_identity() {
    let csv = "\u{feff}\"RxPackets\",\"TxPackets\",\"RxBytes\",\"TxBytes\",\"Ips\",\"Mtu\",\"MacAddress\",\"Status\",\"Name\"\r\n\"10\",\"20\",\"1000\",\"2000\",\"127.0.0.1/8\",\"1500\",\"00-00-00-00-00-00\",\"Up\",\"Loopback Pseudo-Interface 1\"\r\n\"30\",\"40\",\"3000\",\"4000\",\"fe80::1%12/64;192.0.2.10/24;bad/99\",\"1500\",\"AA-BB-CC-DD-EE-FF\",\"Up\",\"Ethernet, Primary\"\r\n\"5\",\"6\",\"500\",\"600\",\"198.51.100.7/24\",\"1400\",\"02-00-00-00-00-00\",\"Disconnected\",\"Wi-Fi\"\r\n";
    let rows = interfaces::parse_interface_csv(csv);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].mac, "aa:bb:cc:dd:ee:ff");
    assert_eq!(rows[1].mac, "");
    assert_eq!(rows[0].ips, vec!["fe80::1/64", "192.0.2.10/24"]);
    assert_eq!(net_totals(&rows), (3500, 4600));
    let meta = finish_meta(BTreeMap::new(), &rows, true);
    assert_eq!(meta["ip_address"], "192.0.2.10");
    assert_eq!(meta["tailscale_installed"], "true");
}

/// Risk: counter resets, zero dt, NaN metrics or bad PATH entries could emit bogus telemetry or paths.
#[test]
fn sample_clamps_and_rates_safely() {
    let t0 = Instant::now();
    let t1 = t0 + std::time::Duration::from_secs(10);
    let mem = WindowsMemoryMetric {
        total_bytes: 1000,
        free_bytes: 400,
        used_bytes: 600,
        used_percent: 60.0,
    };
    let disks = [d("C:", 1000, 200, 80.0)];
    let (m, ds) = (Some(&mem), Some(&disks[..]));
    let mut s = Sampler::new(SysPaths::new(r"C:\"));
    let s1 = s.apply(Some(f64::NAN), m, ds, Some((1000, 2000)), t0);
    let s2 = s.apply(Some(125.0), m, ds, Some((1500, 1000)), t1);
    assert_eq!(s1.cpu_percent, 0.0);
    assert_eq!(s1.disk_percent, 80.0);
    assert_eq!(s2.cpu_percent, 100.0);
    assert_eq!(s2.net_tx_bytes_per_sec, 0.0);
    assert!((s2.net_rx_bytes_per_sec - 50.0).abs() < f64::EPSILON);
    let z = s.apply(None, None, None, Some((1600, 1200)), t1);
    assert_eq!(z.net_rx_bytes_per_sec, 0.0);
    assert_eq!(s.apply(None, None, None, None, t1).net_rx_bytes, 0.0);
    assert!(!cmd_exists("dir/cmd", r"C:\Tools"));
}

/// Risk: Windows sampler queries fixed drives on every 15s heartbeat instead of
/// reusing the 60s disk cache like Linux and macOS.
#[test]
fn disk_cache_reuses_value_within_interval_and_refreshes_after() {
    let mut sampler = Sampler::new(SysPaths::new(r"C:\"));
    let t0 = Instant::now();
    let mut calls = 0;
    let first = sampler.cached_disk_percent(t0, || {
        calls += 1;
        42.0
    });
    let cached = sampler.cached_disk_percent(t0 + Duration::from_secs(30), || {
        calls += 1;
        99.0
    });
    let refreshed = sampler.cached_disk_percent(t0 + DISK_EVERY + Duration::from_secs(1), || {
        calls += 1;
        55.0
    });
    assert_eq!((first, cached, refreshed, calls), (42.0, 42.0, 55.0, 2));
}

/// Risk: `notes.txt` could not become `Notes.txt`, or a rename could replace another file.
#[cfg(target_os = "windows")]
#[test]
fn rename_changes_only_the_case_and_never_replaces() {
    let dir = std::env::temp_dir().join(format!("labtether-rename-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("folder");
    std::fs::write(dir.join("notes.txt"), "one").expect("first file");
    std::fs::write(dir.join("other.txt"), "two").expect("second file");
    let root = crate::windows::scoped_fs::ScopedRoot::open(&dir).expect("root");
    let case = root.rename_new("notes.txt", "Notes.txt");
    let taken = root.rename_new("Notes.txt", "other.txt");
    let names: Vec<_> = std::fs::read_dir(&dir)
        .expect("list")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    let other = std::fs::read_to_string(dir.join("other.txt")).expect("read");
    std::fs::remove_dir_all(&dir).expect("remove");
    assert!(case.is_ok(), "{case:?}");
    assert_eq!(taken.unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
    assert!(names.contains(&"Notes.txt".into()), "{names:?}");
    assert_eq!(other, "two");
}
