//! Recursive filename search (`file.search`) with Go-compatible `filepath.Match`
//! globbing, directory skip list, result cap, and 10-second deadline.
//! Ported from Go's `HandleFileSearch` in `internal/agentcore/files/handler.go`.

use std::time::{Duration, Instant};

use labtether_agent_platform::gotime;
use labtether_agent_platform::scoped_fs::{FileStat, ScopedRoot};
use labtether_protocol::{FileEntry, FileSearchData, FileSearchResultData};

use super::FileManager;
use super::scope::join_clean;

const DEFAULT_MAX_RESULTS: usize = 100;
const CAP_MAX_RESULTS: usize = 500;
const SEARCH_TIMEOUT: Duration = Duration::from_secs(10);
const READ_BATCH: usize = 256;
const SKIP_DIRS: &[&str] = &[".git", "node_modules", ".cache"];

impl FileManager {
    pub fn handle_search(&self, req: FileSearchData) -> FileSearchResultData {
        let target = match self.open_scoped_path(&req.path) {
            Ok(target) => target,
            Err(err) => {
                return FileSearchResultData {
                    request_id: req.request_id,
                    matches: Vec::new(),
                    error: err,
                    truncated: false,
                };
            }
        };

        let max_results = if req.max_results <= 0 {
            DEFAULT_MAX_RESULTS
        } else {
            (req.max_results as usize).min(CAP_MAX_RESULTS)
        };

        let pattern = if req.pattern.trim().is_empty() {
            "*"
        } else {
            req.pattern.as_str()
        };
        if let Err(err) = validate_glob(pattern) {
            return FileSearchResultData {
                request_id: req.request_id,
                matches: Vec::new(),
                error: err.to_owned(),
                truncated: false,
            };
        }

        let search = NameSearch {
            pattern,
            ignore_case: false,
            show_hidden: true,
            max_results,
        };
        let (found, truncated) = search_names(&target.root, &target.rel, &search);
        FileSearchResultData {
            request_id: req.request_id,
            matches: found
                .into_iter()
                .map(|found| FileEntry {
                    path: join_clean(&target.base, &found.rel),
                    name: found.name,
                    size: found.info.size,
                    mode: found.info.go_mode_string(),
                    mod_time: gotime::rfc3339(found.info.mtime_sec, 0),
                    is_dir: found.info.is_dir(),
                })
                .collect(),
            error: String::new(),
            truncated,
        }
    }
}

/// Which names a search finds. `pattern` is valid for [`validate_glob`], and in small letters
/// when the search ignores the case.
pub(super) struct NameSearch<'a> {
    pub pattern: &'a str,
    pub ignore_case: bool,
    pub show_hidden: bool,
    pub max_results: usize,
}

/// A file or folder whose name matches.
pub(super) struct Found {
    /// Below the root that was searched in.
    pub rel: String,
    pub name: String,
    pub info: FileStat,
}

/// Walks the folder `rel` and returns what matches, and whether it stopped early. Folders that
/// cannot be read are skipped.
pub(super) fn search_names(
    root: &ScopedRoot,
    rel: &str,
    search: &NameSearch<'_>,
) -> (Vec<Found>, bool) {
    let mut state = SearchState {
        root,
        search,
        deadline: Instant::now() + SEARCH_TIMEOUT,
        matches: Vec::new(),
        truncated: false,
    };
    // Match Go's `fs.WalkDir`: walk if the starting path is a directory.
    if let Ok(info) = root.stat(rel)
        && info.is_dir()
    {
        state.walk_dir(rel, true);
    }
    if Instant::now() >= state.deadline {
        state.truncated = true;
    }
    (state.matches, state.truncated)
}

struct SearchState<'a> {
    root: &'a ScopedRoot,
    search: &'a NameSearch<'a>,
    deadline: Instant,
    matches: Vec<Found>,
    truncated: bool,
}

impl SearchState<'_> {
    fn is_match(&self, name: &str) -> bool {
        let pattern = self.search.pattern;
        if self.search.ignore_case {
            glob_match(pattern, &name.to_lowercase()).unwrap_or(false)
        } else {
            glob_match(pattern, name).unwrap_or(false)
        }
    }

    fn walk_dir(&mut self, dir_rel: &str, is_root: bool) {
        if Instant::now() >= self.deadline {
            self.truncated = true;
            return;
        }
        let opened = if is_root {
            self.root.open_dir(dir_rel)
        } else {
            self.root.open_dir_nofollow(dir_rel)
        };
        let Ok(mut dir) = opened else {
            return;
        };

        let mut entries = Vec::new();
        loop {
            if Instant::now() >= self.deadline {
                self.truncated = true;
                return;
            }
            match dir.read_batch(READ_BATCH) {
                Ok(batch) if batch.is_empty() => break,
                Ok(batch) => entries.extend(batch),
                Err(_) => break,
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));

        for entry in entries {
            if Instant::now() >= self.deadline {
                self.truncated = true;
                return;
            }
            let Ok(info) = dir.lstat_entry(&entry.raw_name) else {
                continue;
            };
            let is_dir = info.is_dir();
            if is_dir && SKIP_DIRS.contains(&entry.name.as_str()) {
                continue;
            }
            if !self.search.show_hidden && entry.name.starts_with('.') {
                continue;
            }
            let child_rel = join_clean(dir_rel, &entry.name);
            if self.is_match(&entry.name) {
                self.matches.push(Found {
                    rel: child_rel.clone(),
                    name: entry.name.clone(),
                    info,
                });
                if self.matches.len() >= self.search.max_results {
                    self.truncated = true;
                    return;
                }
            }
            if is_dir {
                self.walk_dir(&child_rel, false);
                if self.truncated {
                    return;
                }
            }
        }
    }
}

/// Validates a Go `filepath.Match` glob pattern without matching a filename.
pub(crate) fn validate_glob(pattern: &str) -> Result<(), &'static str> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                if i + 1 >= chars.len() {
                    return Err("syntax error in pattern");
                }
                i += 2;
            }
            '[' => {
                i = scan_class(&chars, i + 1)?.next;
            }
            _ => i += 1,
        }
    }
    Ok(())
}

/// Matches `name` against a Go `filepath.Match` filename glob pattern (`*`,
/// `?`, `[...]`, `[^...]`, `\x`).
pub(crate) fn glob_match(pattern: &str, name: &str) -> Result<bool, &'static str> {
    validate_glob(pattern)?;
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = name.chars().collect();
    match_slice(&pat, &txt)
}

fn match_slice(pat: &[char], txt: &[char]) -> Result<bool, &'static str> {
    let mut p = 0;
    let mut t = 0;
    while p < pat.len() {
        match pat[p] {
            '*' => {
                while p < pat.len() && pat[p] == '*' {
                    p += 1;
                }
                if p == pat.len() {
                    return Ok(true);
                }
                for split in t..=txt.len() {
                    if match_slice(&pat[p..], &txt[split..])? {
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
            '?' => {
                if t >= txt.len() {
                    return Ok(false);
                }
                p += 1;
                t += 1;
            }
            '\\' => {
                if p + 1 >= pat.len() {
                    return Err("syntax error in pattern");
                }
                if t >= txt.len() || txt[t] != pat[p + 1] {
                    return Ok(false);
                }
                p += 2;
                t += 1;
            }
            '[' => {
                let class = scan_class(pat, p + 1)?;
                if t >= txt.len() {
                    return Ok(false);
                }
                let matched = class
                    .ranges
                    .iter()
                    .any(|&(lo, hi)| txt[t] >= lo && txt[t] <= hi);
                if matched == class.negated {
                    return Ok(false);
                }
                p = class.next;
                t += 1;
            }
            ch => {
                if t >= txt.len() || txt[t] != ch {
                    return Ok(false);
                }
                p += 1;
                t += 1;
            }
        }
    }
    Ok(t == txt.len())
}

struct CharClass {
    next: usize,
    negated: bool,
    ranges: Vec<(char, char)>,
}

fn scan_class(pat: &[char], start: usize) -> Result<CharClass, &'static str> {
    let mut i = start;
    if i >= pat.len() {
        return Err("syntax error in pattern");
    }
    let negated = pat[i] == '^';
    if negated {
        i += 1;
    }
    let mut ranges = Vec::new();
    let mut count = 0usize;
    while i < pat.len() {
        if pat[i] == ']' && count > 0 {
            return Ok(CharClass {
                next: i + 1,
                negated,
                ranges,
            });
        }
        let (lo, next) = read_class_char(pat, i)?;
        i = next;
        count += 1;
        if i + 1 < pat.len() && pat[i] == '-' && pat[i + 1] != ']' {
            let (hi, after) = read_class_char(pat, i + 1)?;
            if hi < lo {
                return Err("syntax error in pattern");
            }
            ranges.push((lo, hi));
            i = after;
        } else {
            ranges.push((lo, lo));
        }
    }
    Err("syntax error in pattern")
}

fn read_class_char(pat: &[char], i: usize) -> Result<(char, usize), &'static str> {
    if i >= pat.len() {
        return Err("syntax error in pattern");
    }
    if pat[i] == '\\' {
        if i + 1 >= pat.len() {
            return Err("syntax error in pattern");
        }
        Ok((pat[i + 1], i + 2))
    } else {
        Ok((pat[i], i + 1))
    }
}
