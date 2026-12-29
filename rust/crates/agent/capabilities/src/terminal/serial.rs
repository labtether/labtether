//! Safe local hardware serial port console backend powered by `serial2` (zero `unsafe`).

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use serial2::SerialPort;

use super::session::{
    BackendControl, StartedBackend, TERMINAL_OUTPUT_CHUNK_BYTES, TERMINAL_OUTPUT_DRAIN_TIMEOUT,
};

const READ_TIMEOUT: Duration = Duration::from_millis(100);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const BREAK_DURATION: Duration = Duration::from_millis(250);
const ALLOWED_BAUD_RATES: [u32; 11] = [
    1_200, 2_400, 4_800, 9_600, 19_200, 38_400, 57_600, 115_200, 230_400, 460_800, 921_600,
];

/// Validates a requested serial device path against platform hardware serial prefixes.
pub fn validate_serial_device_path(raw: &str) -> Result<String, String> {
    if raw.chars().any(char::is_control) {
        return Err("invalid serial device path".to_owned());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || trimmed.contains("..")
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err("invalid serial device path".to_owned());
    }
    let valid_unix = [
        "/dev/ttyS",
        "/dev/ttyUSB",
        "/dev/ttyACM",
        "/dev/ttyAMA",
        "/dev/ttyTHS",
        "/dev/serial/by-id/",
        "/dev/serial/by-path/",
        "/dev/cu.",
        "/dev/tty.",
    ]
    .iter()
    .any(|prefix| trimmed.starts_with(prefix) && trimmed.len() > prefix.len());
    let valid_windows = {
        let stripped = trimmed
            .strip_prefix(r"\\.\")
            .unwrap_or(trimmed)
            .to_ascii_uppercase();
        stripped.strip_prefix("COM").is_some_and(|n| {
            !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
        })
    };
    if !valid_unix && !valid_windows {
        return Err(format!(
            "unsupported serial device path '{trimmed}' (expected e.g. /dev/ttyUSB0, /dev/cu.*, or COM3)"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validates and resolves the requested baud rate (`0` defaults to `115200`).
pub fn validate_baud_rate(baud: u32) -> Result<u32, String> {
    let resolved = if baud == 0 { 115_200 } else { baud };
    if !ALLOWED_BAUD_RATES.contains(&resolved) {
        return Err(format!("unsupported serial baud rate {resolved}"));
    }
    Ok(resolved)
}

/// Control handle for an active local hardware serial session.
pub struct SerialControl {
    port: Arc<SerialPort>,
    stopped: Arc<AtomicBool>,
    done: Arc<(Mutex<bool>, Condvar)>,
}

impl SerialControl {
    pub fn close(&self) {
        self.stopped.store(true, Ordering::Release);
        let (lock, cond) = &*self.done;
        let mut finished = lock.lock().unwrap_or_else(|p| p.into_inner());
        *finished = true;
        cond.notify_all();
    }

    pub fn send_break(&self) {
        let port = Arc::clone(&self.port);
        let _ = thread::Builder::new()
            .name("serial-break".to_owned())
            .spawn(move || {
                if port.set_break(true).is_ok() {
                    thread::sleep(BREAK_DURATION);
                    let _ = port.set_break(false);
                }
            });
    }
}

struct SerialReader {
    port: SerialPort,
    stopped: Arc<AtomicBool>,
}

impl Read for SerialReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.stopped.load(Ordering::Acquire) {
                return Ok(0);
            }
            match self.port.read(buf) {
                Ok(n) => return Ok(n),
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

struct SerialWriter {
    port: Arc<SerialPort>,
    stopped: Arc<AtomicBool>,
}

impl Write for SerialWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "serial console closed",
            ));
        }
        self.port.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Opens a hardware serial port in 8N1 raw mode and builds a [`StartedBackend`] for `TerminalManager`.
pub fn start_serial_backend(device_path: &str, baud_rate: u32) -> Result<StartedBackend, String> {
    let path = validate_serial_device_path(device_path)?;
    let baud = validate_baud_rate(baud_rate)?;

    let mut port = SerialPort::open(&path, baud)
        .map_err(|err| format!("failed to open serial port '{path}' at {baud} baud: {err}"))?;
    let _ = port.set_read_timeout(READ_TIMEOUT);
    let _ = port.set_write_timeout(WRITE_TIMEOUT);
    let _ = port.discard_buffers();

    let mut reader_port = port
        .try_clone()
        .map_err(|err| format!("failed to clone serial port handle '{path}': {err}"))?;
    let _ = reader_port.set_read_timeout(READ_TIMEOUT);

    let port = Arc::new(port);
    let stopped = Arc::new(AtomicBool::new(false));
    let done = Arc::new((Mutex::new(false), Condvar::new()));

    let waiter_done = Arc::clone(&done);
    let waiter = Box::new(move || {
        let (lock, cond) = &*waiter_done;
        let mut finished = lock.lock().unwrap_or_else(|p| p.into_inner());
        while !*finished {
            finished = cond.wait(finished).unwrap_or_else(|p| p.into_inner());
        }
    });

    Ok(StartedBackend {
        reader: Box::new(SerialReader {
            port: reader_port,
            stopped: Arc::clone(&stopped),
        }),
        writer: Box::new(SerialWriter {
            port: Arc::clone(&port),
            stopped: Arc::clone(&stopped),
        }),
        backend: BackendControl::Serial(SerialControl {
            port,
            stopped,
            done,
        }),
        waiter,
        output_chunk: TERMINAL_OUTPUT_CHUNK_BYTES,
        drain_timeout: TERMINAL_OUTPUT_DRAIN_TIMEOUT,
        tmux_attached: false,
        attached_tmux_path: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: accepting arbitrary paths lets a serial console open sensitive files like `/etc/shadow`.
    #[test]
    fn serial_path_allowlist_and_baud_validation_block_traversal() {
        for good in [
            "/dev/ttyUSB0",
            "/dev/ttyS0",
            "/dev/ttyACM1",
            "/dev/cu.usbserial-1410",
            "/dev/serial/by-id/usb-FTDI_FT232R-if00-port0",
            "COM3",
            r"\\.\COM12",
        ] {
            assert!(validate_serial_device_path(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "/etc/shadow",
            "/dev/ttyUSB0/../../etc/passwd",
            "/dev/ttyUSB",
            "/dev/null",
            "COM0",
            "COMabc",
            "/dev/ttyUSB0\n",
        ] {
            assert!(validate_serial_device_path(bad).is_err(), "{bad}");
        }
        assert_eq!(validate_baud_rate(0), Ok(115_200));
        assert_eq!(validate_baud_rate(9_600), Ok(9_600));
        assert!(validate_baud_rate(12_345).is_err());
    }
}
