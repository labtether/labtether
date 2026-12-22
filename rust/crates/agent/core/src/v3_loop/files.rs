//! Hands the Hub's requests about files to the part of the agent that carries them out, and
//! sends its answers. The connection does not wait for a disk.

use std::sync::Arc;

use labtether_protocol::{FileAnswer, FileFailure, FileFailureCode, FileRequest};
use tokio::sync::mpsc;

use crate::ws_transport::AgentWsFrame;

/// Answers that wait for the connection. A file is not read faster than it is sent.
const WAITING_ANSWERS: usize = 16;

/// Reads and changes the files of this device for the Hub.
pub trait V3FileService: Send + Sync + 'static {
    /// Starts one request and returns at once. Requests of one transfer arrive in order.
    fn handle(&self, request_id: String, request: FileRequest, replies: &FileReplies);

    /// The connection is gone: every transfer ends, and what it left unfinished is removed.
    fn disconnected(&self);

    /// Whether a transfer or another request is not finished yet.
    fn is_busy(&self) -> bool;
}

/// Where the answers go.
#[derive(Clone, Debug)]
pub struct FileReplies(mpsc::Sender<AgentWsFrame>);

impl FileReplies {
    pub fn channel() -> (Self, mpsc::Receiver<AgentWsFrame>) {
        let (sender, receiver) = mpsc::channel(WAITING_ANSWERS);
        (Self(sender), receiver)
    }

    /// Sends the last answer to a request, waiting for room. Only from a thread that may wait.
    pub fn send(&self, request_id: &str, answer: FileAnswer) -> bool {
        self.wait_and_send(request_id, answer, false)
    }

    /// Sends an answer that more follow.
    pub fn send_part(&self, request_id: &str, answer: FileAnswer) -> bool {
        self.wait_and_send(request_id, answer, true)
    }

    /// Answers from the connection's own task, which must not wait.
    pub fn refuse(&self, request_id: String, failure: FileFailure) {
        let sender = self.0.clone();
        tokio::spawn(async move {
            let frame = AgentWsFrame::FileReply {
                request_id,
                answer: FileAnswer::Failed(failure),
                more: false,
            };
            let _ = sender.send(frame).await;
        });
    }

    /// Nobody waits for an answer any more.
    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    fn wait_and_send(&self, request_id: &str, answer: FileAnswer, more: bool) -> bool {
        let frame = AgentWsFrame::FileReply {
            request_id: request_id.to_owned(),
            answer,
            more,
        };
        self.0.blocking_send(frame).is_ok()
    }
}

/// The files of one connection.
pub(super) struct FileSession {
    service: Option<Arc<dyn V3FileService>>,
    replies: FileReplies,
}

impl FileSession {
    pub(super) fn new(
        service: Option<Arc<dyn V3FileService>>,
    ) -> (Self, mpsc::Receiver<AgentWsFrame>) {
        let (replies, answers) = FileReplies::channel();
        (Self { service, replies }, answers)
    }

    pub(super) fn handle(&self, request_id: String, request: FileRequest) {
        match &self.service {
            Some(service) => service.handle(request_id, request, &self.replies),
            None => {
                let message = "This device does not offer its files.";
                let failure = FileFailure::new(FileFailureCode::NotAllowed, message);
                self.replies.refuse(request_id, failure);
            }
        }
    }
}

impl Drop for FileSession {
    fn drop(&mut self) {
        if let Some(service) = &self.service {
            service.disconnected();
        }
    }
}
