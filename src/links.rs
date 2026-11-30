//! Web addresses in terminal text, for Cmd+click: where one starts and ends in a
//! line, and whether it is one dusktty opens.

/// What an address in plain text starts with.
const SCHEMES: &[&str] = &["https://", "http://", "ftp://", "file://", "mailto:"];

/// The address in `line` that covers the character at `at`, as a range of
/// character indexes.
pub fn url_at(line: &[char], at: usize) -> Option<std::ops::Range<usize>> {
    let mut start = 0;
    while start < line.len() {
        let Some(found) = (start..line.len()).find(|&i| SCHEMES.iter().any(|s| starts_with(&line[i..], s))) else {
            break;
        };
        let end = url_end(line, found);
        if (found..end).contains(&at) {
            return Some(found..end);
        }
        start = end.max(found + 1);
    }
    None
}

fn starts_with(text: &[char], prefix: &str) -> bool {
    let mut chars = text.iter();
    prefix.chars().all(|p| chars.next().is_some_and(|c| c.eq_ignore_ascii_case(&p)))
}

/// Where the address starting at `start` ends: at a space or a character addresses
/// don't hold, less punctuation that ends the sentence around it.
fn url_end(line: &[char], start: usize) -> usize {
    let mut end = start;
    while end < line.len() && !line[end].is_whitespace() && !"<>\"'`{}|\\^".contains(line[end]) && !line[end].is_control() {
        end += 1;
    }
    while let Some(&last) = line[start..end].last() {
        let unbalanced = |open: char, close: char| {
            last == close && line[start..end].iter().filter(|&&c| c == close).count() > line[start..end].iter().filter(|&&c| c == open).count()
        };
        if ".,;:!?".contains(last) || unbalanced('(', ')') || unbalanced('[', ']') {
            end -= 1;
        } else {
            break;
        }
    }
    // A scheme with nothing after it is not an address.
    let scheme = SCHEMES.iter().find(|s| starts_with(&line[start..], s)).map_or(0, |s| s.chars().count());
    if end - start <= scheme {
        start + 1
    } else {
        end
    }
}

/// Whether to hand `url` to the system to open: web and mail addresses, and files on
/// this machine (`on_this_host` says whether a `file://` host is this one).
pub fn openable(url: &str, on_this_host: impl Fn(&str) -> bool) -> bool {
    let lower = url.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("file://") {
        let host = rest.split('/').next().unwrap_or_default();
        // `file:////server/share`: a server after all, which Windows would reach out to.
        let path = &rest[host.len()..];
        // Written with `\` or encoded separators it is the same.
        let hidden = ["\\", "%5c", "%2f"].iter().any(|s| path.contains(s));
        return on_this_host(host) && !path.starts_with("//") && !hidden;
    }
    ["http://", "https://", "ftp://", "mailto:"].iter().any(|s| lower.starts_with(s) && lower.len() > s.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(text: &str, at: usize) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        url_at(&chars, at).map(|r| chars[r].iter().collect())
    }

    #[test]
    fn addresses_in_lines() {
        let line = "see https://example.com/a?b=1, then (http://x.org/wiki/A_(b)) and more";
        assert_eq!(find(line, 6).as_deref(), Some("https://example.com/a?b=1"));
        assert_eq!(find(line, 40).as_deref(), Some("http://x.org/wiki/A_(b)"));
        assert_eq!(find(line, 1), None);
        assert_eq!(find("한글 https://도메인.한국/경로 끝", 5).as_deref(), Some("https://도메인.한국/경로"));
        assert_eq!(find("<https://a.b/c>.", 3).as_deref(), Some("https://a.b/c"));
        assert_eq!(find("https:// nothing", 2), None);
        assert_eq!(find("mailto:me@example.com", 0).as_deref(), Some("mailto:me@example.com"));
    }

    #[test]
    fn only_some_addresses_open() {
        let here = |h: &str| h.is_empty() || h == "localhost";
        assert!(openable("https://example.com", here));
        assert!(openable("file:///Users/me/a.txt", here));
        assert!(!openable("file://server/etc/passwd", here));
        assert!(!openable("file:////server/share/x.exe", here));
        assert!(!openable("file:///\\\\server\\share", here));
        assert!(!openable("file:///%5C%5Cserver/share", here));
        assert!(!openable("javascript:alert(1)", here));
        assert!(!openable("ssh://host", here));
        assert!(!openable("http://", here));
    }
}
