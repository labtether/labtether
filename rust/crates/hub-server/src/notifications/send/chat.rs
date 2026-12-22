//! ntfy, Gotify and Slack. All three take JSON over HTTP.

use std::time::Duration;

use data_encoding::BASE64;
use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, HeaderName, HeaderValue};
use http::{Method, Request, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use labtether_hub_core::alerting::Severity;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::connection::{BoxStream, connect, encrypt};
use super::{Destination, Post, SendError, quoted, shortened};

const ANSWER_WITHIN: Duration = Duration::from_secs(15);
const MOST_ANSWER_BYTES: usize = 64 * 1024;
/// ntfy turns a longer message into a file.
const NTFY_MESSAGE_BYTES: usize = 3_500;
const MESSAGE_BYTES: usize = 8_000;

struct Answer {
    host: String,
    status: u16,
    body: Vec<u8>,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }

    fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The answers that mean the same for every service.
    fn error(&self, service: &str) -> SendError {
        let host = &self.host;
        match self.status {
            300..=399 => {
                let error = format!("{host} sends visitors to another address. Enter that one.");
                SendError::refused(error)
            }
            404 | 405 => SendError::refused(format!("There is no {service} server at {host}.")),
            429 => SendError::for_now(format!("{host} is limiting messages right now.")),
            500..=599 => SendError::for_now(format!("{host} had a server error.")),
            _ => SendError::refused(format!("{host} did not take the message.")),
        }
    }

    fn not_a(&self, service: &str) -> SendError {
        SendError::refused(format!(
            "{} answered, but it is not a {service} server.",
            self.host
        ))
    }
}

pub(super) async fn ntfy(to: &Destination, post: &Post) -> Result<(), SendError> {
    let text = &post.text;
    let mut body = json!({
        "topic": to.settings.topic,
        "message": shortened(&text.body(), NTFY_MESSAGE_BYTES),
        "priority": match text.severity {
            Severity::Critical => 5,
            Severity::Warning => 4,
            Severity::Info => 3,
        },
    });
    if !text.lines.is_empty() {
        body["title"] = text.title.as_str().into();
    }
    if let Some(link) = &post.link {
        body["click"] = link.as_str().into();
    }
    let secret = &to.secret;
    let name = &to.settings.username;
    let sign_in = match (secret.is_empty(), name.is_empty()) {
        (true, _) => None,
        (false, true) => Some(format!("Bearer {secret}")),
        (false, false) => {
            let pair = BASE64.encode(format!("{name}:{secret}").as_bytes());
            Some(format!("Basic {pair}"))
        }
    };
    let headers = sign_in.map(|value| (AUTHORIZATION, value));
    let answer = post_json(to, &to.settings.server, "/", headers, &body).await?;
    match answer.status {
        401 | 403 => Err(SendError::refused(
            match (secret.is_empty(), name.is_empty()) {
                (true, _) => format!("{} asks for a sign-in for this topic.", answer.host),
                (false, true) => format!("{} did not accept the access token.", answer.host),
                (false, false) => {
                    format!(
                        "{} did not accept the user name or the password.",
                        answer.host
                    )
                }
            },
        )),
        _ if !answer.is_success() => Err(answer.error("ntfy")),
        // Any web page answers a request. Only ntfy says that it published a message.
        _ if answer.json()["event"] == "message" => Ok(()),
        _ => Err(answer.not_a("ntfy")),
    }
}

pub(super) async fn gotify(to: &Destination, post: &Post) -> Result<(), SendError> {
    let text = &post.text;
    let mut body = json!({
        "message": shortened(&text.body(), MESSAGE_BYTES),
        "priority": match text.severity {
            Severity::Critical => 8,
            Severity::Warning => 5,
            Severity::Info => 4,
        },
    });
    if !text.lines.is_empty() {
        body["title"] = text.title.as_str().into();
    }
    if let Some(link) = &post.link {
        body["extras"] = json!({ "client::notification": { "click": { "url": link } } });
    }
    let token = (HeaderName::from_static("x-gotify-key"), to.secret.clone());
    let answer = post_json(to, &to.settings.server, "/message", Some(token), &body).await?;
    match answer.status {
        401 | 403 => Err(SendError::refused(format!(
            "{} did not accept the app token.",
            answer.host
        ))),
        _ if !answer.is_success() => Err(answer.error("Gotify")),
        _ if answer.json()["id"].is_number() => Ok(()),
        _ => Err(answer.not_a("Gotify")),
    }
}

pub(super) async fn slack(to: &Destination, post: &Post) -> Result<(), SendError> {
    let body = json!({ "text": slack_text(post) });
    let answer = post_json(to, &to.secret, "", None, &body).await?;
    let said = String::from_utf8_lossy(&answer.body);
    match answer.status {
        403 | 404 => Err(SendError::refused(
            "Slack does not know this webhook address.",
        )),
        410 => Err(SendError::refused(
            "The Slack channel of this webhook was archived or deleted.",
        )),
        400 => Err(SendError::refused(format!(
            "Slack did not take the message: {}",
            quoted(&said)
        ))),
        _ if !answer.is_success() => Err(answer.error("Slack")),
        _ if said.trim() == "ok" => Ok(()),
        _ => Err(answer.not_a("Slack")),
    }
}

/// Slack reads `<`, `>` and `&` as its own signs, so a device called `<!channel>` would call
/// everybody.
fn slack_text(post: &Post) -> String {
    let escape = |text: &str| {
        let text = text.replace('&', "&amp;");
        text.replace('<', "&lt;").replace('>', "&gt;")
    };
    let mut lines = vec![format!("*{}*", escape(&post.text.title))];
    lines.extend(post.text.lines.iter().map(|line| escape(line)));
    let mut text = shortened(&lines.join("\n"), MESSAGE_BYTES).to_owned();
    if let Some(link) = &post.link {
        text.push_str(&format!("\n<{}|Open LabTether>", escape(link)));
    }
    text
}

/// Sends `body` to `base` with `path` after it.
async fn post_json(
    to: &Destination,
    base: &str,
    path: &str,
    header: Option<(HeaderName, String)>,
    body: &Value,
) -> Result<Answer, SendError> {
    let wrong = || SendError::refused("The address of this channel is not valid.");
    let uri = format!("{}{path}", base.trim_end_matches('/'));
    let uri: Uri = uri.parse().map_err(|_| wrong())?;
    let host = uri.host().ok_or_else(wrong)?;
    let host = host.trim_matches(['[', ']']).to_owned();
    let encrypted = uri.scheme_str() == Some("https");
    let port = uri.port_u16().unwrap_or(if encrypted { 443 } else { 80 });

    let authority = uri.authority().ok_or_else(wrong)?.as_str();
    let resource = uri.path_and_query().map_or("/", |path| path.as_str());
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(resource)
        .header(HOST, authority)
        .header(CONTENT_TYPE, "application/json");
    if let Some((name, value)) = header {
        let mut value = HeaderValue::from_str(&value).map_err(|_| wrong())?;
        value.set_sensitive(true);
        request = request.header(name, value);
    }
    let request = request
        .body(Full::new(Bytes::from(body.to_string())))
        .map_err(|_| wrong())?;

    let work = async {
        let stream = connect(&host, port, encrypted).await?;
        let stream: BoxStream = if encrypted {
            encrypt(Box::new(stream), &host, to.settings.ca_cert_pem.as_deref()).await?
        } else {
            Box::new(stream)
        };
        let (status, body) = exchange(stream, request)
            .await
            .map_err(|_| SendError::no_answer(&host))?;
        Ok(Answer {
            host: host.clone(),
            status,
            body,
        })
    };
    timeout(ANSWER_WITHIN, work)
        .await
        .unwrap_or_else(|_| Err(SendError::no_answer(&host)))
}

async fn exchange(
    stream: BoxStream,
    request: Request<Full<Bytes>>,
) -> Result<(u16, Vec<u8>), hyper::Error> {
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    let talk = async {
        let answer = sender.send_request(request).await?;
        let status = answer.status().as_u16();
        let mut content = answer.into_body();
        let mut body = Vec::new();
        while let Some(frame) = content.frame().await {
            let Ok(data) = frame?.into_data() else {
                continue;
            };
            let room = MOST_ANSWER_BYTES - body.len();
            body.extend_from_slice(&data[..data.len().min(room)]);
            if body.len() == MOST_ANSWER_BYTES {
                break;
            }
        }
        Ok::<_, hyper::Error>((status, body))
    };
    // The connection moves only while somebody asks it to.
    tokio::pin!(talk);
    tokio::select! {
        biased;
        answer = &mut talk => answer,
        Err(error) = connection => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use labtether_hub_core::notifications::Text;

    use super::*;

    /// Risk: a device that calls itself `<!channel>` alerts a whole Slack workspace.
    #[test]
    fn a_device_name_cannot_give_slack_a_command() {
        let post = Post {
            id: String::new(),
            text: Text {
                title: "<!channel> & co is offline".to_owned(),
                lines: Vec::new(),
                severity: Severity::Critical,
                is_good_news: false,
            },
            link: Some("https://hub01.example.test:8443".to_owned()),
        };
        assert_eq!(
            slack_text(&post),
            "*&lt;!channel&gt; &amp; co is offline*\n\
             <https://hub01.example.test:8443|Open LabTether>"
        );
    }
}
