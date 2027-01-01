//! Cross-platform unit tests for Windows defaults, parsers and validation.
//! Host names and sizes are made up (`win-node01`).

use super::*;

/// Risk: missing, blank or control-character `ProgramData` values could place
/// agent config in a relative or corrupted path instead of `C:\ProgramData\LabTether`.
#[test]
fn default_config_dir_handles_overrides_and_bad_values() {
    let default = PathBuf::from(r"C:\ProgramData\LabTether");
    assert_eq!(windows_default_config_dir(None), default);
    assert_eq!(windows_default_config_dir(Some("")), default);
    assert_eq!(windows_default_config_dir(Some("   ")), default);
    assert_eq!(windows_default_config_dir(Some("///")), default);
    assert_eq!(windows_default_config_dir(Some("C:\\bad\0dir")), default);
    assert_eq!(
        windows_default_config_dir(Some(r"D:\State\")),
        PathBuf::from(r"D:\State\LabTether")
    );
    assert_eq!(windows_default_config_dir(Some("C:/ProgramData/")), default);
    assert_eq!(
        windows_default_config_dir(Some(r"C:\")),
        PathBuf::from(r"C:\LabTether")
    );
}

/// Risk: misparsing `sc.exe query` lines or matching non-`STATE` keys could
/// report a stopped, paused or missing service as running.
#[test]
fn sc_query_state_parses_known_states_and_rejects_noise() {
    let running = "\u{feff}SERVICE_NAME: LabTetherAgent\r\n        TYPE               : 10  WIN32_OWN_PROCESS\r\n        STATE              : 4  RUNNING\r\n        WIN32_EXIT_CODE    : 1  (0x1)\r\n";
    assert_eq!(parse_sc_query_state(running), ServiceRuntimeState::Running);
    assert_eq!(
        parse_sc_query_state("STATE : 1 STOPPED"),
        ServiceRuntimeState::Stopped
    );
    assert_eq!(
        parse_sc_query_state("state : 2 START_PENDING"),
        ServiceRuntimeState::StartPending
    );
    assert_eq!(
        parse_sc_query_state("STATE : 3 STOP_PENDING"),
        ServiceRuntimeState::StopPending
    );
    assert_eq!(
        parse_sc_query_state("STATE : RUNNING"),
        ServiceRuntimeState::Running
    );
    assert_eq!(
        parse_sc_query_state("STATE : 7 PAUSED"),
        ServiceRuntimeState::Unknown
    );
    assert_eq!(
        parse_sc_query_state("STATE : 99 RUNNING"),
        ServiceRuntimeState::Unknown
    );
    assert_eq!(
        parse_sc_query_state("SERVICE_NAME: RUNNING\nWIN32_EXIT_CODE : 4"),
        ServiceRuntimeState::Unknown
    );
    assert_eq!(parse_sc_query_state(""), ServiceRuntimeState::Unknown);
    assert_eq!(
        parse_sc_query_state("STATE :"),
        ServiceRuntimeState::Unknown
    );
    assert_eq!(ServiceRuntimeState::StartPending.as_str(), "start_pending");
}

/// Risk: malformed OS build strings or BOM prefixes could pollute Hub host metadata.
#[test]
fn os_version_normalizes_caption_and_build() {
    let info = parse_windows_os_version(
        "\u{feff} Microsoft Windows Server 2022 Datacenter ",
        " 20348.2849 ",
    );
    assert_eq!(info.os_name, "Windows");
    assert_eq!(info.os_edition, "Microsoft Windows Server 2022 Datacenter");
    assert_eq!(info.os_build, "20348.2849");
    assert_eq!(
        info.os_pretty_name,
        "Microsoft Windows Server 2022 Datacenter (build 20348.2849)"
    );
    let meta = info.to_metadata();
    assert_eq!(meta.get("os_build").map(String::as_str), Some("20348.2849"));

    let bad_build = parse_windows_os_version("Windows 11 Pro", "not-a-build");
    assert_eq!(bad_build.os_build, "");
    assert_eq!(bad_build.os_pretty_name, "Windows 11 Pro");
    assert!(!bad_build.to_metadata().contains_key("os_build"));

    let dots_only = parse_windows_os_version("", "...");
    assert_eq!(dots_only.os_build, "");
    assert_eq!(dots_only.os_pretty_name, "Windows");
    assert_eq!(
        parse_windows_os_version("", "26100").os_pretty_name,
        "Windows (build 26100)"
    );
}

/// Risk: reordered CSV columns, PowerShell `#TYPE` lines, empty drives, or
/// truncated quotes could underflow bytes or surface bogus disk usage.
#[test]
fn disk_csv_parses_valid_rows_and_skips_malformed_entries() {
    let csv = concat!(
        "\u{feff}#TYPE Selected.System.Management.Automation.PSCustomObject\r\n",
        "\"Node\",\"FreeSpace\",\"DeviceID\",\"Size\"\r\n",
        "\"win-node01\",\"250\",\"C:\",\"1000\"\r\n",
        "\"win-node01\",\"\",\"D:\",\"\"\r\n",
        "\"win-node01\",\"10\",\"E:\",\"0\"\r\n",
        "\"win-node01\",\"200\",\"F:\",\"100\"\r\n",
        "\"win-node01\",\"50\",\"\",\"100\"\r\n",
        "\"win-node01\",\"unterminated\r\n",
        "\"win-node01\",\"100\",\"G:\",\"400\"\r\n"
    );
    let disks = parse_windows_disk_csv(csv);
    assert_eq!(disks.len(), 2);
    assert_eq!(disks[0].device_id, "C:");
    assert_eq!(disks[0].total_bytes, 1000);
    assert_eq!(disks[0].free_bytes, 250);
    assert_eq!(disks[0].used_bytes, 750);
    assert!((disks[0].used_percent - 75.0).abs() < f64::EPSILON);
    assert_eq!(disks[1].device_id, "G:");
    assert!((disks[1].used_percent - 75.0).abs() < f64::EPSILON);

    assert!(parse_windows_disk_csv("").is_empty());
    assert!(parse_windows_disk_csv("C:,1000,250").is_empty());
}

/// Risk: missing fields, swapped free/total values, zero total RAM, or KiB
/// overflow could emit NaN, panic or report 0% used memory.
#[test]
fn memory_kv_parses_kib_and_fails_closed() {
    let sample = "\u{feff}----- \r\nCaption=Microsoft Windows 11 Pro\r\nTotalVisibleMemorySize=16384\r\nFreePhysicalMemory=4096\r\n";
    let mem = parse_windows_memory_kv(sample).unwrap();
    assert_eq!(mem.total_bytes, 16384 * 1024);
    assert_eq!(mem.free_bytes, 4096 * 1024);
    assert_eq!(mem.used_bytes, 12288 * 1024);
    assert!((mem.used_percent - 75.0).abs() < f64::EPSILON);

    let colon = "TotalVisibleMemorySize : 1000\nFreePhysicalMemory     : 250";
    assert_eq!(
        parse_windows_memory_kv(colon).unwrap().used_bytes,
        750 * 1024
    );

    assert!(parse_windows_memory_kv("").is_none());
    assert!(parse_windows_memory_kv("TotalVisibleMemorySize=1024").is_none());
    assert!(parse_windows_memory_kv("TotalVisibleMemorySize=0\nFreePhysicalMemory=0").is_none());
    assert!(
        parse_windows_memory_kv("TotalVisibleMemorySize=100\nFreePhysicalMemory=200").is_none()
    );
    assert!(
        parse_windows_memory_kv(&format!(
            "TotalVisibleMemorySize={}\nFreePhysicalMemory=1",
            u64::MAX
        ))
        .is_none()
    );
    assert!(parse_windows_memory_kv("TotalVisibleMemorySize=abc\nFreePhysicalMemory=1").is_none());
    assert!(
        parse_windows_memory_kv("TotalVisibleMemorySize=1024\nFreePhysicalMemory=bad").is_none()
    );
}

/// Risk: accepting metacharacters, flags, path traversal or oversized service
/// names allows command injection or unintended `sc.exe` options.
#[test]
fn service_name_validator_accepts_safe_names_and_blocks_injection() {
    for ok in [
        DEFAULT_WINDOWS_SERVICE_NAME,
        "W32Time",
        "com.docker.service",
        "my_svc-01",
        "a",
    ] {
        assert_eq!(validate_windows_service_name(ok), Ok(()), "{ok}");
    }
    let too_long = "a".repeat(MAX_WINDOWS_SERVICE_NAME_LEN + 1);
    for bad in [
        "",
        " ",
        "LabTetherAgent ",
        "-delete",
        ".hidden",
        "foo..bar",
        "a/b",
        r"a\b",
        "svc;whoami",
        "svc&calc",
        "svc|dir",
        "$(cmd)",
        "`cmd`",
        "svc name",
        "svc\"name",
        "svc'name",
        "svc$1",
        "svc%PATH%",
        "svc\nSTOP",
        "svc\0name",
        "svc:1",
        too_long.as_str(),
    ] {
        assert!(
            validate_windows_service_name(bad).is_err(),
            "expected rejection for {bad:?}"
        );
    }
}

/// Risk: services with a space or a dollar sign in their name, like those of SQL Server,
/// are on the page but cannot be started or stopped there.
#[test]
fn every_name_that_windows_allows_for_a_service_is_accepted() {
    for ok in [
        "MSSQL$SQLEXPRESS",
        "Bonjour Service",
        "CDPUserSvc_1a2b3",
        "Café (x86)",
    ] {
        assert_eq!(validate_existing_service_name(ok), Ok(()), "{ok}");
    }
    let too_long = "a".repeat(MAX_WINDOWS_SERVICE_NAME_LEN + 1);
    for bad in [
        "",
        "a/b",
        r"a\b",
        "svc\nSTOP",
        "svc\0name",
        too_long.as_str(),
    ] {
        assert!(validate_existing_service_name(bad).is_err(), "{bad:?}");
    }
}
