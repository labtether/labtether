//! What the import says: what moves, what does not and why.

use std::fmt::{self, Write as _};

/// Longer names are cut in the list, not in the database.
const LONGEST_NAME: usize = 80;

/// Everything the import has to say about the old Hub. It never holds a secret.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    check: bool,
    sections: Vec<Section>,
}

/// One kind of record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Section {
    title: &'static str,
    moved: usize,
    names: Vec<String>,
    /// Names by reason, in the order in which the reasons came up.
    left: Vec<(String, usize, Vec<String>)>,
    notes: Vec<String>,
}

impl Report {
    pub(super) fn new(check: bool) -> Self {
        Self {
            check,
            sections: Vec::new(),
        }
    }

    pub(super) fn add(&mut self, section: Section) {
        self.sections.push(section);
    }
}

impl Section {
    pub(super) fn new(title: &'static str) -> Self {
        Self {
            title,
            ..Self::default()
        }
    }

    pub(super) fn moves(&mut self, name: &str) {
        self.moved += 1;
        self.names.push(shown(name));
    }

    /// Records without a name of their own, such as log lines.
    pub(super) fn moves_many(&mut self, count: usize) {
        self.moved += count;
    }

    pub(super) fn stays(&mut self, name: &str, why: impl Into<String>) {
        self.stays_many(1, vec![shown(name)], why);
    }

    pub(super) fn stays_many(&mut self, count: usize, names: Vec<String>, why: impl Into<String>) {
        if count == 0 {
            return;
        }
        let why = why.into();
        match self.left.iter_mut().find(|(known, ..)| *known == why) {
            Some((_, total, known)) => {
                *total += count;
                known.extend(names);
            }
            None => self.left.push((why, count, names)),
        }
    }

    pub(super) fn note(&mut self, text: impl Into<String>) {
        let text = text.into();
        if !self.notes.contains(&text) {
            self.notes.push(text);
        }
    }
}

/// A name as it can go to a terminal: one line, and nothing that controls the terminal.
pub(super) fn shown(name: &str) -> String {
    let clean = |c: char| if c.is_control() { ' ' } else { c };
    let name: String = name.trim().chars().map(clean).collect();
    if name.chars().count() <= LONGEST_NAME {
        return name;
    }
    let cut: String = name.chars().take(LONGEST_NAME).collect();
    format!("{cut}…")
}

fn listed(count: usize, names: &[String]) -> String {
    if names.is_empty() {
        count.to_string()
    } else {
        format!("{count} ({})", names.join(", "))
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (moves, stays) = if self.check {
            ("Will move", "Will not move")
        } else {
            ("Moved", "Not moved")
        };
        for section in &self.sections {
            let mut text = format!("{}\n", section.title);
            if section.moved > 0 {
                let what = listed(section.moved, &section.names);
                writeln!(text, "  {moves}: {what}")?;
            }
            for (why, count, names) in &section.left {
                writeln!(text, "  {stays}: {}", listed(*count, names))?;
                writeln!(text, "    {why}")?;
            }
            for note in &section.notes {
                writeln!(text, "  Note: {note}")?;
            }
            if section.moved == 0 && section.left.is_empty() {
                writeln!(text, "  None in the old Hub")?;
            }
            writeln!(f, "{text}")?;
        }
        f.write_str(if self.check {
            "This was a check. Nothing was written."
        } else {
            "The move is complete. The old Hub and its database are unchanged."
        })
    }
}
