//! Outils d'édition de l'éditeur SQL :
//!
//! - `Ctrl+F` : chercher (texte ou expression régulière, sensible ou non à la casse) ;
//! - `Ctrl+R` : chercher / remplacer (occurrence courante ou toutes) ;
//! - `Ctrl+G` : aller à la ligne (`ligne` ou `ligne:colonne`) ;
//! - `Ctrl+/` : commenter / décommenter les lignes sélectionnées (ou la ligne courante).
//!
//! La recherche se fait ligne par ligne ; l'occurrence courante est sélectionnée dans
//! l'éditeur (elle apparaît donc avec le style de sélection).

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui_textarea::{CursorMove, TextArea};
use regex::{Regex, RegexBuilder};

/// Une occurrence : ligne, colonne de début et de fin (en caractères, fin exclue).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub row: usize,
    pub start: usize,
    pub end: usize,
}

/// Mode de la barre affichée sous l'éditeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Find,
    Replace,
    Goto,
}

/// Champ actif en mode remplacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum FieldSel {
    #[default]
    Find,
    Replace,
}

/// État des outils d'édition (un seul pour toute l'application).
#[derive(Debug, Default)]
pub struct EditorTools {
    mode: Option<Mode>,
    field: FieldSel,
    /// Motif recherché (conservé entre deux ouvertures).
    pub pattern: String,
    /// Texte de remplacement (`$1`, `${nom}` acceptés en mode regex).
    pub replacement: String,
    goto: String,
    /// Expression régulière (sinon texte littéral).
    pub regex: bool,
    /// Respecter la casse.
    pub case_sensitive: bool,
    /// Position du curseur à l'ouverture (point de départ de la recherche incrémentale).
    origin: (usize, usize),
    /// Message affiché à droite de la barre (nombre d'occurrences, erreur).
    info: String,
}

/// Résultat d'une touche traitée par la barre.
#[derive(Debug, PartialEq, Eq)]
pub enum ToolAction {
    /// Touche consommée.
    Consumed,
    /// Barre fermée (message éventuel pour la barre d'état).
    Closed(Option<String>),
    /// Message pour la barre d'état.
    Status(String),
}

/// Raccourci d'outil reconnu dans l'éditeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Find,
    Replace,
    Goto,
    ToggleComment,
    /// `Ctrl+Z` : annuler (en plus de `Ctrl+U`).
    Undo,
    /// `Alt+Z` : rétablir (`Ctrl+R` sert désormais à remplacer).
    Redo,
}

/// Reconnaît `Ctrl+F`, `Ctrl+R`, `Ctrl+G` et `Ctrl+/` (souvent transmis comme `Ctrl+7` ou `Ctrl+_`).
pub fn match_shortcut(key: KeyEvent) -> Option<Shortcut> {
    if key.modifiers == KeyModifiers::ALT
        && matches!(key.code, KeyCode::Char('z') | KeyCode::Char('Z'))
    {
        return Some(Shortcut::Redo);
    }
    if !key.modifiers.contains(KeyModifiers::CONTROL) || key.modifiers.contains(KeyModifiers::ALT) {
        return None;
    }
    match key.code {
        KeyCode::Char('f') | KeyCode::Char('F') => Some(Shortcut::Find),
        KeyCode::Char('r') | KeyCode::Char('R') => Some(Shortcut::Replace),
        KeyCode::Char('g') | KeyCode::Char('G') => Some(Shortcut::Goto),
        KeyCode::Char('/') | KeyCode::Char('7') | KeyCode::Char('_') => {
            Some(Shortcut::ToggleComment)
        }
        KeyCode::Char('z') | KeyCode::Char('Z') => Some(Shortcut::Undo),
        _ => None,
    }
}

/// Compile le motif selon les options.
pub fn build_regex(pattern: &str, regex: bool, case_sensitive: bool) -> Result<Regex, String> {
    let src = if regex { pattern.to_string() } else { regex::escape(pattern) };
    RegexBuilder::new(&src).case_insensitive(!case_sensitive).build().map_err(|e| {
        let msg = e.to_string();
        let last = msg.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("motif invalide");
        format!("Regex invalide : {}", last.trim().trim_start_matches("error: "))
    })
}

/// Position du curseur (ligne, colonne).
pub fn cur(editor: &TextArea<'_>) -> (usize, usize) {
    let c = editor.cursor();
    (c.0, c.1)
}

fn char_col(line: &str, byte: usize) -> usize {
    line[..byte].chars().count()
}

fn byte_of(line: &str, col: usize) -> usize {
    line.char_indices().nth(col).map_or(line.len(), |(b, _)| b)
}

/// Toutes les occurrences (non vides) du motif, ligne par ligne.
pub fn find_matches(lines: &[String], re: &Regex) -> Vec<Match> {
    let mut out = Vec::new();
    for (row, line) in lines.iter().enumerate() {
        for m in re.find_iter(line) {
            if m.start() == m.end() {
                continue;
            }
            out.push(Match { row, start: char_col(line, m.start()), end: char_col(line, m.end()) });
        }
    }
    out
}

/// Indice de la première occurrence à partir de `pos` (incluse), en bouclant.
fn next_from(matches: &[Match], pos: (usize, usize)) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    Some(matches.iter().position(|m| (m.row, m.start) >= pos).unwrap_or(0))
}

/// Indice de la dernière occurrence strictement avant `pos`, en bouclant.
fn prev_from(matches: &[Match], pos: (usize, usize)) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    Some(matches.iter().rposition(|m| (m.row, m.start) < pos).unwrap_or(matches.len() - 1))
}

/// Sélectionne l'occurrence dans l'éditeur (curseur en fin d'occurrence).
pub fn select_match(editor: &mut TextArea<'_>, m: Match) {
    editor.cancel_selection();
    editor.move_cursor(CursorMove::Jump(m.row as u16, m.start as u16));
    editor.start_selection();
    editor.move_cursor(CursorMove::Jump(m.row as u16, m.end as u16));
}

/// Texte de remplacement d'une occurrence (expansion `$1` en mode regex).
fn expand(re: &Regex, line: &str, m: Match, replacement: &str, regex: bool) -> String {
    if !regex {
        return replacement.to_string();
    }
    let b = byte_of(line, m.start);
    match re.captures_at(line, b) {
        Some(caps) if caps.get(0).is_some_and(|c| c.start() == b) => {
            let mut dst = String::new();
            caps.expand(replacement, &mut dst);
            dst
        }
        _ => replacement.to_string(),
    }
}

/// Remplace toutes les occurrences ; renvoie le nouveau texte et le nombre de remplacements.
pub fn replace_all_text(
    lines: &[String],
    re: &Regex,
    replacement: &str,
    regex: bool,
) -> (Vec<String>, usize) {
    let mut count = 0;
    let out = lines
        .iter()
        .map(|line| {
            let mut res = String::with_capacity(line.len());
            let mut last = 0;
            for caps in re.captures_iter(line) {
                let m0 = caps.get(0).expect("groupe 0");
                if m0.start() == m0.end() {
                    continue;
                }
                res.push_str(&line[last..m0.start()]);
                if regex {
                    caps.expand(replacement, &mut res);
                } else {
                    res.push_str(replacement);
                }
                last = m0.end();
                count += 1;
            }
            res.push_str(&line[last..]);
            res
        })
        .collect();
    (out, count)
}

/// Position (ligne, colonne) d'un indice de caractère dans un texte joint par `\n`.
fn pos_of(text: &[char], idx: usize) -> (usize, usize) {
    let mut row = 0;
    let mut col = 0;
    for &c in &text[..idx] {
        if c == '\n' {
            row += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    (row, col)
}

/// Remplace le texte de l'éditeur en ne touchant que la zone qui change
/// (préfixe et suffixe communs conservés). L'historique garde la modification :
/// `Ctrl+Z` l'annule (deux appuis si du texte a été à la fois supprimé et inséré).
pub fn set_text_undoable(editor: &mut TextArea<'_>, lines: &[String], cursor: (usize, usize)) {
    let old: Vec<char> = editor.lines().join("\n").chars().collect();
    let new: Vec<char> = lines.join("\n").chars().collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix =
        old.iter().rev().zip(new.iter().rev()).take(max_suffix).take_while(|(a, b)| a == b).count();
    if prefix == old.len() && prefix == new.len() {
        return;
    }
    let (r1, c1) = pos_of(&old, prefix);
    let (r2, c2) = pos_of(&old, old.len() - suffix);
    editor.cancel_selection();
    editor.move_cursor(CursorMove::Jump(r1 as u16, c1 as u16));
    if (r1, c1) != (r2, c2) {
        editor.start_selection();
        editor.move_cursor(CursorMove::Jump(r2 as u16, c2 as u16));
    }
    let inserted: String = new[prefix..new.len() - suffix].iter().collect();
    if inserted.is_empty() {
        editor.cut();
    } else {
        editor.insert_str(inserted);
    }
    editor.cancel_selection();
    let row = cursor.0.min(lines.len().saturating_sub(1));
    let col = cursor.1.min(lines.get(row).map_or(0, |l| l.chars().count()));
    editor.move_cursor(CursorMove::Jump(row as u16, col as u16));
}

/// Commente (`-- `) ou décommente les lignes `first..=last`.
/// Les lignes vides sont ignorées ; si toutes les lignes non vides sont commentées, on décommente.
pub fn toggle_comment_lines(lines: &[String], first: usize, last: usize) -> (Vec<String>, bool) {
    let mut out = lines.to_vec();
    let last = last.min(lines.len().saturating_sub(1));
    let range = first..=last;
    let targets: Vec<usize> = range.clone().filter(|&i| !lines[i].trim().is_empty()).collect();
    if targets.is_empty() {
        return (out, false);
    }
    let all_commented = targets.iter().all(|&i| lines[i].trim_start().starts_with("--"));
    if all_commented {
        for &i in &targets {
            let l = &lines[i];
            let indent = l.len() - l.trim_start().len();
            let rest = &l[indent + 2..];
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            out[i] = format!("{}{rest}", &l[..indent]);
        }
        (out, false)
    } else {
        let indent = targets
            .iter()
            .map(|&i| lines[i].len() - lines[i].trim_start().len())
            .min()
            .unwrap_or(0);
        for &i in &targets {
            let l = &lines[i];
            // L'indentation commune est faite d'espaces / tabulations (octets ASCII).
            out[i] = format!("{}-- {}", &l[..indent], &l[indent..]);
        }
        (out, true)
    }
}

/// `Ctrl+/` : commente ou décommente la sélection (lignes entières) ou la ligne courante.
pub fn toggle_comment(editor: &mut TextArea<'_>) -> String {
    let (row, col) = cur(editor);
    let (first, last) = match editor.selection_range() {
        Some(((r1, _), (r2, c2))) => (r1, if c2 == 0 && r2 > r1 { r2 - 1 } else { r2 }),
        None => (row, row),
    };
    let lines: Vec<String> = editor.lines().to_vec();
    let (new, commented) = toggle_comment_lines(&lines, first, last);
    if new == lines {
        return "Rien à commenter (lignes vides).".into();
    }
    let delta = new[row].chars().count() as isize - lines[row].chars().count() as isize;
    let new_col = (col as isize + delta).max(0) as usize;
    set_text_undoable(editor, &new, (row, new_col));
    let n = last - first + 1;
    let what = if n > 1 { format!("{n} lignes") } else { "Ligne".to_string() };
    if commented { format!("{what} commentée(s).") } else { format!("{what} décommentée(s).") }
}

/// Analyse `ligne` ou `ligne:colonne` (base 1).
pub fn parse_goto(s: &str) -> Option<(usize, Option<usize>)> {
    let s = s.trim();
    let (l, c) = match s.split_once(':') {
        Some((l, c)) => (l, Some(c)),
        None => (s, None),
    };
    let l: usize = l.trim().parse().ok().filter(|&n| n > 0)?;
    let c = match c {
        Some(c) if !c.trim().is_empty() => Some(c.trim().parse().ok().filter(|&n: &usize| n > 0)?),
        _ => None,
    };
    Some((l, c))
}

impl EditorTools {
    pub fn is_open(&self) -> bool {
        self.mode.is_some()
    }

    /// Ouvre la barre ; en recherche, une sélection d'une seule ligne devient le motif.
    pub fn open(&mut self, mode: Mode, editor: &TextArea<'_>) -> String {
        self.mode = Some(mode);
        self.field = FieldSel::Find;
        self.info.clear();
        self.origin = cur(editor);
        if mode == Mode::Goto {
            self.goto.clear();
            return format!(
                "Aller à la ligne (1 à {}) : saisir ligne ou ligne:colonne, Entrée.",
                editor.lines().len()
            );
        }
        if let Some(((r1, c1), (r2, c2))) = editor.selection_range()
            && r1 == r2
            && c1 != c2
        {
            let line = &editor.lines()[r1];
            self.pattern = line.chars().skip(c1).take(c2 - c1).collect();
            if self.regex {
                self.pattern = regex::escape(&self.pattern);
            }
            self.origin = (r1, c1);
        }
        self.refresh_info(editor);
        match mode {
            Mode::Find => "Chercher : Entrée/↓ suivant · ↑ précédent · Alt+R regex · Alt+C casse · Échap fermer".into(),
            _ => "Remplacer : Tab champ · Entrée remplacer et suivant · Ctrl+A tout remplacer · Alt+R regex · Échap fermer".into(),
        }
    }

    pub fn close(&mut self) {
        self.mode = None;
        self.info.clear();
    }

    fn regex_or_info(&mut self) -> Option<Regex> {
        if self.pattern.is_empty() {
            self.info.clear();
            return None;
        }
        match build_regex(&self.pattern, self.regex, self.case_sensitive) {
            Ok(re) => Some(re),
            Err(e) => {
                self.info = e;
                None
            }
        }
    }

    fn refresh_info(&mut self, editor: &TextArea<'_>) {
        let Some(re) = self.regex_or_info() else { return };
        let matches = find_matches(editor.lines(), &re);
        self.info = if matches.is_empty() {
            "aucune occurrence".into()
        } else {
            let cur = editor
                .selection_range()
                .and_then(|((r, c), _)| matches.iter().position(|m| m.row == r && m.start == c));
            match cur {
                Some(i) => format!("{}/{}", i + 1, matches.len()),
                None => format!("{} occurrence(s)", matches.len()),
            }
        };
    }

    /// Recherche incrémentale depuis le point d'origine.
    fn search_incremental(&mut self, editor: &mut TextArea<'_>) {
        let Some(re) = self.regex_or_info() else {
            editor.cancel_selection();
            return;
        };
        let matches = find_matches(editor.lines(), &re);
        match next_from(&matches, self.origin) {
            Some(i) => select_match(editor, matches[i]),
            None => editor.cancel_selection(),
        }
        self.refresh_info(editor);
    }

    /// Occurrence suivante (`forward`) ou précédente.
    pub fn step(&mut self, editor: &mut TextArea<'_>, forward: bool) -> bool {
        let Some(re) = self.regex_or_info() else { return false };
        let matches = find_matches(editor.lines(), &re);
        let here = cur(editor);
        let start = editor.selection_range().map_or(here, |(s, _)| s);
        let idx = if forward {
            let after = editor.selection_range().map_or(here, |(s, _)| (s.0, s.1 + 1));
            next_from(&matches, after)
        } else {
            prev_from(&matches, start)
        };
        let found = idx.map(|i| select_match(editor, matches[i])).is_some();
        if found {
            self.origin = editor.selection_range().map_or(cur(editor), |(s, _)| s);
        }
        self.refresh_info(editor);
        found
    }

    /// Remplace l'occurrence sélectionnée (si c'en est une) puis passe à la suivante.
    pub fn replace_current(&mut self, editor: &mut TextArea<'_>) -> Option<String> {
        let re = self.regex_or_info()?;
        let matches = find_matches(editor.lines(), &re);
        let current = editor.selection_range().and_then(|((r, c), (r2, c2))| {
            matches.iter().copied().find(|m| m.row == r && m.start == c && r2 == r && m.end == c2)
        });
        let Some(m) = current else {
            // Pas encore sur une occurrence : on s'y place d'abord.
            if !self.step(editor, true) {
                return Some("Aucune occurrence à remplacer.".into());
            }
            return None;
        };
        let line = editor.lines()[m.row].clone();
        let rep = expand(&re, &line, m, &self.replacement, self.regex);
        select_match(editor, m);
        editor.insert_str(&rep);
        // Reprend après le texte inséré.
        let after = (m.row, m.start + rep.chars().count());
        let matches = find_matches(editor.lines(), &re);
        match next_from(&matches, after) {
            Some(i) => select_match(editor, matches[i]),
            None => editor.cancel_selection(),
        }
        self.origin = editor.selection_range().map_or(cur(editor), |(s, _)| s);
        self.refresh_info(editor);
        if matches.is_empty() { Some("Dernière occurrence remplacée.".into()) } else { None }
    }

    /// Remplace toutes les occurrences (une seule étape d'annulation).
    pub fn replace_all(&mut self, editor: &mut TextArea<'_>) -> String {
        let Some(re) = self.regex_or_info() else {
            return if self.info.is_empty() { "Motif vide.".into() } else { self.info.clone() };
        };
        let lines = editor.lines().to_vec();
        let (new, n) = replace_all_text(&lines, &re, &self.replacement, self.regex);
        if n == 0 {
            return "Aucune occurrence à remplacer.".into();
        }
        let cursor = cur(editor);
        set_text_undoable(editor, &new, cursor);
        self.refresh_info(editor);
        format!("{n} occurrence(s) remplacée(s) (Ctrl+Z annule).")
    }

    /// Touche reçue pendant que la barre est ouverte.
    pub fn on_key(&mut self, key: KeyEvent, editor: &mut TextArea<'_>) -> ToolAction {
        let Some(mode) = self.mode else { return ToolAction::Closed(None) };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if key.code == KeyCode::Esc {
            self.close();
            return ToolAction::Closed(None);
        }
        if mode == Mode::Goto {
            match key.code {
                KeyCode::Enter => {
                    self.close();
                    let Some((l, c)) = parse_goto(&self.goto) else {
                        return ToolAction::Closed(Some(format!(
                            "Numéro de ligne invalide : « {} ».",
                            self.goto
                        )));
                    };
                    let total = editor.lines().len();
                    let row = l.min(total) - 1;
                    let len = editor.lines()[row].chars().count();
                    let col = c.map_or(0, |c| (c - 1).min(len));
                    editor.cancel_selection();
                    editor.move_cursor(CursorMove::Jump(row as u16, col as u16));
                    return ToolAction::Closed(Some(format!("Ligne {} / {total}.", row + 1)));
                }
                KeyCode::Backspace => {
                    self.goto.pop();
                }
                KeyCode::Char(ch) if !ctrl && !alt && (ch.is_ascii_digit() || ch == ':') => {
                    self.goto.push(ch)
                }
                _ => {}
            }
            return ToolAction::Consumed;
        }
        // Options communes.
        if alt {
            match key.code {
                KeyCode::Char('r') | KeyCode::Char('R') => {
                    self.regex = !self.regex;
                    self.search_incremental(editor);
                    return ToolAction::Status(format!(
                        "Expression régulière : {}.",
                        if self.regex { "oui" } else { "non" }
                    ));
                }
                KeyCode::Char('c') | KeyCode::Char('C') => {
                    self.case_sensitive = !self.case_sensitive;
                    self.search_incremental(editor);
                    return ToolAction::Status(format!(
                        "Respecter la casse : {}.",
                        if self.case_sensitive { "oui" } else { "non" }
                    ));
                }
                _ => return ToolAction::Consumed,
            }
        }
        if ctrl {
            match key.code {
                KeyCode::Char('a') if mode == Mode::Replace => {
                    return ToolAction::Status(self.replace_all(editor));
                }
                KeyCode::Char('f') => {
                    self.mode = Some(Mode::Find);
                    self.field = FieldSel::Find;
                }
                KeyCode::Char('r') => self.mode = Some(Mode::Replace),
                KeyCode::Char('z') => {
                    let done = editor.undo();
                    self.refresh_info(editor);
                    if !done {
                        return ToolAction::Status("Rien à annuler.".into());
                    }
                }
                KeyCode::Char('u') => match self.field {
                    FieldSel::Find => {
                        self.pattern.clear();
                        self.search_incremental(editor);
                    }
                    FieldSel::Replace => self.replacement.clear(),
                },
                _ => {}
            }
            return ToolAction::Consumed;
        }
        match key.code {
            KeyCode::Tab | KeyCode::BackTab if mode == Mode::Replace => {
                self.field = match self.field {
                    FieldSel::Find => FieldSel::Replace,
                    FieldSel::Replace => FieldSel::Find,
                };
            }
            KeyCode::Down => {
                self.step(editor, true);
            }
            KeyCode::Up => {
                self.step(editor, false);
            }
            KeyCode::Enter if mode == Mode::Replace && self.field == FieldSel::Replace => {
                if let Some(msg) = self.replace_current(editor) {
                    return ToolAction::Status(msg);
                }
            }
            KeyCode::Enter => {
                let back = key.modifiers.contains(KeyModifiers::SHIFT);
                if !self.step(editor, !back)
                    && !self.pattern.is_empty()
                    && self.info.starts_with("aucune")
                {
                    return ToolAction::Status(format!("« {} » introuvable.", self.pattern));
                }
            }
            KeyCode::Backspace => match self.field {
                FieldSel::Find => {
                    self.pattern.pop();
                    self.search_incremental(editor);
                }
                FieldSel::Replace => {
                    self.replacement.pop();
                }
            },
            KeyCode::Char(ch) => match self.field {
                FieldSel::Find => {
                    self.pattern.push(ch);
                    self.search_incremental(editor);
                }
                FieldSel::Replace => self.replacement.push(ch),
            },
            _ => {}
        }
        ToolAction::Consumed
    }
}

/// Dessine la barre sur la dernière ligne de `area` (bordure basse de l'éditeur).
pub fn draw(f: &mut Frame, tools: &EditorTools, area: Rect) {
    let Some(mode) = tools.mode else { return };
    if area.height < 3 || area.width < 20 {
        return;
    }
    let bar = Rect { x: area.x + 1, y: area.y + area.height - 1, width: area.width - 2, height: 1 };
    let label = Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD);
    let field = |active: bool| {
        if active {
            Style::default().fg(Color::White).bg(Color::DarkGray).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray).bg(Color::Black)
        }
    };
    let flag = |on: bool| {
        if on {
            Style::default().fg(Color::Black).bg(Color::Yellow)
        } else {
            Style::default().fg(Color::DarkGray)
        }
    };
    let mut spans = Vec::new();
    match mode {
        Mode::Goto => {
            spans.push(Span::styled(" Aller à la ligne ", label));
            spans.push(Span::raw(" "));
            spans.push(Span::styled(format!("{}▏", tools.goto), field(true)));
            spans.push(Span::styled(
                "  ligne[:colonne] · Entrée · Échap",
                Style::default().fg(Color::DarkGray),
            ));
        }
        Mode::Find | Mode::Replace => {
            spans.push(Span::styled(" Chercher ", label));
            spans.push(Span::raw(" "));
            let on_find = tools.field == FieldSel::Find;
            spans.push(Span::styled(
                format!("{}{}", tools.pattern, if on_find { "▏" } else { "" }),
                field(on_find),
            ));
            if mode == Mode::Replace {
                spans.push(Span::raw("  "));
                spans.push(Span::styled(" Remplacer ", label));
                spans.push(Span::raw(" "));
                spans.push(Span::styled(
                    format!("{}{}", tools.replacement, if on_find { "" } else { "▏" }),
                    field(!on_find),
                ));
            }
            spans.push(Span::raw("  "));
            spans.push(Span::styled(".*", flag(tools.regex)));
            spans.push(Span::raw(" "));
            spans.push(Span::styled("Aa", flag(tools.case_sensitive)));
            if !tools.info.is_empty() {
                let style = if tools.info.starts_with("Regex") || tools.info.starts_with("aucune") {
                    Style::default().fg(Color::LightRed)
                } else {
                    Style::default().fg(Color::Green)
                };
                spans.push(Span::raw("  "));
                spans.push(Span::styled(tools.info.clone(), style));
            }
        }
    }
    f.render_widget(Clear, bar);
    f.render_widget(Paragraph::new(Line::from(spans)), bar);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(text: &str) -> TextArea<'static> {
        TextArea::from(text.split('\n').map(str::to_string).collect::<Vec<_>>())
    }

    fn k(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn typ(t: &mut EditorTools, e: &mut TextArea<'_>, s: &str) {
        for c in s.chars() {
            t.on_key(k(KeyCode::Char(c)), e);
        }
    }

    #[test]
    fn raccourcis() {
        assert_eq!(match_shortcut(ctrl('f')), Some(Shortcut::Find));
        assert_eq!(match_shortcut(ctrl('7')), Some(Shortcut::ToggleComment));
        assert_eq!(match_shortcut(ctrl('/')), Some(Shortcut::ToggleComment));
        assert_eq!(match_shortcut(k(KeyCode::Char('f'))), None);
        assert_eq!(match_shortcut(ctrl('z')), Some(Shortcut::Undo));
        assert_eq!(
            match_shortcut(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::ALT)),
            Some(Shortcut::Redo)
        );
    }

    #[test]
    fn recherche_incrementale_et_navigation() {
        let mut e = ed("select a from t;\nSELECT b from t2;\nselect 'été'");
        let mut t = EditorTools::default();
        t.open(Mode::Find, &e);
        typ(&mut t, &mut e, "select");
        assert_eq!(e.selection_range(), Some(((0, 0), (0, 6))));
        assert_eq!(t.info, "1/3");
        t.on_key(k(KeyCode::Enter), &mut e);
        assert_eq!(e.selection_range(), Some(((1, 0), (1, 6))));
        t.on_key(k(KeyCode::Enter), &mut e);
        t.on_key(k(KeyCode::Enter), &mut e);
        assert_eq!(e.selection_range(), Some(((0, 0), (0, 6))), "boucle");
        t.on_key(k(KeyCode::Up), &mut e);
        assert_eq!(e.selection_range(), Some(((2, 0), (2, 6))));
        // Casse respectée : 2 occurrences seulement.
        t.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::ALT), &mut e);
        assert!(t.info.ends_with("/2") || t.info == "2 occurrence(s)", "{}", t.info);
        // Colonnes en caractères (accents).
        t.on_key(ctrl('u'), &mut e);
        typ(&mut t, &mut e, "été");
        assert_eq!(e.selection_range(), Some(((2, 8), (2, 11))));
        assert_eq!(t.on_key(k(KeyCode::Esc), &mut e), ToolAction::Closed(None));
        assert!(!t.is_open());
    }

    #[test]
    fn regex_invalide_et_groupes() {
        let mut e = ed("id_1 = 10\nid_22 = 3");
        let mut t = EditorTools::default();
        t.open(Mode::Replace, &e);
        t.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::ALT), &mut e);
        typ(&mut t, &mut e, "(");
        assert!(t.info.starts_with("Regex invalide"), "{}", t.info);
        t.on_key(k(KeyCode::Backspace), &mut e);
        typ(&mut t, &mut e, r"id_(\d+)");
        t.on_key(k(KeyCode::Tab), &mut e);
        typ(&mut t, &mut e, "col$1");
        // Remplacer l'occurrence courante puis tout.
        t.on_key(k(KeyCode::Enter), &mut e);
        assert_eq!(e.lines()[0], "col1 = 10");
        assert_eq!(e.selection_range(), Some(((1, 0), (1, 5))));
        e.undo();
        e.undo();
        assert_eq!(e.lines()[0], "id_1 = 10");
        let msg = t.on_key(ctrl('a'), &mut e);
        assert_eq!(msg, ToolAction::Status("2 occurrence(s) remplacée(s) (Ctrl+Z annule).".into()));
        assert_eq!(e.lines(), ["col1 = 10", "col22 = 3"]);
        while e.undo() {}
        assert_eq!(e.lines(), ["id_1 = 10", "id_22 = 3"]);
    }

    #[test]
    fn remplacement_litteral() {
        let lines = vec!["a.b a.b".to_string(), "x".to_string()];
        let re = build_regex("a.b", false, true).unwrap();
        let (new, n) = replace_all_text(&lines, &re, "$0", false);
        assert_eq!((new[0].as_str(), n), ("$0 $0", 2));
        assert!(find_matches(&["axb".into()], &re).is_empty());
    }

    #[test]
    fn commentaires() {
        let lines: Vec<String> =
            ["  select 1", "", "    from t", "-- deja"].iter().map(|s| s.to_string()).collect();
        let (c, on) = toggle_comment_lines(&lines, 0, 2);
        assert!(on);
        assert_eq!(c, ["  -- select 1", "", "  --   from t", "-- deja"]);
        let (u, on) = toggle_comment_lines(&c, 0, 2);
        assert!(!on);
        assert_eq!(u[..3], lines[..3]);
        let (u, _) = toggle_comment_lines(&lines, 3, 3);
        assert_eq!(u[3], "deja");

        let mut e = ed("select 1\nfrom t");
        e.move_cursor(CursorMove::Jump(1, 2));
        assert_eq!(toggle_comment(&mut e), "Ligne commentée(s).");
        assert_eq!(e.lines(), ["select 1", "-- from t"]);
        assert_eq!(cur(&e), (1, 5));
        e.select_all();
        assert_eq!(toggle_comment(&mut e), "2 lignes commentée(s).");
        assert_eq!(e.lines(), ["-- select 1", "-- -- from t"]);
        e.undo();
        e.undo();
        assert_eq!(e.lines(), ["select 1", "-- from t"]);
    }

    #[test]
    fn aller_a_la_ligne() {
        assert_eq!(parse_goto("12"), Some((12, None)));
        assert_eq!(parse_goto("3:4"), Some((3, Some(4))));
        assert_eq!(parse_goto("0"), None);
        assert_eq!(parse_goto("x"), None);
        let mut e = ed("a\nbcdef\nc");
        let mut t = EditorTools::default();
        t.open(Mode::Goto, &e);
        typ(&mut t, &mut e, "2:4");
        assert_eq!(
            t.on_key(k(KeyCode::Enter), &mut e),
            ToolAction::Closed(Some("Ligne 2 / 3.".into()))
        );
        assert_eq!(cur(&e), (1, 3));
        t.open(Mode::Goto, &e);
        typ(&mut t, &mut e, "99");
        t.on_key(k(KeyCode::Enter), &mut e);
        assert_eq!(cur(&e), (2, 0), "borné à la dernière ligne");
    }
}
