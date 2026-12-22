//! Questions to an agent about its files. Unlike a command, one can have several answers.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

use labtether_protocol::{
    FILES_CAPABILITY, FileAnswer, FileRequest, canonical_enrollment_asset_id,
};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};

use super::{AgentBroker, BrokerFrame};

/// Most answers to one question. The longest list an agent sends has fewer parts.
const MAX_ANSWERS: usize = 64;

/// Why no answer came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoFileAnswer {
    /// Nothing was sent.
    NotConnected,
    /// The agent does not offer files. Nothing was sent.
    NotOffered,
    /// The connection was lost before the answer came.
    Lost,
    /// It took too long.
    Late,
}

struct Waiting {
    session_id: u64,
    answers: mpsc::Sender<(FileAnswer, bool)>,
}

/// Who waits for which answer.
#[derive(Default)]
pub(super) struct FileQuestions(HashMap<String, Waiting>);

impl FileQuestions {
    /// Everybody who waits for this session learns that it is gone.
    pub(super) fn drop_session(&mut self, session_id: u64) {
        self.0.retain(|_, waiting| waiting.session_id != session_id);
    }
}

/// A question that was sent. Dropping it stops the wait for its answers.
pub struct AskedFiles<'a> {
    broker: &'a AgentBroker,
    request_id: String,
    answers: mpsc::Receiver<(FileAnswer, bool)>,
    deadline: Instant,
}

impl AskedFiles<'_> {
    /// All answers, or why the last one did not come.
    pub async fn answers(mut self) -> Result<Vec<FileAnswer>, NoFileAnswer> {
        let mut all = Vec::new();
        loop {
            match timeout_at(self.deadline, self.answers.recv()).await {
                Ok(Some((answer, more))) => {
                    all.push(answer);
                    if !more || all.len() == MAX_ANSWERS {
                        return Ok(all);
                    }
                }
                Ok(None) => return Err(NoFileAnswer::Lost),
                Err(_) => return Err(NoFileAnswer::Late),
            }
        }
    }
}

impl Drop for AskedFiles<'_> {
    fn drop(&mut self) {
        self.broker.lock_inner().files.0.remove(&self.request_id);
    }
}

impl AgentBroker {
    /// Sends `request` to a device. Its last answer may take up to `limit`.
    ///
    /// Requests go out in the order of these calls, so the parts of a file can be sent before
    /// the first one is answered.
    pub async fn ask_files(
        &self,
        asset_id: &str,
        request: FileRequest,
        limit: Duration,
    ) -> Result<AskedFiles<'_>, NoFileAnswer> {
        let deadline = Instant::now() + limit;
        let asset_id = canonical_enrollment_asset_id(asset_id);
        let number = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let request_id = format!("file-{number}");
        let (sender, answers) = mpsc::channel(MAX_ANSWERS);
        let outbound = {
            let mut inner = self.lock_inner();
            let session = inner.sessions.get(&asset_id);
            let session = session.ok_or(NoFileAnswer::NotConnected)?;
            let offered = &session.info.capabilities;
            if !offered.iter().any(|it| it == FILES_CAPABILITY) {
                return Err(NoFileAnswer::NotOffered);
            }
            let (session_id, outbound) = (session.info.session_id, session.outbound.clone());
            let waiting = Waiting {
                session_id,
                answers: sender,
            };
            inner.files.0.insert(request_id.clone(), waiting);
            outbound
        };
        let asked = AskedFiles {
            broker: self,
            request_id: request_id.clone(),
            answers,
            deadline,
        };
        let frame = BrokerFrame::FileRequest {
            request_id,
            request,
        };
        match timeout_at(deadline, outbound.send(frame)).await {
            Ok(Ok(())) => Ok(asked),
            Ok(Err(_)) => Err(NoFileAnswer::Lost),
            Err(_) => Err(NoFileAnswer::Late),
        }
    }

    /// Hands an answer to whoever asked. An answer from another session is dropped.
    pub(crate) fn file_answer(
        &self,
        session_id: u64,
        request_id: &str,
        answer: FileAnswer,
        more: bool,
    ) {
        let inner = self.lock_inner();
        if let Some(waiting) = inner.files.0.get(request_id)
            && waiting.session_id == session_id
        {
            let _ = waiting.answers.try_send((answer, more));
        }
    }
}
