//! Gestion des fichiers SQL dans l'éditeur (ouvrir, enregistrer, enregistrer sous).
//!
//! Inspiré des actions « Open file » / « Save file » du Query Tool de pgAdmin4 :
//! - `Ctrl+O` : ouvrir un fichier SQL dans l'onglet courant (invite de chemin avec complétion
//!   par `Tab`, répertoire courant par défaut ; confirmation `o`/`n` si l'éditeur contient des
//!   modifications non enregistrées).
//! - `Ctrl+S` dans l'éditeur : enregistrer directement dans le fichier associé à l'onglet (ou
//!   ouvrir l'invite de chemin si aucun fichier n'est encore associé, avec confirmation `o`/`n`
//!   avant tout écrasement d'un fichier existant).
//! - `Alt+S` dans l'éditeur : « Enregistrer sous » (invite de chemin avec confirmation avant
//!   écrasement).
//! - Suivi des modifications par onglet (`*` dans le titre de l'onglet et de l'éditeur),
//!   utilisé pour la confirmation à la fermeture d'un onglet (`Ctrl+W`) et à la sortie
//!   (`q` / `Ctrl+C`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, ListState, Paragraph};
use ratatui_textarea::{CursorMove, TextArea};

/// Nombre maximal de suggestions de complétion affichées simultanément dans l'invite.
const MAX_VISIBLE_CANDIDATES: usize = 8;

/// État du fichier SQL associé à un onglet d'éditeur.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TabFile {
    /// Chemin du fichier SQL associé à l'onglet (une fois ouvert ou enregistré).
    path: Option<PathBuf>,
    /// Contenu exact tel que chargé ou enregistré pour la dernière fois.
    saved_content: String,
}

impl TabFile {
    /// Chemin du fichier associé à l'onglet, le cas échéant.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Nom court du fichier (pour le titre de l'onglet).
    pub fn file_name(&self) -> Option<&str> {
        self.path.as_deref().and_then(|p| p.file_name()).and_then(|n| n.to_str())
    }

    /// Associe un chemin et mémorise le contenu enregistré comme référence propre.
    pub fn mark_saved(&mut self, path: PathBuf, content: String) {
        self.path = Some(path);
        self.saved_content = content;
    }

    /// Indique si le contenu courant de l'éditeur comporte des modifications non enregistrées.
    ///
    /// - Si un fichier est associé, toute différence par rapport au dernier contenu chargé ou
    ///   enregistré est considérée comme une modification.
    /// - Si aucun fichier n'est associé (nouvel onglet), un tampon vide ou composé uniquement
    ///   d'espaces n'est pas considéré comme modifié.
    pub fn is_modified(&self, current_sql: &str) -> bool {
        if self.path.is_some() {
            current_sql != self.saved_content
        } else {
            !current_sql.trim().is_empty() && current_sql != self.saved_content
        }
    }
}

/// Raccourci fichier intercepté dans l'éditeur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileShortcut {
    /// `Ctrl+O` : ouvrir un fichier SQL.
    Open,
    /// `Ctrl+S` : enregistrer le fichier courant.
    Save,
    /// `Alt+S` : enregistrer sous un nouveau chemin.
    SaveAs,
}

/// Reconnaît `Ctrl+O` (utilisable hors modale depuis n'importe quelle zone).
pub fn is_open_shortcut(key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    ctrl && !alt && matches!(key.code, KeyCode::Char('o' | 'O'))
}

/// Reconnaît les raccourcis fichier dans l'éditeur (`Ctrl+O`, `Ctrl+S`, `Alt+S`).
pub fn match_editor_shortcut(key: KeyEvent) -> Option<FileShortcut> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match (ctrl, alt, key.code) {
        (true, false, KeyCode::Char('o' | 'O')) => Some(FileShortcut::Open),
        (true, false, KeyCode::Char('s' | 'S')) => Some(FileShortcut::Save),
        (false, true, KeyCode::Char('s' | 'S')) => Some(FileShortcut::SaveAs),
        _ => None,
    }
}

/// Segment ajouté au titre du bloc éditeur pour afficher le nom du fichier et `*`.
pub fn editor_file_label(file: &TabFile, modified: bool) -> String {
    match (file.file_name(), modified) {
        (Some(name), true) => format!(" · {name}*"),
        (Some(name), false) => format!(" · {name}"),
        (None, true) => " *".into(),
        (None, false) => String::new(),
    }
}

// ---------- Complétion et résolution de chemins ----------

/// Candidat proposé lors de la complétion d'un chemin par `Tab`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionCandidate {
    /// Nom court affiché dans la liste (avec `/` final pour les dossiers).
    pub name: String,
    /// Chemin complet à recopier dans le champ de saisie.
    pub full_input: String,
    /// Vrai si le candidat est un dossier.
    pub is_dir: bool,
    /// Vrai si le candidat est un fichier `.sql` (insensible à la casse).
    pub is_sql: bool,
}

/// Résultat d'une complétion de chemin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionOutcome {
    /// Nouveau texte pour le champ de saisie si un préfixe commun ou une correspondance unique
    /// prolonge la saisie actuelle.
    pub updated_input: Option<String>,
    /// Candidats triés (dossiers, puis fichiers `.sql`, puis autres fichiers).
    pub candidates: Vec<CompletionCandidate>,
}

/// Calcule la complétion de chemin à partir de `input` et du répertoire de base `base_dir`.
pub fn complete_path(input: &str, base_dir: &Path) -> CompletionOutcome {
    let input = restart_from_last_root(input);
    if input == "~" {
        if dirs::home_dir().is_some() {
            return CompletionOutcome {
                updated_input: Some("~/".into()),
                candidates: Vec::new(),
            };
        }
        return CompletionOutcome {
            updated_input: None,
            candidates: Vec::new(),
        };
    }

    let (display_dir, prefix, search_dir) = split_for_completion(input, base_dir);
    let Ok(search_dir) = search_dir else {
        return CompletionOutcome {
            updated_input: None,
            candidates: Vec::new(),
        };
    };

    let Ok(entries) = fs::read_dir(&search_dir) else {
        return CompletionOutcome {
            updated_input: None,
            candidates: Vec::new(),
        };
    };

    let show_hidden = prefix.starts_with('.');
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let os_name = entry.file_name();
        let Some(name) = os_name.to_str() else {
            continue;
        };
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        if !name.starts_with(prefix) {
            continue;
        }
        let is_dir = entry.path().is_dir();
        let shown = if is_dir {
            format!("{name}/")
        } else {
            name.to_string()
        };
        let is_sql = !is_dir
            && Path::new(name)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("sql"));
        let full_input = format!("{display_dir}{shown}");
        candidates.push(CompletionCandidate {
            name: shown,
            full_input,
            is_dir,
            is_sql,
        });
    }

    // Trie : dossiers d'abord, puis fichiers .sql, puis autres fichiers (ordre alphabétique).
    candidates.sort_by(|a, b| {
        (!a.is_dir)
            .cmp(&(!b.is_dir))
            .then_with(|| (!a.is_sql).cmp(&(!b.is_sql)))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });

    let updated_input = match candidates.len() {
        0 => None,
        1 => Some(candidates[0].full_input.clone()),
        _ => {
            let names: Vec<&str> = candidates.iter().map(|c| c.name.as_str()).collect();
            let lcp = longest_common_prefix(&names);
            if lcp.len() > prefix.len() {
                Some(format!("{display_dir}{lcp}"))
            } else {
                None
            }
        }
    };

    CompletionOutcome {
        updated_input,
        candidates,
    }
}

fn split_for_completion<'a>(
    input: &'a str,
    base_dir: &Path,
) -> (&'a str, &'a str, Result<PathBuf>) {
    if let Some(last_sep) = input.rfind(std::path::is_separator) {
        let display_dir = &input[..=last_sep];
        let prefix = &input[last_sep + 1..];
        let search_dir = resolve_dir_prefix(display_dir, base_dir);
        (display_dir, prefix, search_dir)
    } else {
        ("", input, Ok(base_dir.to_path_buf()))
    }
}

fn resolve_dir_prefix(dir_prefix: &str, base_dir: &Path) -> Result<PathBuf> {
    if dir_prefix == "~/" {
        return dirs::home_dir()
            .ok_or_else(|| anyhow!("Impossible de déterminer le dossier personnel (~)."));
    }
    if let Some(rest) = dir_prefix.strip_prefix("~/") {
        let home = dirs::home_dir()
            .ok_or_else(|| anyhow!("Impossible de déterminer le dossier personnel (~)."))?;
        return Ok(home.join(rest));
    }
    let path = Path::new(dir_prefix);
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(base_dir.join(path))
    }
}

/// Plus long préfixe commun (en caractères Unicode) d'une tranche de chaînes.
fn longest_common_prefix(items: &[&str]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut prefix: Vec<char> = first.chars().collect();
    for item in &items[1..] {
        let mut common = 0usize;
        for (a, b) in prefix.iter().zip(item.chars()) {
            if *a == b {
                common += 1;
            } else {
                break;
            }
        }
        prefix.truncate(common);
        if prefix.is_empty() {
            break;
        }
    }
    prefix.into_iter().collect()
}

/// Comme le minibuffer d'Emacs : si l'utilisateur tape un chemin absolu (`/…`) ou
/// `~/…` à la suite du dossier pré-rempli, on repart de ce chemin.
/// Ex. `/home/u/projet//tmp/x.sql` → `/tmp/x.sql`, `/home/u/projet/~/a.sql` → `~/a.sql`.
pub fn restart_from_last_root(input: &str) -> &str {
    let mut start = 0;
    for (i, _) in input.match_indices("//") {
        start = start.max(i + 1);
    }
    for (i, _) in input.match_indices("/~/") {
        start = start.max(i + 1);
    }
    &input[start..]
}

/// Résout un chemin saisi par l'utilisateur (`~`, relatif à `base_dir`, ou absolu).
pub fn resolve_path(raw: &str, base_dir: &Path) -> Result<PathBuf> {
    let trimmed = restart_from_last_root(raw.trim());
    if trimmed.is_empty() {
        return Err(anyhow!("Le chemin de fichier est vide."));
    }
    if trimmed == "~" {
        return dirs::home_dir()
            .ok_or_else(|| anyhow!("Impossible de déterminer le dossier personnel (~)."));
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        let home = dirs::home_dir()
            .ok_or_else(|| anyhow!("Impossible de déterminer le dossier personnel (~)."))?;
        return Ok(home.join(rest));
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(base_dir.join(path))
    }
}

/// Formate un répertoire par défaut avec séparateur final pour pré-remplir l'invite.
pub fn default_dir_input(dir: &Path) -> String {
    let mut s = dir.display().to_string();
    if !s.ends_with(std::path::MAIN_SEPARATOR) {
        s.push(std::path::MAIN_SEPARATOR);
    }
    s
}

/// Normalise les fins de ligne (`\r\n` et `\r` → `\n`) et retire un éventuel BOM UTF-8.
pub fn normalize_line_endings(s: &str) -> String {
    let without_bom = s.strip_prefix('\u{feff}').unwrap_or(s);
    if without_bom.contains('\r') {
        without_bom.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        without_bom.to_string()
    }
}

/// Lit un fichier SQL en UTF-8 et normalise ses fins de ligne.
pub fn read_sql_file(path: &Path) -> Result<String> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("impossible de lire « {} »", path.display()))?;
    Ok(normalize_line_endings(&raw))
}

/// Écrit le contenu SQL dans le fichier cible.
pub fn write_sql_file(path: &Path, content: &str) -> Result<()> {
    fs::write(path, content.as_bytes())
        .with_context(|| format!("impossible d'écrire dans « {} »", path.display()))
}

// ---------- Modales et machine à états ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptKind {
    Open,
    Save,
    SaveAs,
}

struct PathPrompt {
    kind: PromptKind,
    input: TextArea<'static>,
    base_dir: PathBuf,
    candidates: Vec<CompletionCandidate>,
    selected_candidate: Option<usize>,
    error: Option<String>,
}

#[derive(Default)]
enum FileMode {
    #[default]
    Idle,
    /// Confirmation o/n avant d'ouvrir un fichier dans un onglet modifié.
    ConfirmDiscardBeforeOpen {
        tab_title: String,
        base_dir: PathBuf,
    },
    /// Invite de chemin avec complétion Tab.
    Prompt(Box<PathPrompt>),
    /// Confirmation o/n avant d'écraser un fichier existant.
    ConfirmOverwrite {
        display_path: String,
        resolved_path: PathBuf,
    },
    /// Confirmation o/n avant de quitter alors que des onglets sont modifiés.
    ConfirmQuit {
        modified_tabs: Vec<String>,
    },
}

/// Action renvoyée par [`FilePanel`] à l'application principale.
#[derive(Debug, PartialEq, Eq)]
pub enum FileAction {
    /// Touche consommée, aucun changement externe.
    Consumed,
    /// Nouveau message à afficher dans la barre d'état.
    Status(String),
    /// Un fichier SQL a été lu et doit être chargé dans l'onglet courant.
    Opened {
        path: PathBuf,
        content: String,
        status: String,
    },
    /// Le tampon courant a été enregistré dans ce fichier.
    Saved {
        path: PathBuf,
        content: String,
        status: String,
    },
    /// L'utilisateur a confirmé la sortie malgré des modifications non enregistrées.
    Quit,
}

/// Gestionnaire des boîtes de dialogue fichier (ouvrir, enregistrer, écrasement, sortie).
#[derive(Default)]
pub struct FilePanel {
    mode: FileMode,
}

impl FilePanel {
    /// Vrai si une invite ou confirmation fichier/sortie est actuellement affichée.
    pub fn is_open(&self) -> bool {
        !matches!(self.mode, FileMode::Idle)
    }

    /// Vrai si la confirmation de sortie est ouverte.
    pub fn is_confirming_quit(&self) -> bool {
        matches!(self.mode, FileMode::ConfirmQuit { .. })
    }

    /// Démarre l'ouverture d'un fichier SQL (`Ctrl+O`) dans le répertoire courant.
    pub fn start_open(&mut self, tab_title: String, is_modified: bool) -> String {
        self.start_open_in_dir(tab_title, is_modified, current_dir_or_dot())
    }

    /// Démarre l'ouverture d'un fichier SQL avec un répertoire par défaut explicite.
    pub fn start_open_in_dir(
        &mut self,
        tab_title: String,
        is_modified: bool,
        base_dir: PathBuf,
    ) -> String {
        if is_modified {
            let msg = format!(
                "Modifications non enregistrées dans « {tab_title} ». Ouvrir un fichier quand même ? (o/n)"
            );
            self.mode = FileMode::ConfirmDiscardBeforeOpen { tab_title, base_dir };
            return msg;
        }
        let initial = default_dir_input(&base_dir);
        self.open_prompt(PromptKind::Open, initial, base_dir)
    }

    /// Démarre l'enregistrement (`Ctrl+S`).
    ///
    /// Si l'onglet est déjà associé à un fichier, écrit directement sans confirmation.
    /// Sinon, ouvre l'invite de chemin dans le répertoire courant.
    pub fn start_save(&mut self, tab_file: &TabFile, content: &str) -> FileAction {
        self.start_save_in_dir(tab_file, content, current_dir_or_dot())
    }

    /// Variante de [`Self::start_save`] avec un répertoire par défaut explicite.
    pub fn start_save_in_dir(
        &mut self,
        tab_file: &TabFile,
        content: &str,
        base_dir: PathBuf,
    ) -> FileAction {
        if let Some(existing) = tab_file.path() {
            return match write_sql_file(existing, content) {
                Ok(()) => FileAction::Saved {
                    path: existing.to_path_buf(),
                    content: content.to_string(),
                    status: format_saved_status(existing, content),
                },
                Err(e) => FileAction::Status(format!("Erreur d'enregistrement : {e:#}")),
            };
        }
        let initial = default_dir_input(&base_dir);
        let msg = self.open_prompt(PromptKind::Save, initial, base_dir);
        FileAction::Status(msg)
    }

    /// Démarre « Enregistrer sous » (`Alt+S`) dans le répertoire courant (ou sur le chemin actuel).
    pub fn start_save_as(&mut self, tab_file: &TabFile) -> String {
        self.start_save_as_in_dir(tab_file, current_dir_or_dot())
    }

    /// Variante de [`Self::start_save_as`] avec un répertoire par défaut explicite.
    pub fn start_save_as_in_dir(&mut self, tab_file: &TabFile, base_dir: PathBuf) -> String {
        let initial = match tab_file.path() {
            Some(existing) => existing.display().to_string(),
            None => default_dir_input(&base_dir),
        };
        self.open_prompt(PromptKind::SaveAs, initial, base_dir)
    }

    /// Ouvre la confirmation de sortie lorsque des onglets ont des modifications non enregistrées.
    pub fn open_quit_confirm(&mut self, modified_tabs: Vec<String>) -> String {
        let msg = format_quit_status(&modified_tabs);
        self.mode = FileMode::ConfirmQuit { modified_tabs };
        msg
    }

    fn open_prompt(&mut self, kind: PromptKind, initial: String, base_dir: PathBuf) -> String {
        self.mode = FileMode::Prompt(Box::new(PathPrompt {
            kind,
            input: new_single_line_textarea(&initial),
            base_dir,
            candidates: Vec::new(),
            selected_candidate: None,
            error: None,
        }));
        match kind {
            PromptKind::Open => {
                "Ouvrir un fichier SQL · Tab : compléter · Entrée : ouvrir · Échap : annuler".into()
            }
            PromptKind::Save => {
                "Enregistrer le fichier SQL · Tab : compléter · Entrée : enregistrer · Échap : annuler"
                    .into()
            }
            PromptKind::SaveAs => {
                "Enregistrer sous · Tab : compléter · Entrée : enregistrer · Échap : annuler".into()
            }
        }
    }

    /// Traite une touche lorsque la modale fichier/sortie est ouverte.
    pub fn on_key(&mut self, key: KeyEvent, current_sql: &str) -> FileAction {
        match std::mem::take(&mut self.mode) {
            FileMode::Idle => FileAction::Consumed,
            FileMode::ConfirmDiscardBeforeOpen { tab_title, base_dir } => match key.code {
                KeyCode::Char('o' | 'O') => {
                    let initial = default_dir_input(&base_dir);
                    let msg = self.open_prompt(PromptKind::Open, initial, base_dir);
                    FileAction::Status(msg)
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                    FileAction::Status("Ouverture annulée.".into())
                }
                _ => {
                    self.mode = FileMode::ConfirmDiscardBeforeOpen { tab_title, base_dir };
                    FileAction::Consumed
                }
            },
            FileMode::ConfirmQuit { modified_tabs } => match key.code {
                KeyCode::Char('o' | 'O') => FileAction::Quit,
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                    FileAction::Status("Sortie annulée.".into())
                }
                _ => {
                    self.mode = FileMode::ConfirmQuit { modified_tabs };
                    FileAction::Consumed
                }
            },
            FileMode::ConfirmOverwrite {
                display_path,
                resolved_path,
            } => match key.code {
                KeyCode::Char('o' | 'O') => match write_sql_file(&resolved_path, current_sql) {
                    Ok(()) => {
                        let status = format_saved_status(&resolved_path, current_sql);
                        FileAction::Saved {
                            path: resolved_path,
                            content: current_sql.to_string(),
                            status,
                        }
                    }
                    Err(e) => FileAction::Status(format!("Erreur d'enregistrement : {e:#}")),
                },
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                    FileAction::Status("Enregistrement annulé.".into())
                }
                _ => {
                    self.mode = FileMode::ConfirmOverwrite {
                        display_path,
                        resolved_path,
                    };
                    FileAction::Consumed
                }
            },
            FileMode::Prompt(mut prompt) => {
                if key.code == KeyCode::Esc {
                    let msg = match prompt.kind {
                        PromptKind::Open => "Ouverture annulée.",
                        PromptKind::Save | PromptKind::SaveAs => "Enregistrement annulé.",
                    };
                    return FileAction::Status(msg.into());
                }

                if key.code == KeyCode::Char('u') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    prompt.input = new_single_line_textarea("");
                    prompt.candidates.clear();
                    prompt.selected_candidate = None;
                    prompt.error = None;
                    self.mode = FileMode::Prompt(prompt);
                    return FileAction::Consumed;
                }

                if (key.code == KeyCode::Tab
                    && !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT))
                    || key.code == KeyCode::BackTab
                {
                    let backward = key.code == KeyCode::BackTab
                        || key.modifiers.contains(KeyModifiers::SHIFT);
                    handle_tab_completion(&mut prompt, backward);
                    self.mode = FileMode::Prompt(prompt);
                    return FileAction::Consumed;
                }

                if matches!(key.code, KeyCode::Down | KeyCode::Up) {
                    if !prompt.candidates.is_empty() {
                        step_candidate(&mut prompt, key.code == KeyCode::Up);
                    }
                    self.mode = FileMode::Prompt(prompt);
                    return FileAction::Consumed;
                }

                if key.code == KeyCode::Enter {
                    return self.submit_prompt(prompt, current_sql);
                }

                // Empêche les sauts de ligne et raccourcis parasites dans l'invite mono-ligne.
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(
                        key.code,
                        KeyCode::Char('j' | 'J' | 'm' | 'M' | 's' | 'S' | 'o' | 'O')
                    )
                {
                    self.mode = FileMode::Prompt(prompt);
                    return FileAction::Consumed;
                }

                prompt.error = None;
                prompt.candidates.clear();
                prompt.selected_candidate = None;
                prompt.input.input(key);
                self.mode = FileMode::Prompt(prompt);
                FileAction::Consumed
            }
        }
    }

    fn submit_prompt(&mut self, mut prompt: Box<PathPrompt>, current_sql: &str) -> FileAction {
        let raw = prompt.input.lines().join("");
        let display_path = raw.trim().to_string();
        let resolved_path = match resolve_path(&display_path, &prompt.base_dir) {
            Ok(p) => p,
            Err(e) => {
                prompt.error = Some(format!("{e:#}"));
                self.mode = FileMode::Prompt(prompt);
                return FileAction::Consumed;
            }
        };

        match prompt.kind {
            PromptKind::Open => {
                if resolved_path.is_dir() {
                    prompt.candidates.clear();
                    prompt.selected_candidate = None;
                    prompt.error = Some(format!(
                        "« {display_path} » est un dossier (utilise Tab pour explorer)."
                    ));
                    self.mode = FileMode::Prompt(prompt);
                    return FileAction::Consumed;
                }
                match read_sql_file(&resolved_path) {
                    Ok(content) => {
                        let status = format_opened_status(&resolved_path, &content);
                        FileAction::Opened {
                            path: resolved_path,
                            content,
                            status,
                        }
                    }
                    Err(e) => {
                        prompt.error = Some(format!("{e:#}"));
                        self.mode = FileMode::Prompt(prompt);
                        FileAction::Consumed
                    }
                }
            }
            PromptKind::Save | PromptKind::SaveAs => {
                if resolved_path.is_dir() {
                    prompt.error = Some(format!(
                        "« {display_path} » est un dossier : indique un nom de fichier."
                    ));
                    self.mode = FileMode::Prompt(prompt);
                    return FileAction::Consumed;
                }
                if resolved_path.exists() {
                    let msg = format!(
                        "Le fichier « {display_path} » existe déjà. Écraser ? (o/n)"
                    );
                    self.mode = FileMode::ConfirmOverwrite {
                        display_path,
                        resolved_path,
                    };
                    return FileAction::Status(msg);
                }
                match write_sql_file(&resolved_path, current_sql) {
                    Ok(()) => {
                        let status = format_saved_status(&resolved_path, current_sql);
                        FileAction::Saved {
                            path: resolved_path,
                            content: current_sql.to_string(),
                            status,
                        }
                    }
                    Err(e) => {
                        prompt.error = Some(format!("{e:#}"));
                        self.mode = FileMode::Prompt(prompt);
                        FileAction::Consumed
                    }
                }
            }
        }
    }

    // ---------- Rendu ----------

    /// Dessine la fenêtre modale active (invite de chemin ou confirmation) au-dessus de l'UI.
    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        match &mut self.mode {
            FileMode::Idle => {}
            FileMode::Prompt(prompt) => draw_prompt(f, prompt, area),
            FileMode::ConfirmDiscardBeforeOpen { tab_title, .. } => draw_confirm(
                f,
                area,
                " Modifications non enregistrées ",
                format!(
                    "L'onglet « {tab_title} » contient des modifications non enregistrées. Ouvrir quand même ?"
                ),
                "o : ignorer les modifications et ouvrir · n / Échap : annuler",
            ),
            FileMode::ConfirmOverwrite { display_path, .. } => draw_confirm(
                f,
                area,
                " Confirmer l'écrasement ",
                format!("Le fichier « {display_path} » existe déjà. Écraser ?"),
                "o : écraser · n / Échap : annuler",
            ),
            FileMode::ConfirmQuit { modified_tabs } => draw_confirm(
                f,
                area,
                " Quitter sans enregistrer ? ",
                format_quit_question(modified_tabs),
                "o : quitter sans enregistrer · n / Échap : annuler",
            ),
        }
    }
}

fn handle_tab_completion(prompt: &mut PathPrompt, backward: bool) {
    if !prompt.candidates.is_empty() {
        step_candidate(prompt, backward);
        return;
    }
    let current = prompt.input.lines().join("");
    let outcome = complete_path(&current, &prompt.base_dir);
    if outcome.candidates.is_empty() {
        if let Some(updated) = outcome.updated_input {
            prompt.input = new_single_line_textarea(&updated);
            prompt.error = None;
        } else {
            prompt.error = Some("Aucune correspondance pour ce chemin.".into());
        }
        return;
    }
    prompt.error = None;
    if outcome.candidates.len() == 1 {
        if let Some(updated) = outcome.updated_input {
            prompt.input = new_single_line_textarea(&updated);
        }
        prompt.candidates.clear();
        prompt.selected_candidate = None;
    } else {
        if let Some(updated) = outcome.updated_input {
            prompt.input = new_single_line_textarea(&updated);
        }
        prompt.candidates = outcome.candidates;
        prompt.selected_candidate = None;
    }
}

fn step_candidate(prompt: &mut PathPrompt, backward: bool) {
    let len = prompt.candidates.len();
    if len == 0 {
        return;
    }
    let next = match (prompt.selected_candidate, backward) {
        (None, false) => 0,
        (None, true) => len - 1,
        (Some(i), false) => (i + 1) % len,
        (Some(0), true) => len - 1,
        (Some(i), true) => i - 1,
    };
    prompt.selected_candidate = Some(next);
    prompt.input = new_single_line_textarea(&prompt.candidates[next].full_input);
    prompt.error = None;
}

fn draw_prompt(f: &mut Frame, prompt: &mut PathPrompt, area: Rect) {
    let cand_rows = prompt.candidates.len().min(MAX_VISIBLE_CANDIDATES) as u16;
    let err_rows = u16::from(prompt.error.is_some());
    let height = 4 + err_rows + cand_rows;
    let popup = centered_rect(area, 78, height);
    if popup.width < 8 || popup.height < 3 {
        return;
    }
    f.render_widget(Clear, popup);

    let title = match prompt.kind {
        PromptKind::Open => " Ouvrir un fichier SQL ",
        PromptKind::Save => " Enregistrer le fichier SQL ",
        PromptKind::SaveAs => " Enregistrer le fichier SQL sous ",
    };
    let border_color = if prompt.error.is_some() {
        Color::Yellow
    } else {
        Color::Cyan
    };
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(border_color))
        .title(title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    prompt.input.set_placeholder_text("chemin/vers/requete.sql");
    prompt.input.set_cursor_line_style(Style::default());
    prompt.input.set_cursor_style(Style::default().reversed());

    let mut constraints = vec![Constraint::Length(1)];
    if prompt.error.is_some() {
        constraints.push(Constraint::Length(1));
    }
    if cand_rows > 0 {
        constraints.push(Constraint::Length(cand_rows));
    }
    constraints.push(Constraint::Min(1));

    let chunks = Layout::vertical(constraints).split(inner);
    let mut idx = 0usize;

    f.render_widget(&prompt.input, chunks[idx]);
    idx += 1;

    if let Some(err) = &prompt.error
        && idx < chunks.len()
    {
        f.render_widget(
            Paragraph::new(err.as_str()).style(Style::default().fg(Color::Yellow)),
            chunks[idx],
        );
        idx += 1;
    }

    if cand_rows > 0 && idx < chunks.len() {
        let items: Vec<ListItem> = prompt
            .candidates
            .iter()
            .map(|c| {
                let (prefix, color) = if c.is_dir {
                    ("▸ ", Color::Cyan)
                } else if c.is_sql {
                    ("  ", Color::Green)
                } else {
                    ("  ", Color::Gray)
                };
                ListItem::new(Line::from(vec![
                    Span::styled(prefix, Style::default().fg(color)),
                    Span::styled(c.name.clone(), Style::default().fg(color)),
                ]))
            })
            .collect();
        let list = List::new(items)
            .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
        let mut state = ListState::default().with_selected(prompt.selected_candidate);
        f.render_stateful_widget(list, chunks[idx], &mut state);
        idx += 1;
    }

    if idx < chunks.len() {
        let action_label = match prompt.kind {
            PromptKind::Open => "ouvrir",
            PromptKind::Save | PromptKind::SaveAs => "enregistrer",
        };
        let extra = if !prompt.candidates.is_empty() {
            format!(" · {} choix", prompt.candidates.len())
        } else {
            String::new()
        };
        let hint = format!(
            "Tab : compléter · Entrée : {action_label} · Ctrl+U : vider · Échap : annuler{extra}"
        );
        f.render_widget(
            Paragraph::new(hint).style(Style::default().fg(Color::DarkGray)),
            chunks[idx],
        );
    }
}

fn draw_confirm(f: &mut Frame, area: Rect, title: &str, question: String, hint: &str) {
    let popup = centered_rect(area, 74, 5);
    if popup.width < 8 || popup.height < 3 {
        return;
    }
    f.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Yellow))
        .title(title);
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let lines = vec![
        Line::from(question),
        Line::from(Span::styled(hint, Style::default().fg(Color::DarkGray))),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

fn current_dir_or_dot() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn new_single_line_textarea(initial: &str) -> TextArea<'static> {
    let mut ta = TextArea::from([initial.to_string()]);
    ta.move_cursor(CursorMove::End);
    ta
}

fn centered_rect(area: Rect, max_width: u16, height: u16) -> Rect {
    let w = area.width.min(max_width);
    let h = area.height.min(height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn line_count_label(content: &str) -> String {
    let lines = if content.is_empty() {
        0
    } else {
        content.lines().count()
    };
    if lines <= 1 {
        format!("{lines} ligne")
    } else {
        format!("{lines} lignes")
    }
}

fn format_opened_status(path: &Path, content: &str) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string());
    format!("Fichier ouvert : {name} ({})", line_count_label(content))
}

fn format_saved_status(path: &Path, content: &str) -> String {
    format!(
        "Enregistré : {} ({})",
        path.display(),
        line_count_label(content)
    )
}

fn format_quit_question(modified_tabs: &[String]) -> String {
    match modified_tabs {
        [] => "Quitter pgadmin4-tui ?".into(),
        [only] => format!(
            "L'onglet « {only} » contient des modifications non enregistrées. Quitter quand même ?"
        ),
        many => {
            let names = many.join(", ");
            format!(
                "{} onglets contiennent des modifications non enregistrées ({names}). Quitter quand même ?",
                many.len()
            )
        }
    }
}

fn format_quit_status(modified_tabs: &[String]) -> String {
    match modified_tabs {
        [only] => format!(
            "Modifications non enregistrées dans « {only} » : quitter ? (o/n)"
        ),
        many => format!(
            "{} onglets ont des modifications non enregistrées : quitter ? (o/n)",
            many.len()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("pgadmin4_tui_files_{}_{}_{}", std::process::id(), tag, n));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn key_mod(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn type_text(panel: &mut FilePanel, s: &str, sql: &str) {
        for c in s.chars() {
            panel.on_key(key(KeyCode::Char(c)), sql);
        }
    }

    #[test]
    fn dirty_detection_for_untitled_and_saved_files() {
        let mut tf = TabFile::default();
        // Nouvel onglet vide ou espaces seuls : non modifié.
        assert!(!tf.is_modified(""));
        assert!(!tf.is_modified("   \n\t  "));
        assert_eq!(tf.file_name(), None);
        assert_eq!(editor_file_label(&tf, false), "");

        // Saisie de SQL dans un nouvel onglet : modifié.
        assert!(tf.is_modified("SELECT 1;"));
        assert_eq!(editor_file_label(&tf, true), " *");

        // Enregistrement : redevient propre, nom court exposé.
        tf.mark_saved(PathBuf::from("/tmp/requetes/rapport.sql"), "SELECT 1;".into());
        assert_eq!(tf.file_name(), Some("rapport.sql"));
        assert!(!tf.is_modified("SELECT 1;"));
        assert_eq!(editor_file_label(&tf, false), " · rapport.sql");

        // Toute modification (y compris espace ou effacement total) marque modifié.
        assert!(tf.is_modified("SELECT 1; "));
        assert!(tf.is_modified("SELECT 2;"));
        assert!(tf.is_modified(""));
        assert_eq!(editor_file_label(&tf, true), " · rapport.sql*");

        // Retour au contenu exact d'origine : redevient propre.
        assert!(!tf.is_modified("SELECT 1;"));
    }

    #[test]
    fn path_completion_unique_common_prefix_dirs_hidden_and_sort_order() {
        let tmp = TempDir::new("complete");
        fs::create_dir(tmp.path.join("sous_dossier")).unwrap();
        fs::create_dir(tmp.path.join("scripts")).unwrap();
        fs::write(tmp.path.join("req_clients.sql"), "SELECT 1;").unwrap();
        fs::write(tmp.path.join("req_commandes.sql"), "SELECT 2;").unwrap();
        fs::write(tmp.path.join("notes.txt"), "abc").unwrap();
        fs::write(tmp.path.join(".secret.sql"), "SELECT 3;").unwrap();

        // Complétion vide : dossiers d'abord, puis .sql, puis autres ; fichiers cachés exclus.
        let out = complete_path("", &tmp.path);
        assert_eq!(out.updated_input, None);
        let names: Vec<&str> = out.candidates.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["scripts/", "sous_dossier/", "req_clients.sql", "req_commandes.sql", "notes.txt"]
        );

        // Préfixe avec point : inclut les fichiers cachés.
        let hidden = complete_path(".", &tmp.path);
        assert_eq!(hidden.candidates.len(), 1);
        assert_eq!(hidden.updated_input.as_deref(), Some(".secret.sql"));

        // Plus long préfixe commun sur plusieurs fichiers.
        let lcp = complete_path("r", &tmp.path);
        assert_eq!(lcp.updated_input.as_deref(), Some("req_c"));
        assert_eq!(lcp.candidates.len(), 2);

        // Correspondance unique sur un dossier : ajoute le séparateur final.
        let dir_only = complete_path("sous", &tmp.path);
        assert_eq!(dir_only.updated_input.as_deref(), Some("sous_dossier/"));
        assert_eq!(dir_only.candidates.len(), 1);
        assert!(dir_only.candidates[0].is_dir);

        // Chemin absolu avec préfixe partiel.
        let abs_prefix = format!("{}/req_cl", tmp.path.display());
        let abs = complete_path(&abs_prefix, &tmp.path);
        assert_eq!(
            abs.updated_input.as_deref(),
            Some(format!("{}/req_clients.sql", tmp.path.display()).as_str())
        );

        // Aucun fichier correspondant.
        let none = complete_path("zzz", &tmp.path);
        assert!(none.candidates.is_empty());
        assert_eq!(none.updated_input, None);
    }

    #[test]
    fn save_refuses_overwrite_without_confirmation_and_allows_after_yes() {
        let tmp = TempDir::new("overwrite");
        let existing = tmp.path.join("existant.sql");
        fs::write(&existing, "-- ancien contenu\n").unwrap();

        let mut panel = FilePanel::default();
        let tf = TabFile::default();
        let act = panel.start_save_in_dir(&tf, "SELECT 'nouveau';", tmp.path.clone());
        assert!(matches!(act, FileAction::Status(_)));
        assert!(panel.is_open());

        // Tape le nom du fichier existant puis Entrée : doit demander confirmation.
        type_text(&mut panel, "existant.sql", "SELECT 'nouveau';");
        let res = panel.on_key(key(KeyCode::Enter), "SELECT 'nouveau';");
        match res {
            FileAction::Status(msg) => assert!(msg.contains("existe déjà"), "msg={msg}"),
            other => panic!("confirmation attendue, reçu {other:?}"),
        }
        // Le fichier n'a PAS été écrasé.
        assert_eq!(fs::read_to_string(&existing).unwrap(), "-- ancien contenu\n");

        // Refus ('n') : annule sans modifier le fichier.
        let cancel = panel.on_key(key(KeyCode::Char('n')), "SELECT 'nouveau';");
        assert!(matches!(cancel, FileAction::Status(m) if m.contains("annulé")));
        assert!(!panel.is_open());
        assert_eq!(fs::read_to_string(&existing).unwrap(), "-- ancien contenu\n");

        // Nouvelle tentative avec confirmation ('o') : écrit le nouveau contenu.
        panel.start_save_in_dir(&tf, "SELECT 'nouveau';", tmp.path.clone());
        type_text(&mut panel, "existant.sql", "SELECT 'nouveau';");
        panel.on_key(key(KeyCode::Enter), "SELECT 'nouveau';");
        let saved = panel.on_key(key(KeyCode::Char('o')), "SELECT 'nouveau';");
        assert!(matches!(saved, FileAction::Saved { ref path, .. } if path == &existing));
        assert!(!panel.is_open());
        assert_eq!(fs::read_to_string(&existing).unwrap(), "SELECT 'nouveau';");
    }

    #[test]
    fn direct_save_overwrites_associated_file_and_save_as_confirms() {
        let tmp = TempDir::new("direct_save");
        let file_a = tmp.path.join("a.sql");
        let file_b = tmp.path.join("b.sql");
        fs::write(&file_a, "SELECT 1;").unwrap();
        fs::write(&file_b, "SELECT 2;").unwrap();

        let mut tf = TabFile::default();
        tf.mark_saved(file_a.clone(), "SELECT 1;".into());

        // Ctrl+S sur un onglet déjà associé enregistre directement sans modale.
        let mut panel = FilePanel::default();
        let res = panel.start_save_in_dir(&tf, "SELECT 10;", tmp.path.clone());
        assert!(matches!(res, FileAction::Saved { ref path, .. } if path == &file_a));
        assert!(!panel.is_open());
        assert_eq!(fs::read_to_string(&file_a).unwrap(), "SELECT 10;");

        // Alt+S vers un autre fichier existant demande confirmation.
        panel.start_save_as_in_dir(&tf, tmp.path.clone());
        panel.on_key(key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL), "SELECT 10;");
        type_text(&mut panel, "b.sql", "SELECT 10;");
        let ask = panel.on_key(key(KeyCode::Enter), "SELECT 10;");
        assert!(matches!(ask, FileAction::Status(m) if m.contains("existe déjà")));
        assert_eq!(fs::read_to_string(&file_b).unwrap(), "SELECT 2;");

        // Annulation par Échap conserve b.sql intact.
        panel.on_key(key(KeyCode::Esc), "SELECT 10;");
        assert!(!panel.is_open());
        assert_eq!(fs::read_to_string(&file_b).unwrap(), "SELECT 2;");
    }

    #[test]
    fn open_prompts_confirmation_when_modified_and_completes_with_tab() {
        let tmp = TempDir::new("open_flow");
        let script = tmp.path.join("analyse.sql");
        fs::write(&script, "\u{feff}SELECT 1;\r\nSELECT 2;\r\n").unwrap();

        let mut panel = FilePanel::default();
        // Onglet modifié : demande confirmation avant l'invite.
        let msg = panel.start_open_in_dir("Requête 1".into(), true, tmp.path.clone());
        assert!(msg.contains("non enregistrées"));

        // Refus par 'n' : ferme la modale.
        assert!(matches!(
            panel.on_key(key(KeyCode::Char('n')), "SELECT 99;"),
            FileAction::Status(m) if m.contains("annulée")
        ));
        assert!(!panel.is_open());

        // Acceptation par 'o' : ouvre l'invite, puis Tab complète « ana » -> « analyse.sql ».
        panel.start_open_in_dir("Requête 1".into(), true, tmp.path.clone());
        panel.on_key(key(KeyCode::Char('o')), "SELECT 99;");
        assert!(panel.is_open());
        type_text(&mut panel, "ana", "SELECT 99;");
        panel.on_key(key(KeyCode::Tab), "SELECT 99;");
        let opened = panel.on_key(key(KeyCode::Enter), "SELECT 99;");
        match opened {
            FileAction::Opened { path, content, .. } => {
                assert_eq!(path, script);
                // BOM retiré et CRLF normalisé en LF.
                assert_eq!(content, "SELECT 1;\nSELECT 2;\n");
            }
            other => panic!("ouverture attendue, reçu {other:?}"),
        }
        assert!(!panel.is_open());
    }

    #[test]
    fn tab_cycles_through_multiple_candidates() {
        let tmp = TempDir::new("cycle");
        fs::write(tmp.path.join("q1.sql"), "SELECT 1;").unwrap();
        fs::write(tmp.path.join("q2.sql"), "SELECT 2;").unwrap();

        let mut panel = FilePanel::default();
        panel.start_open_in_dir("Requête 1".into(), false, tmp.path.clone());
        type_text(&mut panel, "q", "");
        // 1er Tab : affiche les 2 choix sans casser la saisie.
        panel.on_key(key(KeyCode::Tab), "");
        // 2e Tab : sélectionne q1.sql.
        panel.on_key(key(KeyCode::Tab), "");
        // 3e Tab : sélectionne q2.sql.
        panel.on_key(key(KeyCode::Tab), "");
        let res = panel.on_key(key(KeyCode::Enter), "");
        match res {
            FileAction::Opened { path, content, .. } => {
                assert_eq!(path, tmp.path.join("q2.sql"));
                assert_eq!(content, "SELECT 2;");
            }
            other => panic!("q2.sql attendu, reçu {other:?}"),
        }
    }

    #[test]
    fn shortcuts_recognition_and_rendering_smoke() {
        assert!(is_open_shortcut(key_mod(KeyCode::Char('o'), KeyModifiers::CONTROL)));
        assert!(!is_open_shortcut(key(KeyCode::Char('o'))));
        assert_eq!(
            match_editor_shortcut(key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL)),
            Some(FileShortcut::Save)
        );
        assert_eq!(
            match_editor_shortcut(key_mod(KeyCode::Char('s'), KeyModifiers::ALT)),
            Some(FileShortcut::SaveAs)
        );
        assert_eq!(
            match_editor_shortcut(key_mod(KeyCode::Char('o'), KeyModifiers::CONTROL)),
            Some(FileShortcut::Open)
        );
        assert_eq!(match_editor_shortcut(key(KeyCode::Char('s'))), None);

        // Rendu des différentes modales sans paniquer (y compris sur petite zone).
        let tmp = TempDir::new("draw");
        fs::write(tmp.path.join("a.sql"), "SELECT 1;").unwrap();
        fs::write(tmp.path.join("b.sql"), "SELECT 2;").unwrap();
        let mut panel = FilePanel::default();
        let mut term = Terminal::new(TestBackend::new(90, 24)).unwrap();

        panel.start_open_in_dir("Requête 1".into(), false, tmp.path.clone());
        panel.on_key(key(KeyCode::Tab), "");
        term.draw(|f| panel.draw(f, f.area())).unwrap();

        panel.open_quit_confirm(vec!["a.sql".into(), "Requête 2".into()]);
        term.draw(|f| panel.draw(f, f.area())).unwrap();

        let mut tiny = Terminal::new(TestBackend::new(6, 2)).unwrap();
        tiny.draw(|f| panel.draw(f, f.area())).unwrap();
    }

    fn make_test_app() -> crate::app::App {
        use crate::config::{Config, Server};
        let cfg = Config {
            servers: vec![Server { group: None,
                name: "local".into(),
                host: "localhost".into(),
                port: crate::testenv::port(),
                user: "postgres".into(),
                password: Some("postgres".into()),
                dbname: "postgres".into(),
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
            }],
        };
        crate::app::App::new(cfg).unwrap()
    }

    fn type_app(app: &mut crate::app::App, s: &str) {
        for c in s.chars() {
            app.on_key(key(KeyCode::Char(c)));
        }
    }

    #[test]
    fn app_open_edit_save_save_as_tab_title_close_and_quit_confirm() {
        use crate::app::Focus;

        let tmp = TempDir::new("app_flow");
        let file1 = tmp.path.join("rapport.sql");
        let file2 = tmp.path.join("copie.sql");
        fs::write(&file1, "SELECT 1;\n").unwrap();

        let mut app = make_test_app();
        // Aucun onglet modifié : q quitterait immédiatement (testé après).
        assert!(app.tabs.modified_tab_titles().is_empty());

        // Ctrl+O depuis l'arbre ouvre l'invite et charge rapport.sql dans l'onglet actif.
        app.on_key(key_mod(KeyCode::Char('o'), KeyModifiers::CONTROL));
        assert!(app.files.is_open());
        app.on_key(key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL));
        type_app(&mut app, &file1.display().to_string());
        app.on_key(key(KeyCode::Enter));

        assert!(!app.files.is_open());
        assert_eq!(app.focus, Focus::Editor);
        assert_eq!(app.tabs.active().title(), "rapport.sql");
        assert!(!app.tabs.active().is_modified());
        assert_eq!(app.tabs.active().editor_sql(), "SELECT 1;\n");

        // Vérifie que la barre d'onglets affiche « rapport.sql » sans '*'.
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let tab_line: String = (0..100).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(tab_line.contains("rapport.sql"), "tab_line={tab_line}");
        assert!(!tab_line.contains("rapport.sql*"), "tab_line={tab_line}");

        // Une modification dans l'éditeur fait apparaître '*' dans le titre de l'onglet.
        app.on_key(key(KeyCode::Char(' ')));
        assert!(app.tabs.active().is_modified());
        term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let tab_line: String = (0..100).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(tab_line.contains("rapport.sql*"), "tab_line={tab_line}");

        // Ouvre un 2e onglet pour tester Ctrl+W sur onglet modifié puis enregistré.
        app.on_key(key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert_eq!(app.tabs.len(), 2);
        // Revient sur l'onglet 1 (rapport.sql*).
        app.on_key(key_mod(KeyCode::Char('1'), KeyModifiers::ALT));
        assert_eq!(app.tabs.active().title(), "rapport.sql");

        // Ctrl+W sur onglet modifié demande confirmation o/n.
        app.on_key(key_mod(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert!(app.tabs.is_confirming_close());
        app.on_key(key(KeyCode::Char('n')));
        assert!(!app.tabs.is_confirming_close());
        assert_eq!(app.tabs.len(), 2);

        // Ctrl+C alors qu'un onglet est modifié demande confirmation (même depuis l'onglet 2 propre).
        app.on_key(key_mod(KeyCode::Char('2'), KeyModifiers::ALT));
        assert!(!app.tabs.active().is_modified());
        app.on_key(key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(!app.quit);
        assert!(app.files.is_confirming_quit());
        app.on_key(key(KeyCode::Char('n')));
        assert!(!app.files.is_open());
        assert!(!app.quit);

        // 'q' depuis l'arbre demande aussi confirmation si un onglet est modifié.
        app.focus = Focus::Tree;
        app.on_key(key(KeyCode::Char('q')));
        assert!(!app.quit);
        assert!(app.files.is_confirming_quit());
        app.on_key(key(KeyCode::Esc));
        assert!(!app.files.is_open());

        // Retour sur l'onglet 1 dans l'éditeur : Ctrl+S enregistre directement, '*' disparaît.
        app.on_key(key_mod(KeyCode::Char('1'), KeyModifiers::ALT));
        app.focus = Focus::Editor;
        app.on_key(key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(!app.files.is_open());
        assert!(!app.tabs.active().is_modified());
        assert_eq!(fs::read_to_string(&file1).unwrap(), " SELECT 1;\n");

        // Alt+S (« Enregistrer sous ») vers copie.sql met à jour le titre de l'onglet.
        app.on_key(key_mod(KeyCode::Char('s'), KeyModifiers::ALT));
        assert!(app.files.is_open());
        app.on_key(key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL));
        type_app(&mut app, &file2.display().to_string());
        app.on_key(key(KeyCode::Enter));
        assert!(!app.files.is_open());
        assert_eq!(app.tabs.active().title(), "copie.sql");
        assert!(!app.tabs.active().is_modified());
        assert_eq!(fs::read_to_string(&file2).unwrap(), " SELECT 1;\n");

        // Onglet enregistré et non modifié : Ctrl+W ferme immédiatement sans confirmation !
        app.on_key(key_mod(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert!(!app.tabs.is_confirming_close());
        assert_eq!(app.tabs.len(), 1);

        // Plus aucun onglet modifié : 'q' quitte immédiatement sans confirmation.
        app.focus = Focus::Tree;
        app.on_key(key(KeyCode::Char('q')));
        assert!(app.quit);
    }

    #[test]
    fn ctrl_s_not_intercepted_outside_editor_or_in_modals() {
        use crate::app::Focus;
        use crate::forms::{FormInit, FormInitKind};

        let mut app = make_test_app();

        // Focus sur Résultats : Ctrl+S n'ouvre pas la modale fichier.
        app.focus = Focus::Results;
        app.on_key(key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(!app.files.is_open());

        // Focus sur Arbre : Ctrl+S n'ouvre pas la modale fichier.
        app.focus = Focus::Tree;
        app.on_key(key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(!app.files.is_open());

        // Modale de formulaire ouverte alors que le focus sous-jacent était sur l'éditeur :
        // Ctrl+S est traité par le formulaire et non par files.
        app.focus = Focus::Editor;
        app.forms.open(FormInit {
            server: 0,
            db: "postgres".into(),
            version_num: 170000,
            refresh_parent: app.nodes[0].key(),
            expand_schema_first: None,
            kind: FormInitKind::CreateSchema {
                default_owner_hint: "postgres".into(),
            },
        });
        assert!(app.forms.is_open());
        app.on_key(key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(!app.files.is_open());
        assert!(app.forms.is_open());

        // Confirmation de sortie : 'o' confirme la sortie ; second Ctrl+C force aussi la sortie.
        app.on_key(key(KeyCode::Esc));
        assert!(!app.forms.is_open());
        app.tabs.active_mut().set_editor_text("SELECT 42;");
        app.on_key(key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(app.files.is_confirming_quit());
        assert!(!app.quit);
        app.on_key(key(KeyCode::Char('o')));
        assert!(app.quit);
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schéma ventes)"]
    fn integration_open_sql_file_and_execute_on_demo() {
        use std::time::{Duration, Instant};
        use crate::app::NodeKind;

        let tmp = TempDir::new("pg_exec");
        let sql_file = tmp.path.join("clients_count.sql");
        fs::write(&sql_file, "SELECT count(*) AS total FROM ventes.clients;\n").unwrap();

        let mut app = make_test_app();
        let wait_idle = |app: &mut crate::app::App| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                app.tick();
                if app.busy.is_none() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            panic!("tâche de fond bloquée : {}", app.status);
        };

        // Déplie le serveur et ouvre un onglet sur « demo ».
        app.on_key(key(KeyCode::Right));
        wait_idle(&mut app);
        let demo_idx = app
            .nodes
            .iter()
            .position(|n| n.kind == NodeKind::Database && n.label == "demo")
            .expect("base demo introuvable");
        app.selected = demo_idx;
        app.on_key(key_mod(KeyCode::Char('t'), KeyModifiers::CONTROL));

        // Ouvre clients_count.sql via Ctrl+O et exécute avec F5.
        app.on_key(key_mod(KeyCode::Char('o'), KeyModifiers::CONTROL));
        app.on_key(key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL));
        type_app(&mut app, &sql_file.display().to_string());
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.tabs.active().title(), "clients_count.sql");
        assert!(!app.tabs.active().is_modified());

        app.on_key(key(KeyCode::F(5)));
        wait_idle(&mut app);
        assert_eq!(app.result().columns, vec!["total"]);
        assert_eq!(app.result().rows.len(), 1);
    }

    #[test]
    fn restart_from_last_root_like_emacs() {
        assert_eq!(restart_from_last_root("/home/u/p//tmp/x.sql"), "/tmp/x.sql");
        assert_eq!(restart_from_last_root("/home/u/p/~/a.sql"), "~/a.sql");
        assert_eq!(restart_from_last_root("/home/u/p/a.sql"), "/home/u/p/a.sql");
        let base = Path::new("/base");
        assert_eq!(resolve_path("/base//tmp/x.sql", base).unwrap(), PathBuf::from("/tmp/x.sql"));
    }
}
