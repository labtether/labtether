//! Single sign-on: the person signs in at the provider in the system's browser, and the browser
//! comes back to this computer with a code.
//!
//! Another program here can take the port first or see the code. Neither helps it: the Hub
//! takes the code only with the proof, which never leaves this app until then.

use std::time::Duration;

use http::StatusCode;
use labtether_client_core::ClientError;
use labtether_client_core::people::SignedIn;
use labtether_client_core::sso::{
    DESKTOP_REDIRECT_PATH, DESKTOP_REDIRECT_PORT, DESKTOP_REDIRECT_URI, Proof,
};
use labtether_ui_state::HubFailure;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::timeout;
use url::{Host, Url, form_urlencoded};

use crate::clock::Clock;
use crate::live::{Hub, HubUpdate};
use crate::live_sign_in::Talk;

/// The Hub asks the provider before it answers.
const PROVIDER_TIMEOUT: Duration = Duration::from_secs(30);
/// Browsers open connections that they do not use.
const VISIT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_VISITS: usize = 16;
const MAX_HEAD: usize = 16 * 1024;
const LONGEST_SIGN_IN: i64 = 15 * 60;

/// What the browser brought back.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Code(String),
    /// The provider's word for why there is no code.
    Refused(String),
}

pub(crate) async fn sign_in(hub: &Hub, talk: &mut Talk<'_>) -> Result<SignedIn, HubFailure> {
    // The port comes first: after that the browser has somewhere to come back to.
    let listener = listen().await.ok_or_else(|| {
        said("Another program on this computer uses port 43821, where the browser comes back.")
    })?;
    let proof = Proof::new().ok_or_else(|| said("This computer has no random numbers."))?;
    let started = hub.client.start_sso(DESKTOP_REDIRECT_URI, &proof);
    let started = ask(hub, started).await?;
    if !is_safe_page(&started.auth_url) {
        return Err(said("The sign-in page of the provider is not encrypted."));
    }
    talk.say(HubUpdate::OpenBrowser(started.auth_url.clone()));

    let left = started.expires_unix - Clock::system().now_unix();
    let left = Duration::from_secs(left.clamp(1, LONGEST_SIGN_IN).unsigned_abs());
    let (answer, browser) = timeout(left, come_back(&listener, &started.state))
        .await
        .map_err(|_| said("The sign-in in the browser took too long."))?;
    let result = match answer {
        Answer::Code(code) => {
            let finish = hub
                .client
                .finish_sso(&started, DESKTOP_REDIRECT_URI, &code, &proof);
            ask(hub, finish).await
        }
        Answer::Refused(why) if why == "access_denied" => {
            Err(said("The provider did not let you in."))
        }
        Answer::Refused(_) => Err(said("The provider ended the sign-in with an error.")),
    };
    let words = match &result {
        Ok(_) => "You are signed in. Go back to LabTether.".to_owned(),
        Err(failure) => format!(
            "{} Go back to LabTether.",
            failure.message(hub.client.base_url().as_str())
        ),
    };
    let _ = timeout(VISIT_TIMEOUT, respond(browser, StatusCode::OK, &words)).await;
    result
}

/// Tries for a moment: a sign-in that the person gave up can still have the port.
async fn listen() -> Option<TcpListener> {
    for _ in 0..10 {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", DESKTOP_REDIRECT_PORT)).await {
            return Some(listener);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    None
}

fn said(words: &str) -> HubFailure {
    HubFailure::Said(words.to_owned())
}

async fn ask<T>(
    hub: &Hub,
    call: impl Future<Output = Result<T, ClientError>>,
) -> Result<T, HubFailure> {
    match timeout(PROVIDER_TIMEOUT, call).await {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(error)) => Err(hub.explain(&error).await),
        Err(_) => Err(HubFailure::NoAnswer),
    }
}

/// The system opens this address, so it must be a web page, and nobody on the way may change it.
fn is_safe_page(page: &str) -> bool {
    let Ok(page) = Url::parse(page) else {
        return false;
    };
    let is_here = match page.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => return false,
    };
    page.scheme() == "https" || (page.scheme() == "http" && is_here)
}

/// Waits for the browser with the answer to the sign-in called `state`. Anything else that
/// connects is sent away and changes nothing.
async fn come_back(listener: &TcpListener, state: &str) -> (Answer, TcpStream) {
    let mut visits = JoinSet::new();
    loop {
        tokio::select! {
            Some(visit) = visits.join_next(), if !visits.is_empty() => {
                if let Ok(Some(found)) = visit {
                    return found;
                }
            }
            visitor = listener.accept(), if visits.len() < MAX_VISITS => match visitor {
                Ok((stream, _)) => {
                    visits.spawn(receive(stream, state.to_owned()));
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }
}

async fn receive(mut stream: TcpStream, state: String) -> Option<(Answer, TcpStream)> {
    let target = timeout(VISIT_TIMEOUT, read_target(&mut stream))
        .await
        .ok()??;
    let (status, words) = match read_answer(&target, &state) {
        Ok(answer) => return Some((answer, stream)),
        Err(refusal) => refusal,
    };
    let _ = timeout(VISIT_TIMEOUT, respond(stream, status, words)).await;
    None
}

/// The address in the first line of a `GET` request.
async fn read_target(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        if head.len() > MAX_HEAD || stream.read_buf(&mut head).await.ok()? == 0 {
            return None;
        }
    }
    let head = String::from_utf8(head).ok()?;
    let mut first_line = head.lines().next()?.split(' ');
    let method = first_line.next()?;
    let target = first_line.next()?;
    (method == "GET").then(|| target.to_owned())
}

fn read_answer(target: &str, state: &str) -> Result<Answer, (StatusCode, &'static str)> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != DESKTOP_REDIRECT_PATH {
        return Err((StatusCode::NOT_FOUND, "There is no page here."));
    }
    let part = |name: &str| {
        let mut parts = form_urlencoded::parse(query.as_bytes());
        let found = parts.find(|(known, _)| known == name)?;
        Some(found.1.into_owned()).filter(|text| !text.is_empty())
    };
    if part("state").as_deref() != Some(state) {
        let words = "This answer belongs to another sign-in.";
        return Err((StatusCode::BAD_REQUEST, words));
    }
    match (part("code"), part("error")) {
        (_, Some(error)) => Ok(Answer::Refused(error)),
        (Some(code), None) => Ok(Answer::Code(code)),
        (None, None) => Err((StatusCode::BAD_REQUEST, "The provider sent no code.")),
    }
}

/// Sends a page with one sentence. It loads nothing, and the browser keeps nothing.
async fn respond(mut stream: TcpStream, status: StatusCode, words: &str) -> std::io::Result<()> {
    let words = words.replace('&', "&amp;").replace('<', "&lt;");
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>LabTether</title>\
         <style>:root{{color-scheme:light dark}}body{{font:16px system-ui,sans-serif;\
         margin:20vh auto;max-width:28em;padding:0 1em;text-align:center}}</style>\
         <p>{words}</p></html>"
    );
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
         X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        page.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(page.as_bytes()).await?;
    stream.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn visit(port: u16, target: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.expect("open");
        let request = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        stream.write_all(request.as_bytes()).await.expect("send");
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.expect("read");
        answer
    }

    /// Risk: a page or program that knows only the port ends the sign-in or puts its own
    /// account into the app, or an unused connection of the browser blocks the real answer.
    #[tokio::test]
    async fn only_the_answer_to_this_sign_in_counts() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let waiting = tokio::spawn(async move { come_back(&listener, "right state").await });
        let _unused = TcpStream::connect(("127.0.0.1", port)).await.expect("open");
        for (target, status) in [
            ("/oauth2redirect?code=theirs&state=wrong", "400"),
            ("/oauth2redirect?error=access_denied", "400"),
            ("/favicon.ico", "404"),
        ] {
            let answer = visit(port, target).await;
            assert!(
                answer.starts_with(&format!("HTTP/1.1 {status}")),
                "{answer}"
            );
        }
        let browser = tokio::spawn(async move {
            visit(port, "/oauth2redirect?code=a%2Bb&state=right+state&iss=x").await
        });
        let (answer, stream) = waiting.await.expect("answer");
        assert_eq!(answer, Answer::Code("a+b".to_owned()));
        let words = "nas <script> & more";
        respond(stream, StatusCode::OK, words)
            .await
            .expect("respond");
        let page = browser.await.expect("page");
        assert!(page.contains("nas &lt;script> &amp; more"), "{page}");
    }

    /// Risk: a Hub that somebody took over makes the system open a program or a file, or the
    /// person types their password into a page that anybody on the network can change.
    #[test]
    fn only_an_encrypted_page_opens() {
        for page in [
            "https://auth.example.test/authorize?x=1",
            "http://127.0.0.1:9000/a",
        ] {
            assert!(is_safe_page(page), "{page}");
        }
        for page in [
            "http://auth.example.test/authorize",
            "file:///etc/passwd",
            "ssh://user@nas01",
            "javascript:alert(1)",
            "-h",
        ] {
            assert!(!is_safe_page(page), "{page}");
        }
    }
}
