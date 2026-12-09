//! Champ texte monoligne `TextInput`.

use super::*;

// ---------- Champ texte monoligne ----------

/// Champ texte monoligne UTF-8 avec curseur et défilement horizontal.
#[derive(Debug, Clone, Default)]
pub struct TextInput {
    pub(super) chars: Vec<char>,
    pub(super) cursor: usize,
}

impl TextInput {
    pub fn new(initial: &str) -> Self {
        let chars: Vec<char> = initial.chars().collect();
        let cursor = chars.len();
        Self { chars, cursor }
    }

    pub fn value(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn trimmed(&self) -> String {
        self.value().trim().to_string()
    }

    pub fn set(&mut self, value: &str) {
        self.chars = value.chars().collect();
        self.cursor = self.chars.len();
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('u') | KeyCode::Char('U') => {
                    self.chars.clear();
                    self.cursor = 0;
                    return true;
                }
                KeyCode::Char('k') | KeyCode::Char('K') => {
                    self.chars.truncate(self.cursor);
                    return true;
                }
                KeyCode::Char('w') | KeyCode::Char('W') => {
                    while self.cursor > 0 && self.chars[self.cursor - 1].is_whitespace() {
                        self.cursor -= 1;
                        self.chars.remove(self.cursor);
                    }
                    while self.cursor > 0 && !self.chars[self.cursor - 1].is_whitespace() {
                        self.cursor -= 1;
                        self.chars.remove(self.cursor);
                    }
                    return true;
                }
                KeyCode::Char('e') | KeyCode::Char('E') => {
                    self.cursor = self.chars.len();
                    return true;
                }
                _ => return false,
            }
        }
        if key.modifiers.contains(KeyModifiers::ALT) {
            return false;
        }
        match key.code {
            KeyCode::Char(c) => {
                self.chars.insert(self.cursor, c);
                self.cursor += 1;
                true
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.chars.remove(self.cursor);
                }
                true
            }
            KeyCode::Delete => {
                if self.cursor < self.chars.len() {
                    self.chars.remove(self.cursor);
                }
                true
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                true
            }
            KeyCode::Right => {
                self.cursor = (self.cursor + 1).min(self.chars.len());
                true
            }
            KeyCode::Home => {
                self.cursor = 0;
                true
            }
            KeyCode::End => {
                self.cursor = self.chars.len();
                true
            }
            _ => false,
        }
    }

    /// Rend le champ texte dans une ligne de largeur `width` avec curseur visible si `focused`.
    pub fn render_line(&self, width: usize, focused: bool, placeholder: &str) -> Line<'static> {
        let avail = width.max(1);
        if self.chars.is_empty() && !focused {
            let shown: String = placeholder.chars().take(avail).collect();
            return Line::from(Span::styled(shown, Style::default().fg(Color::DarkGray).italic()));
        }
        if self.chars.is_empty() && focused {
            let rest: String = placeholder.chars().skip(1).take(avail.saturating_sub(1)).collect();
            let first = placeholder.chars().next().unwrap_or(' ');
            return Line::from(vec![
                Span::styled(first.to_string(), Style::default().fg(Color::Black).bg(Color::Cyan)),
                Span::styled(rest, Style::default().fg(Color::DarkGray).italic()),
            ]);
        }

        let len = self.chars.len();
        let cursor = self.cursor.min(len);
        let scroll = if focused && cursor >= avail {
            cursor + 1 - avail
        } else {
            0
        };
        let end = (scroll + avail).min(len);

        if !focused {
            let text: String = self.chars[scroll..end].iter().collect();
            return Line::from(Span::styled(text, Style::default().fg(Color::White)));
        }

        let mut spans = Vec::with_capacity(3);
        let cursor_in_view = cursor.saturating_sub(scroll);
        let slice = &self.chars[scroll..end];
        let before: String = slice[..cursor_in_view.min(slice.len())].iter().collect();
        if !before.is_empty() {
            spans.push(Span::styled(before, Style::default().fg(Color::White)));
        }
        if cursor_in_view < slice.len() {
            let at = slice[cursor_in_view].to_string();
            spans.push(Span::styled(
                at,
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD),
            ));
            let after: String = slice[cursor_in_view + 1..].iter().collect();
            if !after.is_empty() {
                spans.push(Span::styled(after, Style::default().fg(Color::White)));
            }
        } else {
            spans.push(Span::styled(" ", Style::default().fg(Color::Black).bg(Color::Cyan)));
        }
        Line::from(spans)
    }
}
