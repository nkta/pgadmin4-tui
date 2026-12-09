//! Macros SQL de l'outil de requête (inspirées de pgAdmin4).
//!
//! Chaque macro est associée à un emplacement numéroté de `1` à `9` et stockée
//! dans `~/.config/pgadmin4-tui/macros.toml` (en respectant `XDG_CONFIG_HOME`).
//!
//! Raccourcis :
//! - `Alt+0` : ouvre la modale de gestion (liste, éditer nom/SQL, supprimer,
//!   exécuter, enregistrer).
//! - `Alt+M` puis `1`..`9` : exécute la macro N dans l'onglet courant (séquence
//!   préfixe fiable dans tous les terminaux ; `Alt+1`..`Alt+9` restant dédiés
//!   à la navigation directe entre onglets).
//! - `Ctrl+Alt+1`..`Ctrl+Alt+9` : exécution directe de la macro N dans les
//!   terminaux qui transmettent cette combinaison (comme pgAdmin4).
//!
//! Si le texte SQL d'une macro contient `$SELECTION$`, toutes ses occurrences
//! sont remplacées par la sélection courante de l'éditeur avant exécution.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Clear, List, ListItem, ListState, Paragraph, Wrap,
};
use ratatui_textarea::{CursorMove, TextArea};
use serde::{Deserialize, Serialize};

use crate::format::{self, FormatOptions};
use crate::highlight::{LexerState, draw_editor, token_style, tokenize_line};

/// Nombre total d'emplacements de macros (`1` à `9`).
pub const MACRO_SLOTS: usize = 9;

/// Marqueur remplacé par la sélection courante de l'éditeur (comme pgAdmin4).
pub const SELECTION_PLACEHOLDER: &str = "$SELECTION$";

/// Une macro SQL enregistrée sur un emplacement `1..=9`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroEntry {
    /// Emplacement numéroté de `1` à `9`.
    pub slot: u8,
    /// Nom court affiché dans la liste et la barre d'état.
    pub name: String,
    /// Texte SQL (peut contenir `$SELECTION$`).
    pub sql: String,
}

/// Structure sérialisée dans `macros.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct MacrosFile {
    #[serde(default)]
    macros: Vec<MacroEntry>,
}

/// Erreur lors de la résolution du texte SQL d'une macro avant exécution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacroExpandError {
    /// La macro utilise `$SELECTION$` mais aucune sélection n'est active.
    MissingSelection,
    /// Le texte SQL de la macro est vide.
    EmptySql,
}

impl std::fmt::Display for MacroExpandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingSelection => write!(
                f,
                "Cette macro utilise {SELECTION_PLACEHOLDER} : sélectionnez d'abord du texte dans l'éditeur"
            ),
            Self::EmptySql => write!(f, "La macro est vide"),
        }
    }
}

/// Résout le SQL d'une macro en remplaçant `$SELECTION$` par la sélection de l'éditeur.
pub fn expand_macro(sql: &str, selection: Option<&str>) -> std::result::Result<String, MacroExpandError> {
    if sql.trim().is_empty() {
        return Err(MacroExpandError::EmptySql);
    }
    if !sql.contains(SELECTION_PLACEHOLDER) {
        return Ok(sql.to_string());
    }
    let Some(sel) = selection else {
        return Err(MacroExpandError::MissingSelection);
    };
    if sel.is_empty() {
        return Err(MacroExpandError::MissingSelection);
    }
    Ok(sql.replace(SELECTION_PLACEHOLDER, sel))
}

/// Chemin par défaut du fichier `macros.toml` (`~/.config/pgadmin4-tui/macros.toml`).
pub fn macros_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pgadmin4-tui")
        .join("macros.toml")
}

/// Macros prédéfinies proposées au premier lancement (avant création de `macros.toml`).
pub fn default_slots() -> [Option<MacroEntry>; MACRO_SLOTS] {
    let mut slots: [Option<MacroEntry>; MACRO_SLOTS] = Default::default();
    let defaults = [
        MacroEntry {
            slot: 1,
            name: "Version PostgreSQL".to_string(),
            sql: "SELECT version();".to_string(),
        },
        MacroEntry {
            slot: 2,
            name: "Aperçu sélection (100)".to_string(),
            sql: "SELECT *\nFROM $SELECTION$\nLIMIT 100;".to_string(),
        },
        MacroEntry {
            slot: 3,
            name: "Comptage sélection".to_string(),
            sql: "SELECT COUNT(*)\nFROM $SELECTION$;".to_string(),
        },
        MacroEntry {
            slot: 4,
            name: "Sessions actives".to_string(),
            sql: "SELECT pid, usename, datname, state, query\nFROM pg_stat_activity\nWHERE state <> 'idle'\nORDER BY query_start DESC;".to_string(),
        },
        MacroEntry {
            slot: 5,
            name: "Taille des tables".to_string(),
            sql: "SELECT\n    schemaname,\n    tablename,\n    pg_size_pretty(pg_total_relation_size(format('%I.%I', schemaname, tablename))) AS taille\nFROM pg_tables\nWHERE schemaname NOT IN ('pg_catalog', 'information_schema')\nORDER BY pg_total_relation_size(format('%I.%I', schemaname, tablename)) DESC\nLIMIT 20;".to_string(),
        },
    ];
    for entry in defaults {
        let idx = (entry.slot - 1) as usize;
        slots[idx] = Some(entry);
    }
    slots
}

/// Charge les emplacements depuis `path`.
/// Si le fichier n'existe pas encore, renvoie `Ok(None)` pour laisser l'appelant
/// utiliser les macros par défaut.
pub fn load_slots_from(path: &Path) -> Result<Option<[Option<MacroEntry>; MACRO_SLOTS]>> {
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(path)
        .with_context(|| format!("Impossible de lire {}", path.display()))?;
    let parsed: MacrosFile = toml::from_str(&content)
        .with_context(|| format!("Syntaxe invalide dans {}", path.display()))?;

    let mut slots: [Option<MacroEntry>; MACRO_SLOTS] = Default::default();
    for entry in parsed.macros {
        if (1..=MACRO_SLOTS as u8).contains(&entry.slot) {
            let idx = (entry.slot - 1) as usize;
            slots[idx] = Some(entry);
        }
    }
    Ok(Some(slots))
}

/// Enregistre les emplacements non vides dans `path` (crée les dossiers parents si besoin).
pub fn save_slots_to(path: &Path, slots: &[Option<MacroEntry>; MACRO_SLOTS]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("Impossible de créer {}", parent.display()))?;
    }

    let file = MacrosFile {
        macros: slots.iter().flatten().cloned().collect(),
    };
    let body = toml::to_string_pretty(&file).context("Sérialisation TOML des macros")?;
    let header = "# Macros SQL de pgadmin4-tui (emplacements 1 à 9).\n\
                  # Utilisez $SELECTION$ pour insérer la sélection courante de l'éditeur.\n\n";
    fs::write(path, format!("{header}{body}"))
        .with_context(|| format!("Impossible d'écrire {}", path.display()))
}

/// Action remontée par [`MacroManager`] vers [`crate::app::App`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacroAction {
    /// Touche traitée en interne, aucune action côté `App`.
    None,
    /// Exécuter le SQL de la macro dans l'onglet courant.
    Execute {
        slot: u8,
        name: String,
        sql: String,
    },
    /// Afficher un message dans la barre d'état.
    Status(String),
}

/// Champ actif en mode édition dans la modale des macros.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditField {
    Name,
    Sql,
}

/// État d'édition d'une macro dans la modale.
struct EditState {
    slot: u8,
    focus: EditField,
    name: String,
    name_cursor: usize,
    sql_editor: TextArea<'static>,
}

impl EditState {
    fn new(slot: u8, existing: Option<&MacroEntry>) -> Self {
        let name = existing.map(|e| e.name.clone()).unwrap_or_default();
        let name_cursor = name.chars().count();
        let lines: Vec<String> = existing
            .map(|e| e.sql.split('\n').map(str::to_string).collect())
            .unwrap_or_else(|| vec![String::new()]);
        let mut sql_editor = TextArea::new(lines);
        sql_editor.move_cursor(CursorMove::Bottom);
        sql_editor.move_cursor(CursorMove::End);
        Self {
            slot,
            focus: EditField::Name,
            name,
            name_cursor,
            sql_editor,
        }
    }

    fn sql_text(&self) -> String {
        self.sql_editor.lines().join("\n")
    }
}

/// Gestionnaire des macros SQL, de la séquence préfixe `Alt+M` et de la modale `Alt+0`.
pub struct MacroManager {
    path: PathBuf,
    slots: [Option<MacroEntry>; MACRO_SLOTS],
    open: bool,
    selected: usize,
    edit: Option<EditState>,
    dirty: bool,
    prefix_active: bool,
    notice: Option<(String, bool)>,
}

impl MacroManager {
    /// Charge `macros.toml` depuis le dossier de configuration XDG, ou utilise
    /// les macros prédéfinies si le fichier n'existe pas encore.
    pub fn load_or_default() -> Self {
        Self::load_from_path(macros_path())
    }

    /// Charge les macros depuis un chemin explicite (utile pour les tests).
    pub fn load_from_path(path: PathBuf) -> Self {
        let (slots, notice) = match load_slots_from(&path) {
            Ok(Some(loaded)) => (loaded, None),
            Ok(None) => (default_slots(), None),
            Err(err) => (default_slots(), Some((err.to_string(), true))),
        };
        Self {
            path,
            slots,
            open: false,
            selected: 0,
            edit: None,
            dirty: false,
            prefix_active: false,
            notice,
        }
    }

    /// Vrai si la modale de gestion (`Alt+0`) est ouverte.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Vrai si le préfixe `Alt+M` attend le chiffre `1..9` (ou `0`).
    pub fn is_prefix_active(&self) -> bool {
        self.prefix_active
    }

    /// Accès en lecture à un emplacement `1..=9`.
    pub fn get(&self, slot: u8) -> Option<&MacroEntry> {
        if (1..=MACRO_SLOTS as u8).contains(&slot) {
            self.slots[(slot - 1) as usize].as_ref()
        } else {
            None
        }
    }

    /// Ouvre la modale de gestion des macros.
    pub fn open_modal(&mut self) {
        self.prefix_active = false;
        self.open = true;
        self.edit = None;
        self.notice = None;
    }

    /// Ferme la modale de gestion des macros.
    pub fn close_modal(&mut self) {
        self.open = false;
        self.edit = None;
    }

    /// Reconnaît les raccourcis globaux hors modale :
    /// - `Alt+0` : ouvre la modale de gestion
    /// - `Alt+M` : active le préfixe d'exécution (`1..9`)
    /// - `Ctrl+Alt+1..9` : exécute directement la macro `1..9`
    pub fn match_shortcut(&mut self, key: KeyEvent) -> Option<MacroAction> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        // `Alt+0` : modale de gestion des macros.
        if !ctrl && alt && !shift && key.code == KeyCode::Char('0') {
            self.open_modal();
            return Some(MacroAction::None);
        }

        // `Alt+M` : préfixe d'exécution rapide (puis 1..9, ou 0 pour gérer).
        if !ctrl && alt && !shift && matches!(key.code, KeyCode::Char('m' | 'M')) {
            self.prefix_active = true;
            return Some(MacroAction::Status(
                "Macro : appuyez sur 1..9 pour exécuter, 0 pour gérer, Échap pour annuler"
                    .to_string(),
            ));
        }

        // `Ctrl+Alt+1..9` : exécution directe (raccourci natif pgAdmin4).
        if ctrl
            && alt
            && let KeyCode::Char(c @ '1'..='9') = key.code
        {
            let slot = c as u8 - b'0';
            return Some(self.trigger_slot(slot));
        }

        None
    }

    /// Traite la touche qui suit le préfixe `Alt+M`.
    pub fn on_prefix_key(&mut self, key: KeyEvent) -> MacroAction {
        self.prefix_active = false;
        match key.code {
            KeyCode::Char(c @ '1'..='9') => {
                let slot = c as u8 - b'0';
                self.trigger_slot(slot)
            }
            KeyCode::Char('0' | 'm' | 'M') => {
                self.open_modal();
                MacroAction::None
            }
            KeyCode::Esc => MacroAction::Status("Exécution de macro annulée".to_string()),
            _ => MacroAction::Status(
                "Touche macro ignorée (utilisez 1..9 ou 0 pour ouvrir le gestionnaire)".to_string(),
            ),
        }
    }

    /// Prépare l'exécution de la macro à l'emplacement `slot` (`1..=9`).
    pub fn trigger_slot(&self, slot: u8) -> MacroAction {
        let Some(entry) = self.get(slot) else {
            return MacroAction::Status(format!(
                "Aucune macro définie sur l'emplacement {slot} (Alt+0 pour configurer)"
            ));
        };
        if entry.sql.trim().is_empty() {
            return MacroAction::Status(format!("La macro {slot} est vide"));
        }
        MacroAction::Execute {
            slot,
            name: entry.name.clone(),
            sql: entry.sql.clone(),
        }
    }

    /// Traite une touche lorsque la modale de gestion (`Alt+0`) est ouverte.
    pub fn on_key(&mut self, key: KeyEvent) -> MacroAction {
        if self.edit.is_some() {
            return self.on_edit_key(key);
        }
        self.on_list_key(key)
    }

    fn on_list_key(&mut self, key: KeyEvent) -> MacroAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        if ctrl && matches!(key.code, KeyCode::Char('s' | 'S')) {
            return self.save_to_disk();
        }

        if alt && key.code == KeyCode::Char('0') {
            self.close_modal();
            return MacroAction::None;
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.close_modal();
                MacroAction::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
                MacroAction::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected = (self.selected + 1).min(MACRO_SLOTS - 1);
                MacroAction::None
            }
            KeyCode::Home => {
                self.selected = 0;
                MacroAction::None
            }
            KeyCode::End => {
                self.selected = MACRO_SLOTS - 1;
                MacroAction::None
            }
            KeyCode::Char(c @ '1'..='9') => {
                self.selected = (c as u8 - b'1') as usize;
                MacroAction::None
            }
            KeyCode::Enter | KeyCode::Char('e') => {
                let slot = (self.selected + 1) as u8;
                let existing = self.slots[self.selected].as_ref();
                self.edit = Some(EditState::new(slot, existing));
                self.notice = None;
                MacroAction::None
            }
            KeyCode::F(5) | KeyCode::Char('x') => {
                let slot = (self.selected + 1) as u8;
                let act = self.trigger_slot(slot);
                if matches!(act, MacroAction::Execute { .. }) {
                    self.close_modal();
                } else if let MacroAction::Status(msg) = &act {
                    self.notice = Some((msg.clone(), true));
                }
                act
            }
            KeyCode::Delete | KeyCode::Char('d') => {
                let slot = (self.selected + 1) as u8;
                if self.slots[self.selected].take().is_some() {
                    self.dirty = true;
                    self.notice = Some((
                        format!("Macro {slot} supprimée (Ctrl+S pour enregistrer)"),
                        false,
                    ));
                } else {
                    self.notice = Some((format!("L'emplacement {slot} est déjà vide"), false));
                }
                MacroAction::None
            }
            _ => MacroAction::None,
        }
    }

    fn on_edit_key(&mut self, key: KeyEvent) -> MacroAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        // `Échap` : abandonne l'édition en cours et revient à la liste.
        if key.code == KeyCode::Esc {
            self.edit = None;
            self.notice = Some(("Édition annulée".to_string(), false));
            return MacroAction::None;
        }

        // `Ctrl+S` : valide les champs et enregistre immédiatement `macros.toml`.
        if ctrl && matches!(key.code, KeyCode::Char('s' | 'S')) {
            return self.commit_edit_and_save();
        }

        // `Tab` / `BackTab` : bascule entre le champ Nom et le champ SQL.
        if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
            if let Some(ed) = self.edit.as_mut() {
                ed.focus = match ed.focus {
                    EditField::Name => EditField::Sql,
                    EditField::Sql => EditField::Name,
                };
            }
            return MacroAction::None;
        }

        let Some(ed) = self.edit.as_mut() else {
            return MacroAction::None;
        };

        match ed.focus {
            EditField::Name => {
                // `Entrée` sur le champ nom passe directement à l'éditeur SQL.
                if key.code == KeyCode::Enter {
                    ed.focus = EditField::Sql;
                    return MacroAction::None;
                }
                edit_single_line(&mut ed.name, &mut ed.name_cursor, key);
                MacroAction::None
            }
            EditField::Sql => {
                // `Alt+F` formate aussi le SQL dans l'éditeur de macro !
                if format::is_format_shortcut(key) {
                    let res = format::format_editor(&mut ed.sql_editor, &FormatOptions::default());
                    if res.changed {
                        self.notice = Some(("SQL de la macro formaté".to_string(), false));
                    }
                    return MacroAction::None;
                }
                ed.sql_editor.input(key);
                MacroAction::None
            }
        }
    }

    fn commit_edit_and_save(&mut self) -> MacroAction {
        let Some(ed) = self.edit.as_ref() else {
            return MacroAction::None;
        };
        let slot = ed.slot;
        let sql = ed.sql_text();
        if sql.trim().is_empty() {
            self.notice = Some(("Le SQL de la macro ne peut pas être vide".to_string(), true));
            return MacroAction::None;
        }
        let name = if ed.name.trim().is_empty() {
            format!("Macro {slot}")
        } else {
            ed.name.trim().to_string()
        };

        self.slots[(slot - 1) as usize] = Some(MacroEntry { slot, name, sql });
        self.edit = None;
        self.dirty = true;
        self.save_to_disk()
    }

    fn save_to_disk(&mut self) -> MacroAction {
        match save_slots_to(&self.path, &self.slots) {
            Ok(()) => {
                self.dirty = false;
                let msg = format!("Macros enregistrées dans {}", self.path.display());
                self.notice = Some((msg.clone(), false));
                MacroAction::Status(msg)
            }
            Err(err) => {
                let msg = format!("Erreur d'enregistrement : {err}");
                self.notice = Some((msg.clone(), true));
                MacroAction::Status(msg)
            }
        }
    }
}

/// Édition simple d'un champ texte mono-ligne (UTF-8 sûr).
fn edit_single_line(buf: &mut String, cursor: &mut usize, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let len = buf.chars().count();
    *cursor = (*cursor).min(len);

    if ctrl && matches!(key.code, KeyCode::Char('u' | 'U')) {
        buf.clear();
        *cursor = 0;
        return;
    }

    match key.code {
        KeyCode::Left => *cursor = cursor.saturating_sub(1),
        KeyCode::Right => *cursor = (*cursor + 1).min(len),
        KeyCode::Home => *cursor = 0,
        KeyCode::End => *cursor = len,
        KeyCode::Backspace if *cursor > 0 => {
            let start = char_byte_index(buf, *cursor - 1);
            let end = char_byte_index(buf, *cursor);
            buf.replace_range(start..end, "");
            *cursor -= 1;
        }
        KeyCode::Delete if *cursor < len => {
            let start = char_byte_index(buf, *cursor);
            let end = char_byte_index(buf, *cursor + 1);
            buf.replace_range(start..end, "");
        }
        KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
            let idx = char_byte_index(buf, *cursor);
            buf.insert(idx, c);
            *cursor += 1;
        }
        _ => {}
    }
}

fn char_byte_index(s: &str, char_pos: usize) -> usize {
    s.char_indices()
        .nth(char_pos)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

// ---------------------------------------------------------------------------
// Rendu de la modale de gestion (`Alt+0`)
// ---------------------------------------------------------------------------

/// Dessine la modale de gestion des macros si elle est ouverte.
pub fn draw(f: &mut Frame, mgr: &mut MacroManager, area: Rect) {
    if !mgr.open {
        return;
    }

    let popup = centered_rect(82, 78, area);
    f.render_widget(Clear, popup);

    let title = if mgr.dirty {
        " Macros SQL (*) — Alt+0 "
    } else {
        " Macros SQL — Alt+0 "
    };

    let outer = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Cyan))
        .title(title);
    let inner = outer.inner(popup);
    f.render_widget(outer, popup);

    if mgr.edit.is_some() {
        draw_edit_mode(f, mgr, inner);
    } else {
        draw_list_mode(f, mgr, inner);
    }
}

fn draw_list_mode(f: &mut Frame, mgr: &MacroManager, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(8),
            Constraint::Length(1),
            Constraint::Length(2),
        ])
        .split(area);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
        .split(rows[0]);

    // Volet gauche : les 9 emplacements.
    let items: Vec<ListItem> = (0..MACRO_SLOTS)
        .map(|idx| {
            let slot = idx + 1;
            match &mgr.slots[idx] {
                Some(entry) => {
                    let has_sel = entry.sql.contains(SELECTION_PLACEHOLDER);
                    let mut spans = vec![
                        Span::styled(
                            format!(" {slot} "),
                            Style::default()
                                .fg(Color::Yellow)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(&entry.name),
                    ];
                    if has_sel {
                        spans.push(Span::styled(
                            " [$]",
                            Style::default().fg(Color::Magenta),
                        ));
                    }
                    ListItem::new(Line::from(spans))
                }
                None => ListItem::new(Line::from(vec![
                    Span::styled(format!(" {slot} "), Style::default().fg(Color::DarkGray)),
                    Span::styled("(vide)", Style::default().fg(Color::DarkGray)),
                ])),
            }
        })
        .collect();

    let list = List::new(items)
        .block(Block::bordered().title(" Emplacements 1..9 (Alt+M puis N) "))
        .highlight_style(
            Style::default()
                .bg(Color::Blue)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸");
    let mut state = ListState::default();
    state.select(Some(mgr.selected));
    f.render_stateful_widget(list, cols[0], &mut state);

    // Volet droit : aperçu SQL coloré de la macro sélectionnée.
    let preview_title = match &mgr.slots[mgr.selected] {
        Some(e) => format!(" Aperçu — {} ", e.name),
        None => format!(" Aperçu — Emplacement {} ", mgr.selected + 1),
    };
    let preview_lines: Vec<Line> = match &mgr.slots[mgr.selected] {
        Some(entry) => highlight_sql_preview(&entry.sql),
        None => vec![
            Line::from(Span::styled(
                "Aucune macro sur cet emplacement.",
                Style::default().fg(Color::DarkGray),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Appuyez sur Entrée (ou e) pour créer une macro.",
                Style::default().fg(Color::DarkGray),
            )),
            Line::from(Span::styled(
                "Astuce : $SELECTION$ sera remplacé par la sélection de l'éditeur.",
                Style::default().fg(Color::DarkGray),
            )),
        ],
    };
    let preview = Paragraph::new(preview_lines)
        .block(Block::bordered().title(preview_title))
        .wrap(Wrap { trim: false });
    f.render_widget(preview, cols[1]);

    // Ligne d'information / fichier.
    draw_notice_line(f, mgr, rows[1]);

    // Barre d'aide des raccourcis.
    let footer = Paragraph::new(Line::from(vec![
        Span::styled("Entrée/e", Style::default().fg(Color::Yellow)),
        Span::raw(" éditer  "),
        Span::styled("F5/x", Style::default().fg(Color::Yellow)),
        Span::raw(" exécuter  "),
        Span::styled("d/Suppr", Style::default().fg(Color::Yellow)),
        Span::raw(" supprimer  "),
        Span::styled("Ctrl+S", Style::default().fg(Color::Yellow)),
        Span::raw(" enregistrer  "),
        Span::styled("Échap", Style::default().fg(Color::Yellow)),
        Span::raw(" fermer"),
    ]))
    .wrap(Wrap { trim: true });
    f.render_widget(footer, rows[2]);
}

fn draw_edit_mode(f: &mut Frame, mgr: &mut MacroManager, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(1),
            Constraint::Length(2),
        ])
        .split(area);

    if let Some(ed) = mgr.edit.as_mut() {
        // Champ Nom.
        let name_focused = ed.focus == EditField::Name;
        let name_border = if name_focused {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        let name_block = Block::bordered()
            .border_style(name_border)
            .title(format!(" Nom — Emplacement {} ", ed.slot));
        let name_inner = name_block.inner(rows[0]);
        f.render_widget(Paragraph::new(ed.name.as_str()).block(name_block), rows[0]);

        if name_focused && name_inner.width > 0 {
            let cx = name_inner.x + (ed.name_cursor as u16).min(name_inner.width.saturating_sub(1));
            f.set_cursor_position((cx, name_inner.y));
        }

        // Champ SQL avec coloration syntaxique.
        let sql_focused = ed.focus == EditField::Sql;
        let sql_border = if sql_focused {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        let sql_block = Block::bordered()
            .border_style(sql_border)
            .title(" SQL (utilisez $SELECTION$ pour la sélection) ");
        if let Some((cx, cy)) = draw_editor(f, &mut ed.sql_editor, sql_block, rows[1], sql_focused) {
            f.set_cursor_position((cx, cy));
        }
    }

    draw_notice_line(f, mgr, rows[2]);

    let footer = Paragraph::new(Line::from(vec![
        Span::styled("Tab", Style::default().fg(Color::Yellow)),
        Span::raw(" changer de champ  "),
        Span::styled("Alt+F", Style::default().fg(Color::Yellow)),
        Span::raw(" formater SQL  "),
        Span::styled("Ctrl+S", Style::default().fg(Color::Yellow)),
        Span::raw(" valider et enregistrer  "),
        Span::styled("Échap", Style::default().fg(Color::Yellow)),
        Span::raw(" annuler"),
    ]))
    .wrap(Wrap { trim: true });
    f.render_widget(footer, rows[3]);
}

fn draw_notice_line(f: &mut Frame, mgr: &MacroManager, area: Rect) {
    let line = if let Some((msg, is_err)) = &mgr.notice {
        let color = if *is_err { Color::Red } else { Color::Green };
        Line::from(Span::styled(msg.as_str(), Style::default().fg(color)))
    } else {
        Line::from(Span::styled(
            format!("Fichier : {}", mgr.path.display()),
            Style::default().fg(Color::DarkGray),
        ))
    };
    f.render_widget(Paragraph::new(line), area);
}

fn highlight_sql_preview(sql: &str) -> Vec<Line<'static>> {
    let mut state = LexerState::Normal;
    sql.split('\n')
        .map(|raw| {
            let toks = tokenize_line(raw, &mut state);
            if toks.is_empty() {
                return Line::from("");
            }
            let spans: Vec<Span<'static>> = toks
                .into_iter()
                .map(|t| {
                    let text = raw[t.start..t.end].to_string();
                    let style = if text == SELECTION_PLACEHOLDER {
                        Style::default()
                            .fg(Color::Magenta)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        token_style(t.kind)
                    };
                    Span::styled(text, style)
                })
                .collect();
            Line::from(spans)
        })
        .collect()
}

fn centered_rect(pct_x: u16, pct_y: u16, r: Rect) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - pct_y) / 2),
            Constraint::Percentage(pct_y),
            Constraint::Percentage((100 - pct_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - pct_x) / 2),
            Constraint::Percentage(pct_x),
            Constraint::Percentage((100 - pct_x) / 2),
        ])
        .split(v[1])[1]
}

// ---------------------------------------------------------------------------
// Tests unitaires
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_path(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("pgadmin4_tui_macros_{label}_{nanos}.toml"))
    }

    #[test]
    fn expand_macro_without_placeholder_ignores_selection() {
        assert_eq!(
            expand_macro("SELECT version();", None).unwrap(),
            "SELECT version();"
        );
        assert_eq!(
            expand_macro("SELECT 1;", Some("ventes.clients")).unwrap(),
            "SELECT 1;"
        );
    }

    #[test]
    fn expand_macro_replaces_single_and_multiple_placeholders() {
        let sql = "SELECT COUNT(*) FROM $SELECTION$;";
        assert_eq!(
            expand_macro(sql, Some("ventes.commandes")).unwrap(),
            "SELECT COUNT(*) FROM ventes.commandes;"
        );

        let multi = "SELECT '$SELECTION$' AS tbl, COUNT(*) FROM $SELECTION$;";
        assert_eq!(
            expand_macro(multi, Some("ventes.clients")).unwrap(),
            "SELECT 'ventes.clients' AS tbl, COUNT(*) FROM ventes.clients;"
        );
    }

    #[test]
    fn expand_macro_does_not_recurse_when_selection_contains_placeholder() {
        let sql = "SELECT '$SELECTION$';";
        assert_eq!(
            expand_macro(sql, Some("$SELECTION$")).unwrap(),
            "SELECT '$SELECTION$';"
        );
    }

    #[test]
    fn expand_macro_multiline_selection() {
        let sql = "EXPLAIN (ANALYZE, BUFFERS)\n$SELECTION$";
        let sel = "SELECT id\nFROM ventes.clients\nWHERE actif = true;";
        assert_eq!(
            expand_macro(sql, Some(sel)).unwrap(),
            "EXPLAIN (ANALYZE, BUFFERS)\nSELECT id\nFROM ventes.clients\nWHERE actif = true;"
        );
    }

    #[test]
    fn expand_macro_errors_when_selection_missing_or_empty() {
        let sql = "SELECT * FROM $SELECTION$ LIMIT 10;";
        assert_eq!(
            expand_macro(sql, None),
            Err(MacroExpandError::MissingSelection)
        );
        assert_eq!(
            expand_macro(sql, Some("")),
            Err(MacroExpandError::MissingSelection)
        );
        assert_eq!(
            expand_macro("   \n\t ", Some("t")),
            Err(MacroExpandError::EmptySql)
        );
    }

    #[test]
    fn save_and_load_roundtrip_toml() {
        let path = unique_temp_path("roundtrip");
        let mut slots: [Option<MacroEntry>; MACRO_SLOTS] = Default::default();
        slots[0] = Some(MacroEntry {
            slot: 1,
            name: "Top 10".to_string(),
            sql: "SELECT * FROM $SELECTION$ LIMIT 10;".to_string(),
        });
        slots[8] = Some(MacroEntry {
            slot: 9,
            name: "Multi-ligne".to_string(),
            sql: "SELECT\n    1,\n    2;".to_string(),
        });

        save_slots_to(&path, &slots).unwrap();
        let loaded = load_slots_from(&path).unwrap().expect("fichier existant");
        assert_eq!(loaded[0], slots[0]);
        assert_eq!(loaded[1], None);
        assert_eq!(loaded[8], slots[8]);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn shortcuts_alt_0_alt_m_and_ctrl_alt_digits() {
        let path = unique_temp_path("shortcuts");
        let mut mgr = MacroManager::load_from_path(path);

        // Alt+0 ouvre la modale.
        let act = mgr.match_shortcut(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::ALT));
        assert_eq!(act, Some(MacroAction::None));
        assert!(mgr.is_open());
        mgr.close_modal();

        // Alt+M active le préfixe puis '1' exécute la macro 1.
        let act = mgr.match_shortcut(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT));
        assert!(matches!(act, Some(MacroAction::Status(_))));
        assert!(mgr.is_prefix_active());

        let exec = mgr.on_prefix_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
        assert!(!mgr.is_prefix_active());
        assert!(matches!(exec, MacroAction::Execute { slot: 1, .. }));

        // Ctrl+Alt+2 exécute directement la macro 2.
        let direct = mgr.match_shortcut(KeyEvent::new(
            KeyCode::Char('2'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert!(matches!(direct, Some(MacroAction::Execute { slot: 2, .. })));

        // Alt+1 seul ne doit PAS être capturé (réservé aux onglets).
        assert_eq!(
            mgr.match_shortcut(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT)),
            None
        );
    }

    #[test]
    fn modal_edit_delete_and_save_workflow() {
        let path = unique_temp_path("modal");
        let mut mgr = MacroManager::load_from_path(path.clone());
        mgr.open_modal();

        // Aller sur l'emplacement 6 (vide par défaut) et ouvrir l'édition.
        mgr.on_key(KeyEvent::new(KeyCode::Char('6'), KeyModifiers::NONE));
        mgr.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        // Saisir le nom "Test" puis Tab vers SQL.
        for c in "Test".chars() {
            mgr.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        mgr.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        for c in "SELECT $SELECTION$;".chars() {
            mgr.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }

        // Ctrl+S valide et écrit le fichier.
        mgr.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert_eq!(mgr.get(6).unwrap().name, "Test");
        assert_eq!(mgr.get(6).unwrap().sql, "SELECT $SELECTION$;");
        assert!(path.exists());

        // Suppression de l'emplacement 6 puis Ctrl+S.
        mgr.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert!(mgr.get(6).is_none());
        mgr.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));

        // Rechargement depuis le disque : l'emplacement 6 reste vide.
        let reloaded = MacroManager::load_from_path(path.clone());
        assert!(reloaded.get(6).is_none());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn app_integration_alt_f_and_macros_modal_draw() {
        use crate::app::{App, Focus};
        use crate::config::Config;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut app = App::new(Config { servers: vec![] }).unwrap();
        let path = unique_temp_path("app_ui");
        app.macros = MacroManager::load_from_path(path.clone());

        // Met du SQL non formaté dans l'éditeur et appuie sur Alt+F.
        app.tabs
            .active_mut()
            .set_editor_text("select id, nom from ventes.clients where actif = true;");
        app.focus = Focus::Editor;
        app.on_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT));
        assert_eq!(
            app.tabs.active().editor_sql(),
            "SELECT id, nom\nFROM ventes.clients\nWHERE actif = TRUE;"
        );

        // Ouvre la modale Alt+0 et dessine en mode Liste puis en mode Édition.
        app.on_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::ALT));
        assert!(app.macros.is_open());

        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        // Passe en mode édition (`Entrée`) et redessine sans paniquer.
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        terminal.draw(|f| crate::ui::draw(f, &mut app)).unwrap();

        // Échap sort de l'édition, second Échap ferme la modale.
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.macros.is_open());
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.macros.is_open());

        // Alt+M active le préfixe puis 2 déclenche la macro 2 ($SELECTION$ absent -> erreur claire).
        app.on_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT));
        assert!(app.macros.is_prefix_active());
        app.on_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
        assert!(!app.macros.is_prefix_active());
        assert!(app.status.contains("$SELECTION$"));

        let _ = fs::remove_file(&path);
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo)"]
    fn integration_postgres_format_and_macro_selection() {
        use crate::config::Server;
        use crate::db::Db;
        use crate::format::{FormatOptions, format_sql};
        use tokio::runtime::Runtime;

        let rt = Runtime::new().unwrap();
        rt.block_on(async {
            let srv = Server { group: None,
                name: "test".into(),
                host: "localhost".into(),
                port: crate::testenv::port(),
                user: "postgres".into(),
                password: Some("postgres".into()),
                dbname: "demo".into(),
                sslmode: Default::default(),
                sslrootcert: None,
                sslcert: None,
                sslkey: None,
                pg_bin_dir: None,
                color: None,
                read_only: false,
                ssh_host: None,
                ssh_port: 22,
                ssh_user: None,
                ssh_key: None,
                ssh_password: None,
                ssh_key_passphrase: None,
            };
            let db = Db::connect(&srv, "demo").await.expect("connexion PG demo");

            // 1) Vérifie qu'une requête complexe formatée (CTE, JOIN, CASE, commentaire,
            // chaîne et bloc dollar-quoté) s'exécute à l'identique sur PostgreSQL 17.
            let raw_sql = "/* test PG17 */ with t as (select schemaname, tablename from pg_tables where schemaname = 'ventes' and tablename <> 'inexistante') select t.schemaname, t.tablename, case when length(t.tablename) > 5 then 'long' else 'court' end as cat, $$intact  select$$ as tag from t order by t.tablename;";
            let formatted = format_sql(raw_sql, &FormatOptions::default());
            assert_eq!(format_sql(&formatted, &FormatOptions::default()), formatted);

            let res_raw = db.run(raw_sql).await.expect("exécution brute");
            let res_fmt = db.run(&formatted).await.expect("exécution formatée");
            assert_eq!(res_raw.columns, res_fmt.columns);
            assert_eq!(res_raw.rows, res_fmt.rows);
            assert!(!res_fmt.rows.is_empty(), "le schéma ventes doit contenir des tables");

            // 2) Vérifie la macro $SELECTION$ sur une vraie table du schéma ventes.
            let first_table = res_fmt.rows[0][1].as_deref().unwrap();
            let selection = format!("ventes.{first_table}");
            let macro_sql = expand_macro("SELECT COUNT(*) FROM $SELECTION$;", Some(&selection))
                .expect("expansion $SELECTION$");
            let count_res = db.run(&macro_sql).await.expect("exécution macro");
            assert_eq!(count_res.rows.len(), 1);
            let n: i64 = count_res.rows[0][0].as_deref().unwrap().parse().unwrap();
            assert!(n >= 0);
        });
    }
}
