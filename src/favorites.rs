//! Requêtes favorites nommées (`Ctrl+B`).
//!
//! Persistance dans `~/.config/pgadmin4-tui/favorites.toml` :
//!
//! ```toml
//! [[favori]]
//! nom = "Tables les plus grosses"
//! sql = "SELECT ..."
//! ```
//!
//! Le panneau liste les favoris ; la saisie filtre la liste (insensible à la casse).
//! `Entrée` remplace le contenu de l'éditeur, `Alt+Entrée` insère au curseur,
//! `Ctrl+A` enregistre la sélection (ou tout l'éditeur) sous un nom,
//! `F2` renomme, `Suppr` supprime (deux appuis pour confirmer), `Échap` ferme.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, List, ListItem, ListState, Paragraph, Wrap};
use serde::{Deserialize, Serialize};

/// Un favori : un nom et un texte SQL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Favorite {
    pub nom: String,
    pub sql: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FavoritesFile {
    #[serde(default)]
    favori: Vec<Favorite>,
}

/// Chemin par défaut (`~/.config/pgadmin4-tui/favorites.toml`).
pub fn favorites_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pgadmin4-tui")
        .join("favorites.toml")
}

/// Lit le fichier (absent = liste vide).
pub fn load(path: &Path) -> Result<Vec<Favorite>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text =
        fs::read_to_string(path).with_context(|| format!("lecture de {}", path.display()))?;
    let file: FavoritesFile =
        toml::from_str(&text).with_context(|| format!("format invalide : {}", path.display()))?;
    Ok(file.favori)
}

/// Écrit le fichier (crée le dossier au besoin).
pub fn save(path: &Path, items: &[Favorite]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("création de {}", dir.display()))?;
    }
    let text = toml::to_string_pretty(&FavoritesFile { favori: items.to_vec() })?;
    let text = format!("# Requêtes favorites de pgadmin4-tui (Ctrl+B dans l'éditeur).\n\n{text}");
    fs::write(path, text).with_context(|| format!("écriture de {}", path.display()))
}

/// Action demandée par le panneau à l'application.
#[derive(Debug, PartialEq, Eq)]
pub enum FavAction {
    None,
    /// Remplacer le contenu de l'éditeur.
    Load(String),
    /// Insérer au curseur.
    Insert(String),
    /// Message pour la barre d'état.
    Status(String),
}

/// Saisie d'un nom en cours.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Prompt {
    /// Nouveau favori à partir de ce SQL.
    Add(String),
    /// Renommer le favori d'indice donné.
    Rename(usize),
}

/// Panneau des favoris.
#[derive(Debug)]
pub struct Favorites {
    pub open: bool,
    path: PathBuf,
    items: Vec<Favorite>,
    filter: String,
    state: ListState,
    prompt: Option<Prompt>,
    name: String,
    /// Indice (dans `items`) en attente de confirmation de suppression.
    confirm_delete: Option<usize>,
    error: Option<String>,
}

impl Default for Favorites {
    fn default() -> Self {
        Self::with_path(favorites_path())
    }
}

impl Favorites {
    pub fn with_path(path: PathBuf) -> Self {
        Self {
            open: false,
            path,
            items: Vec::new(),
            filter: String::new(),
            state: ListState::default(),
            prompt: None,
            name: String::new(),
            confirm_delete: None,
            error: None,
        }
    }

    #[cfg(test)]
    pub fn items(&self) -> &[Favorite] {
        &self.items
    }

    /// Ouvre le panneau (relit le fichier).
    pub fn open(&mut self) {
        self.open = true;
        self.filter.clear();
        self.prompt = None;
        self.confirm_delete = None;
        match load(&self.path) {
            Ok(items) => {
                self.items = items;
                self.error = None;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
        self.state.select(if self.items.is_empty() { None } else { Some(0) });
    }

    pub fn close(&mut self) {
        self.open = false;
        self.prompt = None;
    }

    /// Commence l'ajout d'un favori pour `sql` (saisie du nom).
    pub fn start_add(&mut self, sql: String) -> FavAction {
        if sql.trim().is_empty() {
            return FavAction::Status("Éditeur vide : rien à enregistrer en favori.".into());
        }
        self.name = suggest_name(&sql);
        self.prompt = Some(Prompt::Add(sql));
        FavAction::None
    }

    fn filtered(&self) -> Vec<usize> {
        let f = self.filter.to_lowercase();
        let terms: Vec<&str> = f.split_whitespace().collect();
        self.items
            .iter()
            .enumerate()
            .filter(|(_, fav)| {
                let hay = format!("{}\n{}", fav.nom, fav.sql).to_lowercase();
                terms.iter().all(|t| hay.contains(t))
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn selected_index(&self) -> Option<usize> {
        let list = self.filtered();
        self.state.selected().and_then(|i| list.get(i).copied())
    }

    fn clamp(&mut self) {
        let n = self.filtered().len();
        let sel = match (n, self.state.selected()) {
            (0, _) => None,
            (_, Some(i)) => Some(i.min(n - 1)),
            (_, None) => Some(0),
        };
        self.state.select(sel);
    }

    fn persist(&mut self) -> Result<(), String> {
        save(&self.path, &self.items).map_err(|e| format!("Favoris non enregistrés : {e:#}"))
    }

    fn on_prompt_key(&mut self, key: KeyEvent, prompt: Prompt) -> FavAction {
        match key.code {
            KeyCode::Esc => {
                self.prompt = None;
                FavAction::Status("Annulé.".into())
            }
            KeyCode::Enter => {
                let name = self.name.trim().to_string();
                if name.is_empty() {
                    return FavAction::Status("Le nom ne peut pas être vide.".into());
                }
                let clash = self
                    .items
                    .iter()
                    .enumerate()
                    .any(|(i, f)| f.nom == name && prompt != Prompt::Rename(i));
                if clash {
                    return FavAction::Status(format!("Un favori « {name} » existe déjà."));
                }
                self.prompt = None;
                let (idx, msg) = match prompt {
                    Prompt::Add(sql) => {
                        self.items.push(Favorite { nom: name.clone(), sql });
                        self.items.sort_by_key(|f| f.nom.to_lowercase());
                        let idx = self.items.iter().position(|f| f.nom == name);
                        (idx, format!("Favori « {name} » enregistré."))
                    }
                    Prompt::Rename(i) => {
                        let old = std::mem::replace(&mut self.items[i].nom, name.clone());
                        self.items.sort_by_key(|f| f.nom.to_lowercase());
                        let idx = self.items.iter().position(|f| f.nom == name);
                        (idx, format!("Favori « {old} » renommé en « {name} »."))
                    }
                };
                if let Err(e) = self.persist() {
                    return FavAction::Status(e);
                }
                self.filter.clear();
                self.state.select(idx);
                FavAction::Status(msg)
            }
            KeyCode::Backspace => {
                self.name.pop();
                FavAction::None
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.name.clear();
                FavAction::None
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.name.push(c);
                FavAction::None
            }
            _ => FavAction::None,
        }
    }

    /// Touche reçue pendant que le panneau est ouvert. `editor_sql` sert à `Ctrl+A`.
    pub fn on_key(&mut self, key: KeyEvent, editor_sql: impl FnOnce() -> String) -> FavAction {
        if let Some(prompt) = self.prompt.clone() {
            return self.on_prompt_key(key, prompt);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if key.code != KeyCode::Delete {
            self.confirm_delete = None;
        }
        match key.code {
            KeyCode::Esc => {
                if self.filter.is_empty() {
                    self.close();
                } else {
                    self.filter.clear();
                    self.clamp();
                }
            }
            KeyCode::Char('b') if ctrl => self.close(),
            KeyCode::Char('a') if ctrl => return self.start_add(editor_sql()),
            KeyCode::Char('u') if ctrl => {
                self.filter.clear();
                self.clamp();
            }
            KeyCode::F(2) => {
                if let Some(i) = self.selected_index() {
                    self.name = self.items[i].nom.clone();
                    self.prompt = Some(Prompt::Rename(i));
                }
            }
            KeyCode::Delete => {
                let Some(i) = self.selected_index() else { return FavAction::None };
                if self.confirm_delete == Some(i) {
                    self.confirm_delete = None;
                    let fav = self.items.remove(i);
                    if let Err(e) = self.persist() {
                        self.items.insert(i, fav);
                        return FavAction::Status(e);
                    }
                    self.clamp();
                    return FavAction::Status(format!("Favori « {} » supprimé.", fav.nom));
                }
                self.confirm_delete = Some(i);
                return FavAction::Status(format!(
                    "Suppr encore pour supprimer « {} » (autre touche : annuler).",
                    self.items[i].nom
                ));
            }
            KeyCode::Enter => {
                let Some(i) = self.selected_index() else { return FavAction::None };
                let sql = self.items[i].sql.clone();
                self.close();
                return if alt { FavAction::Insert(sql) } else { FavAction::Load(sql) };
            }
            KeyCode::Up => {
                let i = self.state.selected().unwrap_or(0);
                self.state.select(Some(i.saturating_sub(1)));
                self.clamp();
            }
            KeyCode::Down => {
                let i = self.state.selected().map_or(0, |i| i + 1);
                self.state.select(Some(i));
                self.clamp();
            }
            KeyCode::PageUp => {
                let i = self.state.selected().unwrap_or(0);
                self.state.select(Some(i.saturating_sub(10)));
                self.clamp();
            }
            KeyCode::PageDown => {
                let i = self.state.selected().unwrap_or(0);
                self.state.select(Some(i + 10));
                self.clamp();
            }
            KeyCode::Backspace => {
                self.filter.pop();
                self.state.select(Some(0));
                self.clamp();
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                self.filter.push(c);
                self.state.select(Some(0));
                self.clamp();
            }
            _ => {}
        }
        FavAction::None
    }
}

/// Nom proposé : début de la première ligne non vide (hors commentaire `--`).
pub fn suggest_name(sql: &str) -> String {
    let line = sql.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let line = line.strip_prefix("--").map(str::trim).unwrap_or(line);
    let mut name: String = line.chars().take(40).collect();
    if line.chars().count() > 40 {
        name.push('…');
    }
    name
}

fn centered(area: Rect, pct_w: u16, pct_h: u16) -> Rect {
    let w = area.width * pct_w / 100;
    let h = area.height * pct_h / 100;
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

pub fn draw(f: &mut Frame, fav: &mut Favorites, area: Rect) {
    let popup = centered(area, 80, 80);
    crate::mouse::popup(f, popup);
    let list = fav.filtered();
    let title = if fav.filter.is_empty() {
        format!(" Favoris · {} ", fav.items.len())
    } else {
        format!(" Favoris · {}/{} ", list.len(), fav.items.len())
    };
    let help = match fav.prompt {
        Some(_) => " Entrée : valider · Ctrl+U : vider · Échap : annuler ",
        None => {
            " Entrée charger · Alt+Entrée insérer · Ctrl+A ajouter · F2 renommer · Suppr supprimer · Échap fermer "
        }
    };
    let outer = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Cyan))
        .title(title)
        .title_bottom(Line::from(help).style(Style::default().fg(Color::Gray)));
    let inner = outer.inner(popup);
    f.render_widget(outer, popup);
    if inner.height < 4 || inner.width < 20 {
        return;
    }
    let [bar, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(40), Constraint::Min(10)]).areas(body);

    let label = Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD);
    let bar_line = match &fav.prompt {
        Some(p) => {
            let what = match p {
                Prompt::Add(_) => " Nom du nouveau favori ",
                Prompt::Rename(_) => " Nouveau nom ",
            };
            Line::from(vec![
                Span::styled(what, label),
                Span::raw(" "),
                Span::styled(
                    format!("{}▏", fav.name),
                    Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
                ),
            ])
        }
        None => Line::from(vec![
            Span::styled(" Filtrer ", label),
            Span::raw(" "),
            Span::styled(format!("{}▏", fav.filter), Style::default().fg(Color::White)),
        ]),
    };
    f.render_widget(Paragraph::new(bar_line), bar);

    if let Some(err) = &fav.error {
        f.render_widget(
            Paragraph::new(err.as_str())
                .style(Style::default().fg(Color::LightRed))
                .wrap(Wrap { trim: false }),
            body,
        );
        return;
    }
    if fav.items.is_empty() {
        f.render_widget(
            Paragraph::new(
                "Aucun favori.\n\nCtrl+A enregistre la sélection de l'éditeur (ou tout son contenu) sous un nom.",
            )
            .style(Style::default().fg(Color::Gray))
            .wrap(Wrap { trim: false }),
            body,
        );
        return;
    }
    let items: Vec<ListItem> = list
        .iter()
        .map(|&i| {
            let style = if fav.confirm_delete == Some(i) {
                Style::default().fg(Color::LightRed).add_modifier(Modifier::CROSSED_OUT)
            } else {
                Style::default()
            };
            ListItem::new(Line::styled(fav.items[i].nom.clone(), style))
        })
        .collect();
    let widget = List::new(items)
        .block(Block::bordered().border_style(Style::default().fg(Color::DarkGray)))
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol("▶ ");
    let n = list.len();
    f.render_stateful_widget(widget, left, &mut fav.state);
    let inner = Block::bordered().inner(left);
    crate::mouse::list(inner, fav.state.offset(), fav.state.selected().unwrap_or(0), n);

    let preview: Vec<Line> = match fav.selected_index() {
        Some(i) => crate::highlight::highlight_sql_lines(&fav.items[i].sql),
        None => {
            vec![Line::styled("(aucun favori ne correspond)", Style::default().fg(Color::Gray))]
        }
    };
    f.render_widget(
        Paragraph::new(preview).block(
            Block::bordered().title(" SQL ").border_style(Style::default().fg(Color::DarkGray)),
        ),
        right,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn typ(f: &mut Favorites, s: &str) {
        for c in s.chars() {
            f.on_key(k(KeyCode::Char(c)), String::new);
        }
    }

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pgtui-fav-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("favorites.toml")
    }

    #[test]
    fn nom_propose() {
        assert_eq!(suggest_name("\n  -- Tailles des tables\nselect 1"), "Tailles des tables");
        assert_eq!(suggest_name(&"x".repeat(50)).chars().count(), 41);
    }

    #[test]
    fn ajout_filtre_chargement_renommage_suppression() {
        let path = tmp("cycle");
        let mut f = Favorites::with_path(path.clone());
        f.open();
        assert!(f.items().is_empty());
        // Ajout avec nom proposé puis remplacé.
        assert_eq!(
            f.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL), || "select 2"
                .into()),
            FavAction::None
        );
        f.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL), String::new);
        typ(&mut f, "Zeta");
        assert_eq!(
            f.on_key(k(KeyCode::Enter), String::new),
            FavAction::Status("Favori « Zeta » enregistré.".into())
        );
        f.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL), || {
            "-- Alpha\nselect 1".into()
        });
        f.on_key(k(KeyCode::Enter), String::new);
        // Doublon refusé.
        f.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL), || {
            "-- Alpha\nselect 3".into()
        });
        assert!(
            matches!(f.on_key(k(KeyCode::Enter), String::new), FavAction::Status(m) if m.contains("existe déjà"))
        );
        f.on_key(k(KeyCode::Esc), String::new);
        // Persistance + tri.
        let saved = load(&path).unwrap();
        assert_eq!(saved.iter().map(|f| f.nom.as_str()).collect::<Vec<_>>(), ["Alpha", "Zeta"]);
        // Filtre puis chargement.
        typ(&mut f, "zet");
        assert_eq!(f.on_key(k(KeyCode::Enter), String::new), FavAction::Load("select 2".into()));
        assert!(!f.open);
        // Insertion au curseur.
        f.open();
        assert_eq!(
            f.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT), String::new),
            FavAction::Insert("-- Alpha\nselect 1".into())
        );
        // Renommage.
        f.open();
        f.on_key(k(KeyCode::Down), String::new);
        f.on_key(k(KeyCode::F(2)), String::new);
        f.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL), String::new);
        typ(&mut f, "Beta");
        f.on_key(k(KeyCode::Enter), String::new);
        assert_eq!(load(&path).unwrap()[1].nom, "Beta");
        // Suppression : deux appuis.
        f.on_key(k(KeyCode::Delete), String::new);
        assert_eq!(f.items().len(), 2);
        f.on_key(k(KeyCode::Delete), String::new);
        assert_eq!(load(&path).unwrap().len(), 1);
        // Éditeur vide.
        assert!(matches!(f.start_add("  ".into()), FavAction::Status(_)));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn fichier_invalide() {
        let path = tmp("invalide");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "favori = 3").unwrap();
        let mut f = Favorites::with_path(path.clone());
        f.open();
        assert!(f.error.as_deref().unwrap_or("").contains("format invalide"));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
