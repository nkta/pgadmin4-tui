//! Complétion de chemin et champ texte.

use super::*;


/// Complétion de chemin priorisant les dossiers puis les fichiers `.csv`/`.tsv`/`.txt`.
pub fn complete_import_path(input: &str, base_dir: &Path) -> files::CompletionOutcome {
    let mut outcome = files::complete_path(input, base_dir);
    outcome.candidates.sort_by(|a, b| {
        let rank = |c: &CompletionCandidate| -> u8 {
            if c.is_dir {
                0
            } else if is_import_data_file(&c.name) {
                1
            } else {
                2
            }
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    outcome
}

pub(super) fn is_import_data_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".csv") || lower.ends_with(".tsv") || lower.ends_with(".txt")
}

/// Champ texte mono-ligne avec curseur en indices de caractères (UTF-8 sûr).
#[derive(Debug, Clone, Default)]
pub(super) struct LineInput {
    pub(super) text: String,
    pub(super) cursor: usize,
}

impl LineInput {
    pub(super) fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.chars().count();
        Self { text, cursor }
    }

    pub(super) fn set(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor = self.text.chars().count();
    }

    pub(super) fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub(super) fn as_str(&self) -> &str {
        &self.text
    }

    pub(super) fn byte_index(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map(|(idx, _)| idx)
            .unwrap_or(self.text.len())
    }

    /// Traite une touche d'édition standard. Retourne `true` si le texte a changé.
    pub(super) fn handle_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('u') if ctrl => {
                if self.text.is_empty() {
                    return false;
                }
                self.clear();
                true
            }
            KeyCode::Char('a') if ctrl => {
                self.cursor = 0;
                false
            }
            KeyCode::Char('e') if ctrl => {
                self.cursor = self.text.chars().count();
                false
            }
            KeyCode::Home => {
                self.cursor = 0;
                false
            }
            KeyCode::End => {
                self.cursor = self.text.chars().count();
                false
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                false
            }
            KeyCode::Right => {
                let len = self.text.chars().count();
                if self.cursor < len {
                    self.cursor += 1;
                }
                false
            }
            KeyCode::Backspace => {
                if self.cursor == 0 {
                    return false;
                }
                let start = self.byte_index(self.cursor - 1);
                let end = self.byte_index(self.cursor);
                self.text.replace_range(start..end, "");
                self.cursor -= 1;
                true
            }
            KeyCode::Delete => {
                let len = self.text.chars().count();
                if self.cursor >= len {
                    return false;
                }
                let start = self.byte_index(self.cursor);
                let end = self.byte_index(self.cursor + 1);
                self.text.replace_range(start..end, "");
                true
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                let idx = self.byte_index(self.cursor);
                self.text.insert(idx, c);
                self.cursor += 1;
                true
            }
            _ => false,
        }
    }

    /// Rend le champ avec curseur visible s'il est focalisé.
    pub(super) fn render_spans(&self, focused: bool, placeholder: &str, disabled: bool) -> Vec<Span<'static>> {
        if disabled {
            let shown = if self.text.is_empty() {
                placeholder.to_string()
            } else {
                self.text.clone()
            };
            return vec![Span::styled(shown, Style::default().fg(Color::DarkGray))];
        }
        if !focused {
            if self.text.is_empty() {
                return vec![Span::styled(
                    placeholder.to_string(),
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::ITALIC),
                )];
            }
            return vec![Span::styled(self.text.clone(), Style::default().fg(Color::White))];
        }

        let chars: Vec<char> = self.text.chars().collect();
        let before: String = chars[..self.cursor].iter().collect();
        let cursor_char = chars.get(self.cursor).copied().unwrap_or(' ');
        let after: String = if self.cursor < chars.len() {
            chars[self.cursor + 1..].iter().collect()
        } else {
            String::new()
        };
        let mut spans = Vec::with_capacity(3);
        if !before.is_empty() {
            spans.push(Span::styled(before, Style::default().fg(Color::White)));
        }
        spans.push(Span::styled(
            cursor_char.to_string(),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
        if !after.is_empty() {
            spans.push(Span::styled(after, Style::default().fg(Color::White)));
        }
        spans
    }
}

/// Champ focalisé dans la modale d'import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ImportFocus {
    Path,
    Format,
    Header,
    Delimiter,
    Quote,
    Escape,
    NullStr,
    Encoding,
    Columns,
}
