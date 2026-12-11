//! Écran de préférences (F11, lot 17).
//!
//! Réglages modifiables :
//! - thème de couleurs (`theme.toml`, clé `theme`) ;
//! - nombre maximal de lignes chargées par résultat (`config.toml`, clé `max_rows`) ;
//! - `statement_timeout` et `lock_timeout` en secondes (`config.toml`), appliqués
//!   à l'ouverture des nouvelles connexions (`0` = aucun délai) ;
//! - souris captée ou non (`config.toml`, clé `mouse`, activée par défaut).
//!
//! L'écriture passe par `toml_edit` : les commentaires et les serveurs sont conservés.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use serde::Deserialize;

use crate::theme::ThemeName;

// ─────────────────────────────────────────────────────────────────────────────
// Délais de session (lus à chaque connexion)
// ─────────────────────────────────────────────────────────────────────────────

static STATEMENT_TIMEOUT_S: AtomicU64 = AtomicU64::new(0);
static LOCK_TIMEOUT_S: AtomicU64 = AtomicU64::new(0);

/// Fixe les délais appliqués aux prochaines connexions.
pub fn set_session_timeouts(statement_s: u64, lock_s: u64) {
    STATEMENT_TIMEOUT_S.store(statement_s, Ordering::Relaxed);
    LOCK_TIMEOUT_S.store(lock_s, Ordering::Relaxed);
}

/// Options `-c …` de démarrage de session pour les délais (vide si aucun).
pub fn session_timeout_options() -> Vec<String> {
    let mut out = Vec::new();
    let st = STATEMENT_TIMEOUT_S.load(Ordering::Relaxed);
    if st > 0 {
        out.push(format!("-c statement_timeout={}", st * 1000));
    }
    let lk = LOCK_TIMEOUT_S.load(Ordering::Relaxed);
    if lk > 0 {
        out.push(format!("-c lock_timeout={}", lk * 1000));
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// Lecture / écriture
// ─────────────────────────────────────────────────────────────────────────────

/// Préférences modifiables depuis l'écran F11.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefs {
    pub theme: ThemeName,
    pub max_rows: usize,
    pub statement_timeout_s: u64,
    pub lock_timeout_s: u64,
    pub mouse: bool,
}

#[derive(Debug, Default, Deserialize)]
struct TimeoutsToml {
    #[serde(default)]
    statement_timeout: Option<u64>,
    #[serde(default)]
    lock_timeout: Option<u64>,
    #[serde(default)]
    mouse: Option<bool>,
}

/// Lit `statement_timeout` et `lock_timeout` (secondes) dans le texte de `config.toml`.
pub fn parse_timeouts(toml_text: &str) -> (u64, u64) {
    let t: TimeoutsToml = toml::from_str(toml_text).unwrap_or_default();
    (t.statement_timeout.unwrap_or(0), t.lock_timeout.unwrap_or(0))
}

/// Lit `mouse` dans le texte de `config.toml` (vrai par défaut).
pub fn parse_mouse(toml_text: &str) -> bool {
    let t: TimeoutsToml = toml::from_str(toml_text).unwrap_or_default();
    t.mouse.unwrap_or(true)
}

/// Lit `mouse` dans `config.toml` (vrai si absent ou illisible).
pub fn load_mouse(config_path: &Path) -> bool {
    parse_mouse(&std::fs::read_to_string(config_path).unwrap_or_default())
}

/// Charge les délais depuis `config.toml` et les active pour les connexions.
pub fn load_session_timeouts(config_path: &Path) {
    let text = std::fs::read_to_string(config_path).unwrap_or_default();
    let (st, lk) = parse_timeouts(&text);
    set_session_timeouts(st, lk);
}

fn set_int(doc: &mut toml_edit::DocumentMut, key: &str, value: i64, default: i64) {
    if value == default {
        doc.remove(key);
    } else {
        doc[key] = toml_edit::value(value);
    }
}

/// Met à jour le texte de `config.toml` (clés de premier niveau, avant les `[[servers]]`).
pub fn update_config_text(text: &str, prefs: &Prefs) -> Result<String> {
    let mut doc: toml_edit::DocumentMut = text.parse().context("config.toml invalide")?;
    set_int(&mut doc, "max_rows", prefs.max_rows as i64, crate::pager::DEFAULT_MAX_ROWS as i64);
    set_int(&mut doc, "statement_timeout", prefs.statement_timeout_s as i64, 0);
    set_int(&mut doc, "lock_timeout", prefs.lock_timeout_s as i64, 0);
    if prefs.mouse {
        doc.remove("mouse");
    } else {
        doc["mouse"] = toml_edit::value(false);
    }
    Ok(doc.to_string())
}

/// Met à jour le texte de `theme.toml` (clé `theme`, couleurs personnalisées conservées).
pub fn update_theme_text(text: &str, theme: ThemeName) -> Result<String> {
    let mut doc: toml_edit::DocumentMut = text.parse().context("theme.toml invalide")?;
    doc["theme"] = toml_edit::value(theme.label());
    Ok(doc.to_string())
}

/// Enregistre les préférences dans `config.toml` et `theme.toml`.
pub fn save(prefs: &Prefs, config_path: &Path, theme_path: &Path) -> Result<()> {
    let cfg = std::fs::read_to_string(config_path).unwrap_or_default();
    let new_cfg = update_config_text(&cfg, prefs)?;
    if new_cfg != cfg {
        std::fs::write(config_path, new_cfg)
            .with_context(|| format!("écriture de {}", config_path.display()))?;
    }
    let thm = std::fs::read_to_string(theme_path).unwrap_or_default();
    let new_thm = update_theme_text(&thm, prefs.theme)?;
    if new_thm != thm {
        if let Some(dir) = theme_path.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        std::fs::write(theme_path, new_thm)
            .with_context(|| format!("écriture de {}", theme_path.display()))?;
    }
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Écran
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Theme,
    MaxRows,
    StatementTimeout,
    LockTimeout,
    Mouse,
}

impl Field {
    const ALL: [Field; 5] =
        [Field::Theme, Field::MaxRows, Field::StatementTimeout, Field::LockTimeout, Field::Mouse];

    fn label(self) -> &'static str {
        match self {
            Field::Theme => "Thème",
            Field::MaxRows => "Lignes max. par résultat",
            Field::StatementTimeout => "Délai des requêtes (s)",
            Field::LockTimeout => "Délai des verrous (s)",
            Field::Mouse => "Souris",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Field::Theme => "←/→ pour changer (aperçu immédiat)",
            Field::MaxRows => "au-delà, la grille s'arrête (pagination par 1 000)",
            Field::StatementTimeout => "statement_timeout, 0 = aucun · nouvelles connexions",
            Field::LockTimeout => "lock_timeout, 0 = aucun · nouvelles connexions",
            Field::Mouse => "Espace pour changer · coupée : sélection de texte du terminal",
        }
    }
}

/// Résultat d'une touche dans l'écran de préférences.
#[derive(Debug, PartialEq, Eq)]
pub enum PrefsAction {
    None,
    /// Aperçu du thème choisi (pas encore enregistré).
    PreviewTheme(ThemeName),
    /// Fermé sans enregistrer : revenir au thème d'origine.
    Cancelled(ThemeName),
    /// À enregistrer et appliquer.
    Save(Prefs),
}

#[derive(Debug, Default)]
pub struct PrefsPanel {
    state: Option<State>,
}

#[derive(Debug)]
struct State {
    original_theme: ThemeName,
    theme: ThemeName,
    numbers: [String; 3],
    mouse: bool,
    focus: usize,
    error: Option<String>,
}

impl PrefsPanel {
    pub fn is_open(&self) -> bool {
        self.state.is_some()
    }

    pub fn open(&mut self, prefs: &Prefs) {
        self.state = Some(State {
            original_theme: prefs.theme,
            theme: prefs.theme,
            numbers: [
                prefs.max_rows.to_string(),
                prefs.statement_timeout_s.to_string(),
                prefs.lock_timeout_s.to_string(),
            ],
            mouse: prefs.mouse,
            focus: 0,
            error: None,
        });
    }

    pub fn on_key(&mut self, key: KeyEvent) -> PrefsAction {
        let Some(st) = self.state.as_mut() else { return PrefsAction::None };
        let field = Field::ALL[st.focus];
        match key.code {
            KeyCode::Esc => {
                let t = st.original_theme;
                self.state = None;
                return PrefsAction::Cancelled(t);
            }
            KeyCode::Up | KeyCode::BackTab => {
                st.focus = (st.focus + Field::ALL.len() - 1) % Field::ALL.len()
            }
            KeyCode::Down | KeyCode::Tab => st.focus = (st.focus + 1) % Field::ALL.len(),
            KeyCode::Enter => return self.submit(),
            KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return self.submit();
            }
            KeyCode::Left | KeyCode::Right if field == Field::Theme => {
                let all = ThemeName::ALL;
                let i = all.iter().position(|t| *t == st.theme).unwrap_or(0);
                let n = all.len();
                st.theme =
                    all[if key.code == KeyCode::Right { (i + 1) % n } else { (i + n - 1) % n }];
                return PrefsAction::PreviewTheme(st.theme);
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if field == Field::Mouse => {
                st.mouse = !st.mouse;
            }
            KeyCode::Char(c) if c.is_ascii_digit() && Self::is_number(field) => {
                let s = &mut st.numbers[st.focus - 1];
                if s == "0" {
                    s.clear();
                }
                if s.len() < 12 {
                    s.push(c);
                }
                st.error = None;
            }
            KeyCode::Backspace if Self::is_number(field) => {
                st.numbers[st.focus - 1].pop();
                st.error = None;
            }
            KeyCode::Char('u')
                if key.modifiers.contains(KeyModifiers::CONTROL) && Self::is_number(field) =>
            {
                st.numbers[st.focus - 1].clear();
            }
            _ => {}
        }
        PrefsAction::None
    }

    fn is_number(field: Field) -> bool {
        matches!(field, Field::MaxRows | Field::StatementTimeout | Field::LockTimeout)
    }

    fn submit(&mut self) -> PrefsAction {
        let Some(st) = self.state.as_mut() else { return PrefsAction::None };
        let num = |s: &str| s.trim().parse::<u64>().ok();
        let max_rows = match num(&st.numbers[0]) {
            Some(n) if n >= 1 => n as usize,
            _ => {
                st.error = Some("« Lignes max. » doit être un entier ≥ 1.".into());
                st.focus = 1;
                return PrefsAction::None;
            }
        };
        let (Some(statement_timeout_s), Some(lock_timeout_s)) = (
            num(&st.numbers[1]).or(st.numbers[1].is_empty().then_some(0)),
            num(&st.numbers[2]).or(st.numbers[2].is_empty().then_some(0)),
        ) else {
            st.error = Some("Les délais doivent être des entiers (secondes).".into());
            return PrefsAction::None;
        };
        let prefs = Prefs {
            theme: st.theme,
            max_rows,
            statement_timeout_s,
            lock_timeout_s,
            mouse: st.mouse,
        };
        self.state = None;
        PrefsAction::Save(prefs)
    }

    pub fn draw(&self, f: &mut Frame, area: Rect) {
        let Some(st) = &self.state else { return };
        let w = 76.min(area.width);
        let h = 16.min(area.height);
        let popup = Rect {
            x: area.x + (area.width - w) / 2,
            y: area.y + (area.height - h) / 2,
            width: w,
            height: h,
        };
        crate::mouse::popup(f, popup);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Thick)
            .border_style(Style::default().fg(Color::Cyan))
            .title(" Préférences (F11) ");
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        let mut lines = vec![Line::raw("")];
        for (i, field) in Field::ALL.iter().enumerate() {
            let focused = i == st.focus;
            let marker = if focused { "▸ " } else { "  " };
            let label_style = if focused {
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let value = match field {
                Field::Theme => ThemeName::ALL
                    .iter()
                    .flat_map(|t| {
                        let sel = *t == st.theme;
                        let style = match (sel, focused) {
                            (true, true) => Style::default()
                                .fg(Color::Black)
                                .bg(Color::Cyan)
                                .add_modifier(Modifier::BOLD),
                            (true, false) => Style::default().fg(Color::Black).bg(Color::Green),
                            _ => Style::default().fg(Color::DarkGray),
                        };
                        [Span::styled(format!(" {} ", t.label()), style), Span::raw(" ")]
                    })
                    .collect::<Vec<_>>(),
                Field::Mouse => {
                    let style = if focused {
                        Style::default().fg(Color::Black).bg(Color::Cyan)
                    } else {
                        Style::default().fg(Color::Yellow)
                    };
                    let v = if st.mouse { "[x] activée" } else { "[ ] coupée" };
                    vec![Span::styled(format!(" {v} "), style)]
                }
                _ => {
                    let v = &st.numbers[i - 1];
                    let style = if focused {
                        Style::default().fg(Color::Black).bg(Color::Cyan)
                    } else {
                        Style::default().fg(Color::Yellow)
                    };
                    vec![Span::styled(format!(" {v}{} ", if focused { "▏" } else { "" }), style)]
                }
            };
            let mut spans = vec![
                Span::styled(marker, Style::default().fg(Color::Cyan)),
                Span::styled(format!("{:<26}", field.label()), label_style),
            ];
            spans.extend(value);
            lines.push(Line::from(spans));
            lines.push(Line::styled(
                format!("    {}", field.hint()),
                Style::default().fg(Color::DarkGray),
            ));
        }
        lines.push(Line::raw(""));
        if let Some(err) = &st.error {
            lines.push(Line::styled(err.clone(), Style::default().fg(Color::Red)));
        } else {
            lines.push(Line::raw(""));
        }
        let [body, help] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
        // Souris : une ligne par champ (plus sa ligne d'aide), valeurs cliquables.
        crate::mouse::fields(st.focus, Field::ALL.len());
        let value_x = body.x + 28;
        for (i, field) in Field::ALL.iter().enumerate() {
            let y = body.y + 1 + 2 * i as u16;
            if y + 1 >= body.bottom() {
                break;
            }
            crate::mouse::field(Rect { y, height: 2, ..body }, i, None);
            match field {
                Field::Theme => {
                    let all = ThemeName::ALL;
                    let cur = all.iter().position(|t| *t == st.theme).unwrap_or(0);
                    let mut x = value_x;
                    for (j, t) in all.iter().enumerate() {
                        let w = t.label().chars().count() as u16 + 2;
                        let n = (j + all.len() - cur) % all.len();
                        let r = Rect::new(x, y, w, 1).intersection(body);
                        crate::mouse::field_n(r, i, Some(KeyCode::Right), n);
                        x += w + 1;
                    }
                }
                Field::Mouse => {
                    let r = Rect::new(value_x, y, 14, 1).intersection(body);
                    crate::mouse::field(r, i, Some(KeyCode::Char(' ')));
                }
                _ => {}
            }
        }
        f.render_widget(Paragraph::new(lines), body);
        f.render_widget(
            Paragraph::new("↑/↓ champ · ←/→ thème · Entrée enregistrer · Échap annuler")
                .style(Style::default().fg(Color::DarkGray)),
            help,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn ecriture_config_et_theme() {
        let cfg = "# mes serveurs\nmax_rows = 500\n\n[[servers]]\nname = \"local\"\n";
        let prefs = Prefs {
            theme: ThemeName::Clair,
            max_rows: 1234,
            statement_timeout_s: 30,
            lock_timeout_s: 0,
            mouse: true,
        };
        let out = update_config_text(cfg, &prefs).unwrap();
        assert!(
            out.starts_with("# mes serveurs\nmax_rows = 1234\nstatement_timeout = 30\n"),
            "{out}"
        );
        assert!(out.contains("[[servers]]\nname = \"local\""));
        assert!(!out.contains("lock_timeout"));
        assert_eq!(parse_timeouts(&out), (30, 0));
        // Valeur par défaut : la clé disparaît.
        let back = update_config_text(
            &out,
            &Prefs {
                max_rows: crate::pager::DEFAULT_MAX_ROWS,
                statement_timeout_s: 0,
                ..prefs.clone()
            },
        )
        .unwrap();
        assert!(!back.contains("max_rows") && !back.contains("statement_timeout"), "{back}");

        let thm = update_theme_text(
            "theme = \"sombre\"\n[couleurs]\ncyan = \"#00ffff\"\n",
            ThemeName::Contraste,
        )
        .unwrap();
        assert!(thm.contains("theme = \"contraste\""), "{thm}");
        assert!(thm.contains("cyan = \"#00ffff\""));
        assert!(ThemeName::parse("contraste").is_ok());
    }

    #[test]
    fn options_de_session() {
        set_session_timeouts(30, 5);
        assert_eq!(
            session_timeout_options(),
            ["-c statement_timeout=30000", "-c lock_timeout=5000"]
        );
        set_session_timeouts(0, 0);
        assert!(session_timeout_options().is_empty());
    }

    #[test]
    fn saisie_dans_l_ecran() {
        let mut p = PrefsPanel::default();
        p.open(&Prefs {
            theme: ThemeName::Sombre,
            max_rows: 200_000,
            statement_timeout_s: 0,
            lock_timeout_s: 0,
            mouse: true,
        });
        assert_eq!(p.on_key(key(KeyCode::Right)), PrefsAction::PreviewTheme(ThemeName::Clair));
        p.on_key(key(KeyCode::Down));
        for _ in 0..6 {
            p.on_key(key(KeyCode::Backspace));
        }
        // Vide → erreur.
        assert_eq!(p.on_key(key(KeyCode::Enter)), PrefsAction::None);
        assert!(p.is_open());
        p.on_key(key(KeyCode::Char('5')));
        p.on_key(key(KeyCode::Char('0')));
        p.on_key(key(KeyCode::Down));
        p.on_key(key(KeyCode::Char('1')));
        p.on_key(key(KeyCode::Char('5')));
        assert_eq!(
            p.on_key(key(KeyCode::Enter)),
            PrefsAction::Save(Prefs {
                theme: ThemeName::Clair,
                max_rows: 50,
                statement_timeout_s: 15,
                lock_timeout_s: 0,
                mouse: true
            })
        );
        assert!(!p.is_open());
        p.open(&Prefs {
            theme: ThemeName::Clair,
            max_rows: 1,
            statement_timeout_s: 0,
            lock_timeout_s: 0,
            mouse: true,
        });
        p.on_key(key(KeyCode::Left));
        assert_eq!(p.on_key(key(KeyCode::Esc)), PrefsAction::Cancelled(ThemeName::Clair));
    }
}
