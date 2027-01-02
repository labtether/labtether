//! Programs with the rights of an administrator, started by an app without them, and how such a
//! program says something back.

use std::ffi::OsString;
use std::fs::File;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Read};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_CANCELLED, GetLastError, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    PeekNamedPipe,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetExitCodeProcess, INFINITE, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

use crate::to_wide;
use crate::tray::own_front_window;

/// The code of the error when the person says no to the question of Windows.
pub const REFUSED: i32 = ERROR_CANCELLED as i32;

/// A program that runs as an administrator.
#[derive(Debug)]
pub struct Elevated(OwnedHandle);

impl Elevated {
    /// Asks the person, and returns when the program runs or the person said no.
    pub fn start(program: &Path, args: &[String], is_visible: bool) -> io::Result<Self> {
        let file = program
            .to_str()
            .ok_or_else(|| io::Error::other("the path of the program has unknown letters"))?;
        let line = command_line(args)?;
        let owner = own_front_window() as isize;
        // The shell wants a thread that is set up for it, and the one of the caller is not ours.
        std::thread::scope(|scope| {
            scope
                .spawn(|| ask(file, &line, owner, is_visible))
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("the question ended too early")))
        })
    }

    /// The exit code, when the program has ended.
    pub fn wait(&self) -> io::Result<u32> {
        // SAFETY: the handle is open for as long as `self`.
        let waited = unsafe { WaitForSingleObject(self.0.as_raw_handle(), INFINITE) };
        if waited != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        let mut code = 0;
        // SAFETY: the handle is open, and `code` is a number that Windows writes to.
        if unsafe { GetExitCodeProcess(self.0.as_raw_handle(), &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(code)
    }
}

fn ask(file: &str, line: &str, owner: isize, is_visible: bool) -> io::Result<Elevated> {
    let (verb, file, line) = (to_wide("runas"), to_wide(file), to_wide(line));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: owner as _,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: line.as_ptr(),
        nShow: if is_visible { SW_SHOWNORMAL } else { SW_HIDE },
        ..SHELLEXECUTEINFOW::default()
    };
    let kind = (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32;
    // SAFETY: this thread is new, so nothing has set it up in another way.
    let is_set_up = unsafe { CoInitializeEx(null(), kind) } >= 0;
    // SAFETY: `info` says how large it is, and its texts end with a zero and live across the call.
    let done = unsafe { ShellExecuteExW(&mut info) };
    let error = io::Error::last_os_error();
    if is_set_up {
        // SAFETY: this ends what the call above began, on the same thread.
        unsafe { CoUninitialize() };
    }
    if done == 0 {
        return Err(error);
    }
    if info.hProcess.is_null() {
        return Err(io::Error::other("Windows started no program"));
    }
    // SAFETY: the handle is new, and nothing else owns or closes it.
    Ok(Elevated(unsafe {
        OwnedHandle::from_raw_handle(info.hProcess)
    }))
}

/// One line that a Windows program takes apart into exactly these arguments.
fn command_line(args: &[String]) -> io::Result<String> {
    let mut line = String::new();
    for arg in args {
        if arg.contains('\0') {
            return Err(io::Error::other("an argument has a zero in it"));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push('"');
        let mut backslashes = 0;
        for letter in arg.chars() {
            match letter {
                '\\' => backslashes += 1,
                // Backslashes count double before a quote, and the quote needs one more.
                '"' => {
                    line.extend(std::iter::repeat_n('\\', backslashes + 1));
                    backslashes = 0;
                }
                _ => backslashes = 0,
            }
            line.push(letter);
        }
        line.extend(std::iter::repeat_n('\\', backslashes));
        line.push('"');
    }
    Ok(line)
}

/// Where a program with more rights leaves its words for this one. It is a pipe and not a file:
/// a name among the pipes cannot be a link to a file, so the other program can write there
/// without harm, whoever gave it the name.
pub struct Mailbox {
    pipe: File,
    name: String,
}

const PIPES: &str = r"\\.\pipe\";
/// A letter of this size fits without a reader.
pub const LETTER_BYTES: usize = 12 * 1024;

impl Mailbox {
    /// `name` is the beginning of its name.
    pub fn open(name: &str) -> io::Result<Self> {
        let chance = RandomState::new().build_hasher().finish();
        let name = format!("{name}-{}-{chance:016x}", std::process::id());
        let path = to_wide(&format!("{PIPES}{name}"));
        // SAFETY: the name ends with a zero; without attributes the pipe is for this account and
        // administrators to write to.
        let pipe = unsafe {
            CreateNamedPipeW(
                path.as_ptr(),
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                0,
                LETTER_BYTES as u32,
                0,
                null(),
            )
        };
        if pipe == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the handle is new, and nothing else owns or closes it.
        let pipe = unsafe { File::from_raw_handle(pipe) };
        Ok(Self { pipe, name })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// What was written. The writer has ended by now, so this does not wait.
    pub fn read(mut self) -> String {
        let mut waiting = 0;
        // SAFETY: the pipe is open, and `waiting` is a number that Windows writes to.
        let done = unsafe {
            PeekNamedPipe(
                self.pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut waiting,
                null_mut(),
            )
        };
        let mut bytes = vec![0; if done == 0 { 0 } else { waiting as usize }];
        match self.pipe.read_exact(&mut bytes) {
            Ok(()) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => String::new(),
        }
    }
}

/// The path to write a letter to. `None` for everything that is no mailbox with this beginning.
pub fn mailbox_path(beginning: &str, name: &str) -> Option<String> {
    let rest = name.strip_prefix(beginning)?.strip_prefix('-')?;
    let is_plain = rest
        .chars()
        .all(|letter| letter.is_ascii_alphanumeric() || letter == '-');
    is_plain.then(|| format!("{PIPES}{name}"))
}

/// Held by the only program with this name in the session of the person.
#[derive(Debug)]
pub struct OnlyOne(#[allow(dead_code)] OwnedHandle);

impl OnlyOne {
    /// `None` when another program has the name.
    pub fn claim(name: &str) -> io::Result<Option<Self>> {
        let name = to_wide(&format!(r"Local\{name}"));
        // SAFETY: the name ends with a zero, and there are no attributes.
        let raw = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
        // SAFETY: the call takes nothing and returns the result of the one before.
        let result = unsafe { GetLastError() };
        if raw.is_null() {
            // One that runs as an administrator does not let this program look at it.
            return if result == ERROR_ACCESS_DENIED {
                Ok(None)
            } else {
                Err(io::Error::from_raw_os_error(result as i32))
            };
        }
        // SAFETY: the handle is new, and nothing else owns or closes it.
        let held = unsafe { OwnedHandle::from_raw_handle(raw) };
        Ok((result != ERROR_ALREADY_EXISTS).then_some(Self(held)))
    }
}

/// `C:\Windows\System32`, from Windows and not from a variable that somebody can set.
pub fn system_directory() -> io::Result<PathBuf> {
    let mut path = [0u16; 260];
    // SAFETY: Windows writes at most as many letters as the number says.
    let length = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    let path = path
        .get(..length)
        .ok_or_else(|| io::Error::other("the path of Windows is too long"))?;
    Ok(PathBuf::from(OsString::from_wide(path)))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

    use super::*;

    unsafe fn text(part: *const u16) -> String {
        let letters = (0..).map(|at| {
            // SAFETY: the caller gives a text with a zero at its end, where this stops.
            let letter = unsafe { part.add(at) };
            // SAFETY: as above.
            unsafe { *letter }
        });
        let letters: Vec<u16> = letters.take_while(|&letter| letter != 0).collect();
        String::from_utf16(&letters).unwrap()
    }

    fn taken_apart(line: &str) -> Vec<String> {
        let line = to_wide(&format!("program.exe {line}"));
        let mut count = 0;
        // SAFETY: the line ends with a zero, and `count` is a number that Windows writes to.
        let parts = unsafe { CommandLineToArgvW(line.as_ptr(), &mut count) };
        assert!(!parts.is_null());
        // SAFETY: Windows returned `count` addresses, which stay until the memory is given back.
        let found = unsafe { std::slice::from_raw_parts(parts, count as usize) };
        let found = found[1..].iter().map(|&part| {
            // SAFETY: each address is a text that ends with a zero.
            unsafe { text(part) }
        });
        let found = found.collect();
        // SAFETY: Windows gave this memory with `LocalAlloc`, and nothing uses it any more.
        unsafe { LocalFree(parts.cast()) };
        found
    }

    /// Risk: a path with a space, a quote or a backslash at its end becomes other arguments for
    /// a program that runs as an administrator.
    #[test]
    fn windows_finds_the_same_arguments() {
        let odd = [
            "",
            " ",
            "plain",
            r"C:\Program Files\LabTether\",
            r#"C:\a b\" -Command "calc"#,
            r#"\\"\"#,
            r#""""#,
            "a\tb",
            "%PATH% & ^ | < > ' $(calc) `",
            "ä€日",
        ];
        let odd: Vec<String> = odd.iter().map(|&it| it.to_owned()).collect();
        assert_eq!(taken_apart(&command_line(&odd).unwrap()), odd);
        assert!(command_line(&["a\0b".to_owned()]).is_err());
    }

    /// Risk: the words of the installer are lost because it has ended before the app reads them,
    /// or the app waits for ever for an installer that never wrote any.
    #[test]
    fn a_letter_is_there_after_its_writer_has_gone() {
        let words = "ä".repeat(LETTER_BYTES / 2);
        let mailbox = Mailbox::open("labtether-test").unwrap();
        let path = mailbox_path("labtether-test", mailbox.name()).unwrap();
        let mut letter = File::options().write(true).open(path).unwrap();
        letter.write_all(words.as_bytes()).unwrap();
        drop(letter);
        assert_eq!(mailbox.read(), words);
        assert_eq!(Mailbox::open("labtether-test").unwrap().read(), "");
    }

    /// Risk: somebody starts the part with the rights of an administrator with the name of a
    /// file, and it writes there.
    #[test]
    fn only_a_mailbox_gets_a_letter() {
        for wrong in [
            r"C:\Windows\System32\drivers\etc\hosts",
            r"app-1\..\..\..\C:\file",
            "app-1/../x",
            "other-1-2",
            "app",
        ] {
            assert_eq!(mailbox_path("app", wrong), None, "{wrong}");
        }
    }

    /// Risk: two starts give two icons.
    #[test]
    fn a_name_is_claimed_once() {
        let name = format!("LabTetherTest{}", std::process::id());
        let first = OnlyOne::claim(&name).unwrap();
        assert!(first.is_some());
        assert!(OnlyOne::claim(&name).unwrap().is_none());
        drop(first);
        assert!(OnlyOne::claim(&name).unwrap().is_some());
    }
}
