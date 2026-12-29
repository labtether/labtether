//! How a person writes ports, volumes and environment, one per line. The app checks a form
//! with this before it is sent, and the Hub checks it again.

/// A published port: `8080:80`, `5353:53/udp` or `127.0.0.1:8080:80`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortSpec {
    /// Address of the host. Empty for all of them.
    pub address: String,
    pub host: u16,
    pub container: u16,
    pub protocol: &'static str,
}

/// `volume:/path`, `/folder:/path` or `/folder:/path:ro`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeSpec {
    /// A folder of the host when it starts with a slash, else the name of a volume.
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

pub const RESTART_POLICIES: [&str; 4] = ["no", "on-failure", "unless-stopped", "always"];

/// The lines that hold something.
pub fn lines(text: &str) -> Vec<String> {
    let lines = text.lines().map(str::trim);
    lines
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn port(line: &str) -> Result<PortSpec, &'static str> {
    const FORM: &str = "Use host:container, like 8080:80 or 5353:53/udp.";
    const RANGE: &str = "Ports run from 1 to 65535.";
    let (rest, protocol) = match line.trim().split_once('/') {
        None => (line.trim(), "tcp"),
        Some((rest, "tcp")) => (rest, "tcp"),
        Some((rest, "udp")) => (rest, "udp"),
        Some((rest, "sctp")) => (rest, "sctp"),
        Some(_) => return Err(FORM),
    };
    let (outside, container) = rest.rsplit_once(':').ok_or(FORM)?;
    let (address, host) = match outside.rsplit_once(':') {
        Some((address, host)) => {
            let plain = address.trim_start_matches('[').trim_end_matches(']');
            let parsed: std::net::IpAddr = plain.parse().map_err(|_| FORM)?;
            (parsed.to_string(), host)
        }
        None => (String::new(), outside),
    };
    let number = |text: &str| {
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(FORM);
        }
        let number = text.parse::<u16>().ok().filter(|port| *port > 0);
        number.ok_or(RANGE)
    };
    Ok(PortSpec {
        address,
        host: number(host)?,
        container: number(container)?,
        protocol,
    })
}

pub fn volume(line: &str) -> Result<VolumeSpec, &'static str> {
    const FORM: &str = "Use name:/path or /folder:/path, with :ro at the end for read-only.";
    let line = line.trim();
    let (line, read_only) = match line.strip_suffix(":ro") {
        Some(rest) => (rest, true),
        None => (line.strip_suffix(":rw").unwrap_or(line), false),
    };
    let (source, target) = line.split_once(':').ok_or(FORM)?;
    let is_path = |path: &str| path.starts_with('/') && !path.chars().any(char::is_control);
    let source_ok = is_path(source) || container_name(source).is_ok();
    if !source_ok || !is_path(target) || target.len() < 2 || target.contains(':') {
        return Err(FORM);
    }
    Ok(VolumeSpec {
        source: source.to_owned(),
        target: target.to_owned(),
        read_only,
    })
}

/// Returns the name and the value.
pub fn variable(line: &str) -> Result<(&str, &str), &'static str> {
    const FORM: &str = "Use NAME=value, one per line.";
    let (name, value) = line.split_once('=').ok_or(FORM)?;
    let name = name.trim();
    let bad = |c: char| c.is_whitespace() || c.is_control();
    if name.is_empty() || name.contains(bad) || value.contains('\0') {
        return Err(FORM);
    }
    Ok((name, value))
}

/// Names of containers, volumes and networks.
pub fn container_name(name: &str) -> Result<&str, &'static str> {
    let first = name.starts_with(|c: char| c.is_ascii_alphanumeric());
    let rest = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if !first || name.len() > 128 || !name.chars().all(rest) {
        return Err("Use letters, numbers, dots, dashes and underscores.");
    }
    Ok(name)
}

/// Compose refuses other names.
pub fn stack_name(name: &str) -> Result<&str, &'static str> {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let rest = |c: char| allowed(c) || matches!(c, '_' | '-');
    if !name.starts_with(allowed) || name.len() > 63 || !name.chars().all(rest) {
        return Err("Use lowercase letters, numbers, dashes and underscores.");
    }
    Ok(name)
}

/// Normalized Docker registry host (`index.docker.io` for Docker Hub aliases).
pub fn registry_server(raw: &str) -> Result<String, &'static str> {
    const FORM: &str = "Enter a registry host like ghcr.io or registry.example.com:5000.";
    let lower = raw.trim().to_ascii_lowercase();
    let without_scheme = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .unwrap_or(&lower);
    let trimmed = without_scheme.trim_end_matches('/');
    if matches!(
        trimmed,
        "docker.io" | "index.docker.io" | "index.docker.io/v1" | "registry-1.docker.io"
    ) {
        return Ok("index.docker.io".to_owned());
    }
    if trimmed.is_empty()
        || trimmed.len() > 253
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '@' | '?' | '#'))
    {
        return Err(FORM);
    }
    let (host, port) = if let Some(rest) = trimmed.strip_prefix('[') {
        let (addr, tail) = rest.split_once(']').ok_or(FORM)?;
        let _: std::net::Ipv6Addr = addr.parse().map_err(|_| FORM)?;
        match tail {
            "" => (addr, None),
            port => (addr, Some(port.strip_prefix(':').ok_or(FORM)?)),
        }
    } else if let Some((host, port)) = trimmed.rsplit_once(':') {
        (host, Some(port))
    } else {
        (trimmed, None)
    };
    if let Some(port) = port
        && (port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().ok().filter(|p| *p > 0).is_none())
    {
        return Err("Registry ports run from 1 to 65535.");
    }
    if !trimmed.starts_with('[') {
        let valid_part = |part: &str| {
            !part.is_empty()
                && part.starts_with(|c: char| c.is_ascii_alphanumeric())
                && part.ends_with(|c: char| c.is_ascii_alphanumeric())
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        };
        if !host.split('.').all(valid_part) {
            return Err(FORM);
        }
    }
    Ok(trimmed.to_owned())
}

/// Cuts a command into words. Quotes keep a word together, as in a shell.
pub fn words(command: &str) -> Result<Vec<String>, &'static str> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None | Some('"'), '\\') => {
                let next = chars.next().ok_or("The command ends in a backslash.")?;
                word.get_or_insert_default().push(next);
            }
            (None, c) if c.is_whitespace() => out.extend(word.take()),
            (_, c) => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err("A quote in the command is not closed.");
    }
    out.extend(word);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{port, registry_server, stack_name, variable, volume, words};

    /// Risk: a line that a person typed is understood as another port, folder or name, and the
    /// container opens or mounts something else.
    #[test]
    fn lines_of_a_form_mean_what_docker_takes_them_for() {
        let read = |line: &str| {
            let port = port(line).ok()?;
            Some((port.address, port.host, port.container, port.protocol))
        };
        assert_eq!(read("8080:80"), Some((String::new(), 8080, 80, "tcp")));
        assert_eq!(read("5353:53/udp"), Some((String::new(), 5353, 53, "udp")));
        let local = Some(("127.0.0.1".to_owned(), 81, 80, "tcp"));
        assert_eq!(read("127.0.0.1:81:80"), local);
        assert_eq!(
            read("[::1]:81:80").map(|port| port.0).as_deref(),
            Some("::1")
        );
        for bad in [
            "80",
            "0:80",
            "70000:80",
            "a:80",
            "8080:80/icmp",
            "nas01:8080:80",
            "+1:80",
        ] {
            assert!(port(bad).is_err(), "{bad}");
        }

        let data = volume("/srv/web:/data:ro").expect("volume");
        assert_eq!((data.target.as_str(), data.read_only), ("/data", true));
        assert_eq!(volume("web-data:/data").expect("volume").source, "web-data");
        for bad in ["/data", "web data:/x", "../up:/x", "a:/x:y", "a:x", "a:/"] {
            assert!(volume(bad).is_err(), "{bad}");
        }

        assert_eq!(variable("URL=a=b"), Ok(("URL", "a=b")));
        assert!(variable("URL").is_err() && variable("=x").is_err());
        assert!(stack_name("home-web_2").is_ok());
        for bad in ["", "Web", "-web", "../web", "a b"] {
            assert!(stack_name(bad).is_err(), "{bad}");
        }
        let expected = ["sh", "-c", "echo \"a b\"", ""];
        assert_eq!(words(r#"sh -c 'echo "a b"' """#).expect("words"), expected);
        assert!(words("sh -c 'open").is_err());

        assert_eq!(
            registry_server("https://GHCR.IO/").as_deref(),
            Ok("ghcr.io")
        );
        for hub in [
            "docker.io",
            "index.docker.io",
            "https://index.docker.io/v1/",
            "registry-1.docker.io",
        ] {
            assert_eq!(
                registry_server(hub).as_deref(),
                Ok("index.docker.io"),
                "{hub}"
            );
        }
        assert_eq!(
            registry_server("registry.example.test:5000").as_deref(),
            Ok("registry.example.test:5000")
        );
        assert_eq!(registry_server("[::1]:5000").as_deref(), Ok("[::1]:5000"));
        for bad in [
            "",
            "ghcr.io/org",
            "user@ghcr.io",
            "ghcr.io:0",
            "ghcr.io:70000",
            "bad host",
            "-bad.example",
        ] {
            assert!(registry_server(bad).is_err(), "{bad}");
        }
    }
}
