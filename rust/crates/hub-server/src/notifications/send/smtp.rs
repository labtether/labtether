//! Mail over SMTP, with STARTTLS or TLS and a sign-in.

use std::net::IpAddr;
use std::time::Duration;

use data_encoding::BASE64;
use jiff::Zoned;
use labtether_client_core::notifications::MailSecurity;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::time::timeout;

use super::connection::{BoxStream, connect, encrypt};
use super::{Destination, Post, SendError, quoted};

/// For everything up to the end of the message.
const HAND_OVER_WITHIN: Duration = Duration::from_secs(15);
/// The server may check the message before it says yes. Asking again would send it twice.
const ACCEPT_WITHIN: Duration = Duration::from_secs(60);
const LONGEST_LINE: u64 = 4 * 1024;
const MOST_LINES: usize = 100;
/// A line of base64 with 57 bytes of text has 76 characters, the most that a mail may have.
const BYTES_A_LINE: usize = 57;
/// So that an encoded part of the subject stays below 75 characters.
const SUBJECT_PART: usize = 42;

/// The port that goes with an encryption.
pub(in super::super) const fn usual_port(security: MailSecurity) -> u16 {
    match security {
        MailSecurity::Starttls => 587,
        MailSecurity::Tls => 465,
        MailSecurity::None => 25,
    }
}

pub(super) async fn send(to: &Destination, post: &Post) -> Result<(), SendError> {
    let host = &to.settings.server;
    let no_answer = || SendError::no_answer(host);
    let mut session = timeout(HAND_OVER_WITHIN, hand_over(to, post))
        .await
        .map_err(|_| no_answer())??;
    let answer = timeout(ACCEPT_WITHIN, session.answer());
    let answer = answer.await.map_err(|_| no_answer())??;
    if !answer.is_ok() {
        return Err(answer.refusal(host));
    }
    // It has the message. Whether it hears the goodbye does not matter.
    let _ = timeout(Duration::from_secs(1), session.say("QUIT")).await;
    Ok(())
}

struct Session {
    host: String,
    /// How the Hub introduces itself: its own address.
    own: String,
    stream: BufReader<BoxStream>,
}

struct Answer {
    code: u16,
    lines: Vec<String>,
}

impl Answer {
    fn is_ok(&self) -> bool {
        (200..300).contains(&self.code)
    }

    /// The capability `name` with what follows it, such as "PLAIN LOGIN" for AUTH.
    fn offers(&self, name: &str) -> Option<String> {
        self.lines.iter().skip(1).find_map(|line| {
            let line = line.to_ascii_uppercase();
            let (word, rest) = line.split_once([' ', '=']).unwrap_or((line.as_str(), ""));
            (word == name).then(|| rest.to_owned())
        })
    }

    fn refusal(&self, host: &str) -> SendError {
        let said = quoted(&self.lines.join(" "));
        let error = if said.is_empty() {
            format!("{host} did not take the mail.")
        } else {
            format!("{host} did not take the mail: {said}")
        };
        SendError {
            error,
            // 4xx means "later", 5xx means "no".
            refused: self.code >= 500,
        }
    }
}

/// Everything up to the dot that ends the message.
async fn hand_over(to: &Destination, post: &Post) -> Result<Session, SendError> {
    let settings = &to.settings;
    let host = settings.server.as_str();
    let security = settings.security.unwrap_or_default();
    let port = settings.port.unwrap_or_else(|| usual_port(security));
    let ca = settings.ca_cert_pem.as_deref();
    let encrypted = security != MailSecurity::None;
    if !encrypted && !settings.username.is_empty() {
        return Err(SendError::refused(
            "The Hub does not send a password without encryption.",
        ));
    }

    let stream = connect(host, port, encrypted).await?;
    let own = match stream.local_addr().map(|address| address.ip()) {
        Ok(IpAddr::V4(ip)) => format!("[{ip}]"),
        Ok(IpAddr::V6(ip)) => format!("[IPv6:{ip}]"),
        Err(_) => "localhost".to_owned(),
    };
    if security == MailSecurity::Starttls {
        let mut plain = Session::new(host, &own, Box::new(stream));
        plain.greet().await?;
        if plain.ehlo().await?.offers("STARTTLS").is_none() {
            return Err(SendError::refused(format!(
                "{host} does not offer STARTTLS on this port, so nothing was sent."
            )));
        }
        plain.expect("STARTTLS").await?;
        // What came before the encryption could be from somebody in between.
        if !plain.stream.buffer().is_empty() {
            return Err(SendError::refused(format!(
                "The encryption of {host} does not start as it must, so nothing was sent."
            )));
        }
        let stream = encrypt(plain.stream.into_inner(), host, ca).await?;
        let session = Session::new(host, &own, stream);
        return session.write_mail(to, post).await;
    }
    let stream: BoxStream = if encrypted {
        encrypt(Box::new(stream), host, ca).await?
    } else {
        Box::new(stream)
    };
    let mut session = Session::new(host, &own, stream);
    session.greet().await?;
    session.write_mail(to, post).await
}

impl Session {
    fn new(host: &str, own: &str, stream: BoxStream) -> Self {
        Self {
            host: host.to_owned(),
            own: own.to_owned(),
            stream: BufReader::new(stream),
        }
    }

    async fn write_mail(mut self, to: &Destination, post: &Post) -> Result<Self, SendError> {
        let settings = &to.settings;
        let hello = self.ehlo().await?;
        if !settings.username.is_empty() {
            self.sign_in(&hello, &settings.username, &to.secret).await?;
        }
        self.expect(&format!("MAIL FROM:<{}>", settings.from))
            .await?;
        for address in &settings.to {
            let answer = self.ask(&format!("RCPT TO:<{address}>")).await?;
            if !answer.is_ok() {
                return Err(answer.refusal(&format!("{}, for {address},", self.host)));
            }
        }
        let answer = self.ask("DATA").await?;
        if answer.code != 354 {
            return Err(answer.refusal(&self.host));
        }
        let mail = mail(&settings.from, &settings.to, post, &Zoned::now());
        self.say(&format!("{mail}\r\n.")).await?;
        Ok(self)
    }

    async fn greet(&mut self) -> Result<(), SendError> {
        let answer = self.answer().await?;
        if answer.is_ok() {
            Ok(())
        } else {
            Err(answer.refusal(&self.host))
        }
    }

    async fn ehlo(&mut self) -> Result<Answer, SendError> {
        let hello = format!("EHLO {}", self.own);
        self.expect(&hello).await
    }

    async fn sign_in(&mut self, hello: &Answer, name: &str, word: &str) -> Result<(), SendError> {
        let ways = hello.offers("AUTH").unwrap_or_default();
        let offers = |way: &str| ways.split(' ').any(|offered| offered == way);
        let answer = if offers("PLAIN") {
            let both = BASE64.encode(format!("\0{name}\0{word}").as_bytes());
            self.ask(&format!("AUTH PLAIN {both}")).await?
        } else if offers("LOGIN") {
            let mut answer = self.ask("AUTH LOGIN").await?;
            for part in [name, word] {
                if answer.code != 334 {
                    break;
                }
                answer = self.ask(&BASE64.encode(part.as_bytes())).await?;
            }
            answer
        } else {
            return Err(SendError::refused(format!(
                "{} does not offer a sign-in with a password here.",
                self.host
            )));
        };
        match answer.code {
            200..=299 => Ok(()),
            // Too many tries, or the server cannot check it now.
            400..=499 => Err(answer.refusal(&self.host)),
            _ => Err(SendError::refused(format!(
                "{} did not accept the user name or the password.",
                self.host
            ))),
        }
    }

    /// Sends a command that must succeed.
    async fn expect(&mut self, command: &str) -> Result<Answer, SendError> {
        let answer = self.ask(command).await?;
        if answer.is_ok() {
            Ok(answer)
        } else {
            Err(answer.refusal(&self.host))
        }
    }

    async fn ask(&mut self, command: &str) -> Result<Answer, SendError> {
        self.say(command).await?;
        self.answer().await
    }

    async fn say(&mut self, line: &str) -> Result<(), SendError> {
        let work = async {
            self.stream.write_all(line.as_bytes()).await?;
            self.stream.write_all(b"\r\n").await?;
            self.stream.flush().await
        };
        work.await.map_err(|_| SendError::no_answer(&self.host))
    }

    /// Reads one answer, which can have several lines: "250-first", "250 last".
    async fn answer(&mut self) -> Result<Answer, SendError> {
        let mut lines = Vec::new();
        while lines.len() < MOST_LINES {
            let mut line = Vec::new();
            let mut limited = (&mut self.stream).take(LONGEST_LINE);
            let read = limited.read_until(b'\n', &mut line).await;
            if !matches!(read, Ok(read) if read > 0) || line.last() != Some(&b'\n') {
                return Err(SendError::no_answer(&self.host));
            }
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end();
            let code: Option<u16> = line.get(..3).and_then(|code| code.parse().ok());
            let Some(code) = code else { break };
            lines.push(line.get(4..).unwrap_or_default().to_owned());
            if line.as_bytes().get(3) != Some(&b'-') {
                return Ok(Answer { code, lines });
            }
        }
        Err(SendError::refused(format!(
            "{} answered, but it is not a mail server.",
            self.host
        )))
    }
}

/// The message with its headers. The text is in base64, so no line of it can end the message.
fn mail(from: &str, to: &[String], post: &Post, now: &Zoned) -> String {
    let mut text = post.text.body();
    if let Some(link) = &post.link {
        text.push_str(&format!("\n\nOpen LabTether: {link}"));
    }
    text.push('\n');
    let text = text.replace('\n', "\r\n");
    let body: Vec<String> = text
        .as_bytes()
        .chunks(BYTES_A_LINE)
        .map(|chunk| BASE64.encode(chunk))
        .collect();
    let domain = from.rsplit('@').next().unwrap_or("localhost");
    let headers = [
        format!("From: LabTether <{from}>"),
        format!("To: {}", to.join(",\r\n ")),
        format!("Subject: {}", subject(&post.text.title)),
        format!("Date: {}", now.strftime("%a, %-d %b %Y %H:%M:%S %z")),
        format!("Message-ID: <{}@{domain}>", post.id),
        "MIME-Version: 1.0".to_owned(),
        "Content-Type: text/plain; charset=utf-8".to_owned(),
        "Content-Transfer-Encoding: base64".to_owned(),
        // No out-of-office replies, please.
        "Auto-Submitted: auto-generated".to_owned(),
    ];
    format!("{}\r\n\r\n{}", headers.join("\r\n"), body.join("\r\n"))
}

/// A header holds only ASCII, so anything else is encoded in short parts.
fn subject(title: &str) -> String {
    if title.bytes().all(|byte| (b' '..=b'~').contains(&byte)) && !title.contains("=?") {
        return title.to_owned();
    }
    let mut parts = Vec::new();
    let mut rest = title;
    while !rest.is_empty() {
        let (part, more) = rest.split_at(rest.floor_char_boundary(SUBJECT_PART));
        parts.push(format!("=?UTF-8?B?{}?=", BASE64.encode(part.as_bytes())));
        rest = more;
    }
    parts.join("\r\n ")
}

#[cfg(test)]
mod tests {
    use labtether_hub_core::alerting::Severity;
    use labtether_hub_core::notifications::Text;

    use super::*;

    /// Risk: the name of a device adds a header, such as another recipient, or ends the mail
    /// early.
    #[test]
    fn a_device_name_cannot_change_the_mail() {
        let post = Post {
            id: "m1.1".to_owned(),
            text: Text {
                title: "büro is offline\r\nBcc: someone@example.com".to_owned(),
                lines: vec![".".to_owned(), "QUIT".to_owned()],
                severity: Severity::Critical,
                is_good_news: false,
            },
            link: None,
        };
        let to = ["user@example.com".to_owned()];
        let mail = mail("hub@example.com", &to, &post, &Zoned::now());
        let (headers, body) = mail.split_once("\r\n\r\n").unwrap();
        assert!(!headers.contains("Bcc"), "{headers}");
        assert!(headers.contains("Message-ID: <m1.1@example.com>"));
        assert!(headers.lines().all(|line| line.len() <= 78), "{headers}");
        assert_eq!(BASE64.decode(body.as_bytes()).unwrap(), b".\r\nQUIT\r\n");
    }
}
