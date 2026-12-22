//! What a v3 Hub can and cannot do with the files of this device.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

use data_encoding::{BASE64, HEXLOWER};
use labtether_agent_core::v3_loop::{FileReplies, V3FileService};
use labtether_agent_core::ws_transport::{AgentWsFrame, MAX_WS_FRAME_BYTES};
use labtether_protocol::{DeviceFileKind, FileAnswer, FileFailureCode as Code, FileRequest};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use super::HubFiles;
use crate::files::FileManager;
use crate::files::records::UPLOAD_TEMP_PREFIX;

/// A device that offers `<dir>/home`, with `<dir>/secret` beside it.
struct Device {
    dir: PathBuf,
    files: HubFiles,
    replies: FileReplies,
    answers: mpsc::Receiver<AgentWsFrame>,
}

impl Device {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lt-hub-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let home = dir.join("home");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(dir.join("secret")).unwrap();
        fs::write(dir.join("secret/key"), "secret").unwrap();
        let manager = FileManager::with_scope(&home, &home, Some(&dir.join("state")));
        let (replies, answers) = FileReplies::channel();
        Self {
            dir,
            files: HubFiles::with_manager(manager),
            replies,
            answers,
        }
    }

    fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    fn path(&self, name: &str) -> String {
        self.home().join(name).to_string_lossy().into_owned()
    }

    async fn ask(&mut self, request: FileRequest) -> Vec<FileAnswer> {
        self.files.handle("1".to_owned(), request, &self.replies);
        let mut all = Vec::new();
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(20), self.answers.recv());
            let frame = frame.await.expect("answer in time").expect("answer");
            let bytes = serde_json::to_string(&frame).unwrap().len();
            assert!(bytes <= MAX_WS_FRAME_BYTES, "frame of {bytes} bytes");
            let AgentWsFrame::FileReply { answer, more, .. } = frame else {
                panic!("{frame:?}")
            };
            all.push(answer);
            if !more {
                return all;
            }
        }
    }

    async fn ask_one(&mut self, request: FileRequest) -> FileAnswer {
        self.ask(request).await.pop().unwrap()
    }

    async fn refusal(&mut self, request: FileRequest) -> Code {
        match self.ask_one(request.clone()).await {
            FileAnswer::Failed(failure) => failure.code,
            answer => panic!("{request:?} was answered with {answer:?}"),
        }
    }

    async fn open_write(&mut self, transfer: &str, name: &str, overwrite: bool) -> FileAnswer {
        let request = FileRequest::OpenWrite {
            transfer: transfer.to_owned(),
            path: self.path(name),
            size: 6,
            overwrite,
        };
        self.ask_one(request).await
    }

    async fn write(&mut self, transfer: &str, offset: u64, data: &str) -> FileAnswer {
        let request = FileRequest::Write {
            transfer: transfer.to_owned(),
            offset,
            data: BASE64.encode(data.as_bytes()),
        };
        self.ask_one(request).await
    }

    async fn finish(&mut self, transfer: &str, sent: &str) -> FileAnswer {
        let request = FileRequest::Finish {
            transfer: transfer.to_owned(),
            sha256: Some(HEXLOWER.encode(&Sha256::digest(sent.as_bytes()))),
        };
        self.ask_one(request).await
    }

    /// Unfinished uploads in the folder.
    fn leftovers(&self) -> usize {
        let names = fs::read_dir(self.home()).unwrap().flatten();
        let is_temp = |name: &str| name.starts_with(UPLOAD_TEMP_PREFIX);
        names
            .filter(|entry| is_temp(&entry.file_name().to_string_lossy()))
            .count()
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

/// Risk: a link or `..` lets whoever reaches the Hub read or change files outside the folder
/// that this device offers.
#[tokio::test]
async fn nothing_outside_the_offered_folder_is_reached() {
    let mut device = Device::new("outside");
    symlink(device.dir.join("secret"), device.home().join("way")).unwrap();
    symlink("../secret/key", device.home().join("key")).unwrap();
    let dir = device.dir.to_string_lossy().into_owned();
    let (up, way) = (device.path("../secret/key"), device.path("way/key"));
    for path in [&up, &way, &device.path("key"), &format!("{dir}/secret/key")] {
        let path = path.clone();
        let peek = FileRequest::Peek { path, length: 10 };
        assert_eq!(
            device.refusal(peek.clone()).await,
            Code::Outside,
            "{peek:?}"
        );
    }
    for request in [
        FileRequest::List {
            path: device.path("way"),
            show_hidden: true,
        },
        FileRequest::Delete { path: way.clone() },
        FileRequest::Rename {
            from: way.clone(),
            to: device.path("mine"),
        },
        FileRequest::MakeFolder {
            path: device.path("way/new"),
        },
        FileRequest::OpenRead {
            transfer: "r".to_owned(),
            path: up.clone(),
        },
        FileRequest::OpenWrite {
            transfer: "w".to_owned(),
            path: device.path("way/new"),
            size: 1,
            overwrite: true,
        },
    ] {
        assert_eq!(
            device.refusal(request.clone()).await,
            Code::Outside,
            "{request:?}"
        );
    }
    // Deleting a link removes the link, not what it names.
    let link = device.path("way");
    let answer = device.ask_one(FileRequest::Delete { path: link }).await;
    assert_eq!(answer, FileAnswer::Done);
    assert_eq!(read(&device.dir.join("secret/key")), "secret");
    let first = device.path("");
    let own = device.refusal(FileRequest::Delete { path: first }).await;
    assert_eq!(own, Code::NotAllowed);
}

/// Risk: an upload that breaks off, or arrives damaged, replaces a good file or leaves half a
/// file behind.
#[tokio::test]
async fn an_upload_takes_its_name_only_when_it_is_whole() {
    let mut device = Device::new("upload");
    let target = device.home().join("app.conf");
    fs::write(&target, "before").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();

    let taken = device.open_write("a", "app.conf", false).await;
    assert!(matches!(taken, FileAnswer::Failed(failure) if failure.code == Code::Exists));
    device
        .ask_one(FileRequest::Close {
            transfer: "a".to_owned(),
        })
        .await;

    assert_eq!(
        device.open_write("b", "app.conf", true).await,
        FileAnswer::Done
    );
    assert_eq!(device.write("b", 0, "aft").await, FileAnswer::Done);
    assert_eq!(device.write("b", 3, "er!").await, FileAnswer::Done);
    assert_eq!(device.leftovers(), 1);
    let damaged = device.finish("b", "after?").await;
    assert!(matches!(damaged, FileAnswer::Failed(failure) if failure.code == Code::Changed));
    assert_eq!((read(&target).as_str(), device.leftovers()), ("before", 0));

    // The connection is lost in the middle.
    device.open_write("c", "app.conf", true).await;
    device.write("c", 0, "aft").await;
    device.files.disconnected();
    for _ in 0..200 {
        if device.leftovers() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!((read(&target).as_str(), device.leftovers()), ("before", 0));

    device.open_write("d", "app.conf", true).await;
    device.write("d", 0, "after!").await;
    let whole = device.finish("d", "after!").await;
    assert!(matches!(whole, FileAnswer::Finished { size: 6, .. }));
    assert_eq!((read(&target).as_str(), device.leftovers()), ("after!", 0));
    let mode = fs::metadata(&target).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o640);
}

/// Risk: a folder with many files shows an error, loses some, or breaks the connection with a
/// frame that is too large.
#[tokio::test]
async fn a_folder_with_10_000_files_is_listed_whole() {
    let mut device = Device::new("many");
    for i in 0..10_000 {
        fs::write(
            device.home().join(format!("photo-of-the-lab-{i:05}.jpg")),
            "",
        )
        .unwrap();
    }
    fs::write(device.home().join(".hidden"), "").unwrap();
    symlink("photo-of-the-lab-00000.jpg", device.home().join("link")).unwrap();
    let request = FileRequest::List {
        path: String::new(),
        show_hidden: false,
    };
    let mut files = Vec::new();
    for answer in device.ask(request).await {
        let FileAnswer::Files(list) = answer else {
            panic!("{answer:?}")
        };
        assert_eq!(list.root, device.home().to_string_lossy());
        assert!(!list.truncated);
        files.extend(list.files);
    }
    assert_eq!(files.len(), 10_001);
    let link = files.iter().find(|file| file.name == "link").unwrap();
    assert_eq!(link.kind, DeviceFileKind::Link);
}

/// Risk: a file that changes while it is read arrives broken and is taken for whole, or a
/// rename overwrites another file.
#[tokio::test]
async fn a_shorter_file_and_a_taken_name_are_reported() {
    let mut device = Device::new("changes");
    let log = device.home().join("app.log");
    fs::write(&log, "0123456789").unwrap();
    let open = FileRequest::OpenRead {
        transfer: "r".to_owned(),
        path: device.path("app.log"),
    };
    let opened = device.ask_one(open).await;
    assert!(matches!(opened, FileAnswer::Opened { size: 10, .. }));
    let read_at = |offset, length| FileRequest::Read {
        transfer: "r".to_owned(),
        offset,
        length,
    };
    let start = device.ask_one(read_at(0, 4)).await;
    let data = BASE64.encode(b"0123");
    assert_eq!(start, FileAnswer::Data { data });
    fs::write(&log, "0").unwrap();
    assert_eq!(device.refusal(read_at(4, 6)).await, Code::Changed);

    let rename = FileRequest::Rename {
        from: device.path("app.log"),
        to: device.path("other.log"),
    };
    fs::write(device.home().join("other.log"), "other").unwrap();
    assert_eq!(device.refusal(rename.clone()).await, Code::Exists);
    assert_eq!(read(&device.home().join("other.log")), "other");
    fs::remove_file(device.home().join("other.log")).unwrap();
    assert_eq!(device.ask_one(rename).await, FileAnswer::Done);
    assert!(!log.exists());
}
