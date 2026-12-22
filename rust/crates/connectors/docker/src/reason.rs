//! Docker's own words for a refusal, without the IDs that mean nothing to a person.

/// Docker's short form of an ID.
const SHORT_ID: usize = 12;

/// Returns `message` without container, endpoint and image IDs.
///
/// `Conflict. The container name "/web" is already in use by container "3f0c…". You have to …`
/// becomes `Conflict. The container name "web" is already in use by another container. You …`.
pub fn plain_reason(message: &str) -> String {
    let message = message.trim();
    let message = message
        .strip_prefix("Error response from daemon: ")
        .unwrap_or(message);
    let mut words: Vec<String> = Vec::new();
    for word in message.split_whitespace() {
        let Some(id) = id_in(word) else {
            words.push(word.replace("\"/", "\""));
            continue;
        };
        let (_, end) = word.split_at(id.end);
        let ending: String = end
            .chars()
            .filter(|c| matches!(c, '.' | ',' | ':'))
            .collect();
        let last = words.last().map(String::as_str);
        if last == Some("container") {
            words.pop();
            let how = words.last().map(String::as_str);
            if how.is_some_and(|how| matches!(how, "running" | "stopped" | "paused")) {
                let how = words.pop().unwrap_or_default();
                words.push(format!("a {how} container{ending}"));
            } else {
                words.push(format!("another container{ending}"));
            }
        } else if let Some(last) = words.last_mut() {
            // "No such container: 3f0c…" ends without its colon.
            if ending.is_empty() {
                last.truncate(last.trim_end_matches(':').len());
            } else if !last.ends_with([':', '.', ',']) {
                last.push_str(&ending);
            }
        }
    }
    words.join(" ")
}

/// Finds an ID that is the whole of a word, apart from quotes, brackets and punctuation.
fn id_in(word: &str) -> Option<std::ops::Range<usize>> {
    let start = word.find(|c: char| c.is_ascii_alphanumeric())?;
    let rest = &word[start..];
    let digest = rest.strip_prefix("sha256:").unwrap_or(rest);
    let skipped = rest.len() - digest.len();
    let length = digest
        .find(|c: char| !c.is_ascii_hexdigit())
        .unwrap_or(digest.len());
    let after = &digest[length..];
    let whole =
        !after.contains(|c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_'));
    let id = &digest[..length];
    let looks_like_id = length >= SHORT_ID && id.bytes().any(|byte| byte.is_ascii_digit());
    let end = start + skipped + length;
    (whole && looks_like_id).then_some(start..end)
}

#[cfg(test)]
mod tests {
    use super::plain_reason;

    const ID: &str = "3f0c5e0b1d6a7788990011223344556677889900aabbccddeeff001122334455";

    /// Risk: a refusal shows a container ID instead of what is wrong, or loses Docker's reason.
    #[test]
    fn a_refusal_keeps_the_reason_and_drops_the_ids() {
        for (said, expected) in [
            (
                format!(
                    "Conflict. The container name \"/web\" is already in use by container \"{ID}\". You have to remove (or rename) that container."
                ),
                "Conflict. The container name \"web\" is already in use by another container. You have to remove (or rename) that container.",
            ),
            (
                format!(
                    "driver failed programming external connectivity on endpoint web ({ID}): Bind for 0.0.0.0:8080 failed: port is already allocated"
                ),
                "driver failed programming external connectivity on endpoint web: Bind for 0.0.0.0:8080 failed: port is already allocated",
            ),
            (format!("No such container: {ID}"), "No such container"),
            (
                "conflict: unable to delete 3f0c5e0b1d6a (must be forced) - image is being used by stopped container 9988776655aa".to_owned(),
                "conflict: unable to delete (must be forced) - image is being used by a stopped container",
            ),
            (
                "pull access denied for registry.example/app/1234567890ab, repository does not exist".to_owned(),
                "pull access denied for registry.example/app/1234567890ab, repository does not exist",
            ),
        ] {
            assert_eq!(plain_reason(&said), expected);
        }
    }
}
