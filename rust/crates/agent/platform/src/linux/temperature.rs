//! Host temperature, ported from Go's `temperature.ReadCelsius` on Linux.
//!
//! Go asks gopsutil first and falls back to its own sysfs scan:
//!
//! 1. gopsutil reads every `hwmon*/temp*_input` (or, when there are none,
//!    `hwmon*/device/temp*_input`) with its `name` and `temp*_label`. A
//!    sensor that cannot be read is skipped; gopsutil counts it as a warning
//!    and still returns the others. Of the readings that came back, the
//!    plausible one (-40 to 150 °C) with the best sensor priority wins (CPU,
//!    then GPU, then board), the hottest on a tie. Only when no usable
//!    reading came back does Go go on to step 2. gopsutil's `thermal_zone`
//!    branch for hosts without hwmon never matches a file (its pattern ends
//!    in `/`), so such hosts reach step 2.
//! 2. The fallback reads `thermal_zone*/temp`, `hwmon*/temp*_input` and
//!    `hwmon*/device/temp*_input` and takes the hottest plausible value.
//!    Values above 1000 in size are millidegrees.
//!
//! When neither step finds a value, no temperature is sent.
//!
//! [`TemperatureProbe`] caches discovered sensor paths (or their absence on
//! sensorless VMs and containers) for 15 minutes so periodic heartbeats read
//! only the known sensor files instead of re-walking sysfs every 30 seconds.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::read_into;

const MIN_PLAUSIBLE: f64 = -40.0;
const MAX_PLAUSIBLE: f64 = 150.0;
pub(crate) const RESCAN_EVERY: Duration = Duration::from_secs(15 * 60);

/// Both steps failed; the text follows Go's error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("gopsutil temperature probe failed: {sensors}; linux sysfs fallback failed: {fallback}")]
pub struct TemperatureError {
    pub sensors: String,
    pub fallback: String,
}

/// One sensor as gopsutil names it (`<hwmon name>_<label>`).
#[derive(Debug, Clone, PartialEq)]
pub struct SensorReading {
    pub key: String,
    pub celsius: f64,
}

#[derive(Debug, Clone)]
struct CachedHwmonSensor {
    path: PathBuf,
    priority: i32,
}

#[derive(Debug, Clone)]
enum Discovered {
    Hwmon(Vec<CachedHwmonSensor>),
    Fallback(Vec<PathBuf>),
    None,
}

/// Stateful Linux sysfs temperature probe that caches discovered sensor paths.
#[derive(Debug, Default)]
pub struct TemperatureProbe {
    discovered: Option<(Discovered, Instant)>,
}

impl TemperatureProbe {
    /// Reads the preferred temperature under `sys`, reusing cached sensor paths
    /// for up to [`RESCAN_EVERY`]. Re-scans immediately if a cached sensor set
    /// stops yielding plausible readings.
    pub fn read_celsius(
        &mut self,
        sys: &Path,
        now: Instant,
        buf: &mut String,
    ) -> Result<f64, TemperatureError> {
        if let Some((discovered, at)) = &self.discovered
            && now.duration_since(*at) < RESCAN_EVERY
        {
            match discovered {
                Discovered::None => {
                    return Err(TemperatureError {
                        sensors: "no usable temperature samples returned".to_owned(),
                        fallback: "no linux temperature sensor files discovered".to_owned(),
                    });
                }
                Discovered::Hwmon(sensors) => {
                    if let Some(celsius) = read_cached_hwmon(sensors, buf) {
                        return Ok(celsius);
                    }
                }
                Discovered::Fallback(paths) => {
                    if let Some(celsius) = read_cached_fallback(paths, buf) {
                        return Ok(celsius);
                    }
                }
            }
        }
        self.discover_and_read(sys, now, buf)
    }

    fn discover_and_read(
        &mut self,
        sys: &Path,
        now: Instant,
        buf: &mut String,
    ) -> Result<f64, TemperatureError> {
        let direct = hwmon_inputs(sys, false);
        let (hwmon_files, device_files) = if direct.is_empty() {
            let dev = hwmon_inputs(sys, true);
            (dev.clone(), dev)
        } else {
            (direct, Vec::new())
        };

        let mut cached = Vec::with_capacity(hwmon_files.len());
        let mut best_hwmon: Option<(i32, f64)> = None;
        let mut warnings = 0usize;
        for file in &hwmon_files {
            let dir = file.parent().unwrap_or(Path::new("/"));
            let base = file
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.split('_').next())
                .unwrap_or_default();
            let label = match read_into(&dir.join(format!("{base}_label")), buf) {
                Ok(()) => buf.trim().to_lowercase().replace(' ', "_"),
                Err(_) => String::new(),
            };
            if read_into(&dir.join("name"), buf).is_err() {
                warnings += 1;
                continue;
            }
            let name = buf.trim();
            let priority = if label.is_empty() {
                sensor_priority(name)
            } else {
                sensor_priority(&format!("{name}_{label}"))
            };
            cached.push(CachedHwmonSensor {
                path: file.clone(),
                priority,
            });
            match read_millidegrees(file, buf) {
                Some(celsius) if celsius.is_finite() && is_plausible(celsius) => {
                    best_hwmon = pick_better(best_hwmon, priority, celsius);
                }
                Some(_) => {}
                None => warnings += 1,
            }
        }

        if let Some((_, celsius)) = best_hwmon {
            self.discovered = Some((Discovered::Hwmon(cached), now));
            return Ok(celsius);
        }

        let sensors = if warnings > 0 {
            format!("Number of warnings: {warnings}")
        } else {
            "no usable temperature samples returned".to_owned()
        };

        let mut fallback_paths: Vec<PathBuf> = glob(&sys.join("class/thermal"), "thermal_zone", "")
            .into_iter()
            .map(|dir| dir.join("temp"))
            .filter(|path| path.exists())
            .collect();
        if !hwmon_files.is_empty() && device_files.is_empty() {
            fallback_paths.extend(hwmon_files);
            fallback_paths.extend(hwmon_inputs(sys, true));
        } else {
            fallback_paths.extend(device_files);
        }

        if fallback_paths.is_empty() {
            self.discovered = Some((Discovered::None, now));
            return Err(TemperatureError {
                sensors,
                fallback: "no linux temperature sensor files discovered".to_owned(),
            });
        }

        let hottest = read_cached_fallback(&fallback_paths, buf);
        self.discovered = Some((Discovered::Fallback(fallback_paths), now));
        hottest.ok_or_else(|| TemperatureError {
            sensors,
            fallback: "linux temperature sensors discovered but no valid readings".to_owned(),
        })
    }
}

/// Reads the temperature under `sys` (`/sys` on a real host).
pub fn read_celsius(sys: &Path) -> Result<f64, TemperatureError> {
    let mut probe = TemperatureProbe::default();
    let mut buf = String::new();
    probe.read_celsius(sys, Instant::now(), &mut buf)
}

/// Go's `isPlausibleTemperature`.
pub fn is_plausible(celsius: f64) -> bool {
    (MIN_PLAUSIBLE..=MAX_PLAUSIBLE).contains(&celsius)
}

/// Go's `temperatureSensorPriority`.
pub fn sensor_priority(key: &str) -> i32 {
    let key = key.trim().to_lowercase();
    let any = |tokens: &[&str]| tokens.iter().any(|token| key.contains(token));
    if any(&[
        "cpu", "package", "tdie", "tctl", "peci", "core", "die", "soc", "ecpu", "pcpu",
    ]) {
        4
    } else if any(&["gpu", "graphics", "igpu"]) {
        3
    } else if any(&["memory", "dram", "chipset", "pch", "ambient", "board"]) {
        2
    } else {
        1
    }
}

/// Go's `selectPreferredTemperature`: the plausible reading with the
/// highest priority, the hottest among equals.
pub fn select_preferred(readings: &[SensorReading]) -> Option<(f64, &str)> {
    let mut best: Option<(i32, f64, &str)> = None;
    for reading in readings {
        let celsius = reading.celsius;
        if !celsius.is_finite() || !is_plausible(celsius) {
            continue;
        }
        let priority = sensor_priority(&reading.key);
        let better = match best {
            None => true,
            Some((best_priority, best_celsius, _)) => {
                priority > best_priority || (priority == best_priority && celsius > best_celsius)
            }
        };
        if better {
            best = Some((priority, celsius, reading.key.as_str()));
        }
    }
    best.map(|(_, celsius, key)| (celsius, key))
}

/// Go's `parseSysfsTemperatureValue`: millidegrees when above 1000 in size.
pub fn parse_sysfs_value(raw: &str) -> Option<f64> {
    let value: f64 = raw.trim().parse().ok()?;
    Some(if value.abs() > 1000.0 {
        value / 1000.0
    } else {
        value
    })
}

fn pick_better(best: Option<(i32, f64)>, priority: i32, celsius: f64) -> Option<(i32, f64)> {
    match best {
        None => Some((priority, celsius)),
        Some((best_priority, best_celsius))
            if priority > best_priority
                || (priority == best_priority && celsius > best_celsius) =>
        {
            Some((priority, celsius))
        }
        other => other,
    }
}

fn read_millidegrees(path: &Path, buf: &mut String) -> Option<f64> {
    read_into(path, buf).ok()?;
    buf.trim().parse::<f64>().ok().map(|v| v / 1000.0)
}

fn read_cached_hwmon(sensors: &[CachedHwmonSensor], buf: &mut String) -> Option<f64> {
    let mut best: Option<(i32, f64)> = None;
    for sensor in sensors {
        if let Some(celsius) = read_millidegrees(&sensor.path, buf)
            && celsius.is_finite()
            && is_plausible(celsius)
        {
            best = pick_better(best, sensor.priority, celsius);
        }
    }
    best.map(|(_, celsius)| celsius)
}

fn read_cached_fallback(paths: &[PathBuf], buf: &mut String) -> Option<f64> {
    let mut best: Option<f64> = None;
    for path in paths {
        if read_into(path, buf).is_ok()
            && let Some(celsius) = parse_sysfs_value(buf)
            && celsius.is_finite()
            && is_plausible(celsius)
        {
            best = Some(best.map_or(celsius, |prev| prev.max(celsius)));
        }
    }
    best
}

/// Entries of `dir` whose names start with `prefix` and end with `suffix`,
/// sorted, as Go's `filepath.Glob` lists them.
fn glob(dir: &Path, prefix: &str, suffix: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| {
            name.len() >= prefix.len() + suffix.len()
                && name.starts_with(prefix)
                && name.ends_with(suffix)
        })
        .collect();
    names.sort();
    names.into_iter().map(|name| dir.join(name)).collect()
}

/// `<sys>/class/<class>/<prefix>*/<sub><file prefix>*<file suffix>`.
fn glob_two(sys: &Path, class: &str, prefix: &str, sub: &str, file: (&str, &str)) -> Vec<PathBuf> {
    glob(&sys.join("class").join(class), prefix, "")
        .into_iter()
        .flat_map(|dir| glob(&dir.join(sub), file.0, file.1))
        .collect()
}

fn hwmon_inputs(sys: &Path, device: bool) -> Vec<PathBuf> {
    let sub = if device { "device" } else { "" };
    glob_two(sys, "hwmon", "hwmon", sub, ("temp", "_input"))
}
