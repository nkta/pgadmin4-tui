//! Raccourcis personnalisés.
//!
//! Fichier `~/.config/pgadmin4-tui/keys.toml` (facultatif, `XDG_CONFIG_HOME` respecté).
//! Chaque ligne associe une **touche tapée** à la **touche d'origine** qu'elle remplace :
//!
//! ```toml
//! [raccourcis]
//! "ctrl+e" = "f5"        # Ctrl+E exécute la requête, comme F5
//! "alt+h" = "f3"         # Alt+H ouvre l'historique
//! "f6" = "ctrl+t"        # F6 ouvre un nouvel onglet
//! ```
//!
//! La traduction est faite avant tout traitement : elle vaut partout (arbre, éditeur, modales).
//! La touche d'origine reste utilisable. Pour ne pas gêner la saisie, une touche tapée ne peut
//! pas être un simple caractère (`a`, `Maj+A`, `5`…) : il faut `ctrl`, `alt`, ou une touche
//! spéciale (`f1`..`f12`, `insert`…).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use serde::Deserialize;

/// Une touche avec ses modificateurs (sans la touche Maj pour les caractères).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeySpec {
    pub code: KeyCode,
    pub mods: KeyModifiers,
}

impl KeySpec {
    /// Forme normalisée d'un événement clavier : pour un caractère, Maj est déjà portée par
    /// le caractère lui-même (`A`), on l'ignore donc.
    pub(crate) fn from_event(key: &KeyEvent) -> Self {
        let mut mods =
            key.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
        let code = match key.code {
            KeyCode::Char(c) => {
                mods.remove(KeyModifiers::SHIFT);
                // Les terminaux envoient Ctrl+A en minuscule ou majuscule selon les cas.
                if mods.contains(KeyModifiers::CONTROL) {
                    KeyCode::Char(c.to_ascii_lowercase())
                } else {
                    KeyCode::Char(c)
                }
            }
            KeyCode::BackTab => {
                mods.remove(KeyModifiers::SHIFT);
                KeyCode::BackTab
            }
            c => c,
        };
        KeySpec { code, mods }
    }

    fn to_event(self) -> KeyEvent {
        let mut mods = self.mods;
        if let KeyCode::Char(c) = self.code
            && c.is_ascii_uppercase()
        {
            mods.insert(KeyModifiers::SHIFT);
        }
        if self.code == KeyCode::BackTab {
            mods.insert(KeyModifiers::SHIFT);
        }
        KeyEvent {
            code: self.code,
            modifiers: mods,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    /// Simple caractère tapé sans Ctrl ni Alt : interdit comme touche tapée.
    fn is_plain_char(&self) -> bool {
        matches!(self.code, KeyCode::Char(_))
            && !self.mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    }

    /// Texte lisible : `Ctrl+Alt+F5`, `Alt+x`…
    pub fn display(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.mods.contains(KeyModifiers::CONTROL) {
            parts.push("Ctrl".into());
        }
        if self.mods.contains(KeyModifiers::ALT) {
            parts.push("Alt".into());
        }
        if self.mods.contains(KeyModifiers::SHIFT) {
            parts.push("Maj".into());
        }
        parts.push(match self.code {
            KeyCode::Char(' ') => "Espace".into(),
            // Avec Ctrl, la casse est ignorée : on affiche la majuscule (`Ctrl+E`).
            KeyCode::Char(c) if self.mods.contains(KeyModifiers::CONTROL) => {
                c.to_uppercase().to_string()
            }
            KeyCode::Char(c) => c.to_string(),
            KeyCode::F(n) => format!("F{n}"),
            KeyCode::Enter => "Entrée".into(),
            KeyCode::Esc => "Échap".into(),
            KeyCode::Tab => "Tab".into(),
            KeyCode::BackTab => "Maj+Tab".into(),
            KeyCode::Backspace => "Retour".into(),
            KeyCode::Delete => "Suppr".into(),
            KeyCode::Insert => "Inser".into(),
            KeyCode::Home => "Début".into(),
            KeyCode::End => "Fin".into(),
            KeyCode::PageUp => "PageUp".into(),
            KeyCode::PageDown => "PageDown".into(),
            KeyCode::Up => "↑".into(),
            KeyCode::Down => "↓".into(),
            KeyCode::Left => "←".into(),
            KeyCode::Right => "→".into(),
            other => format!("{other:?}"),
        });
        parts.join("+")
    }
}

/// Lit une touche : `ctrl+e`, `alt+shift+f`, `f5`, `ctrl+pagedown`, `enter`, `x`…
pub fn parse_key(s: &str) -> Result<KeySpec> {
    let raw = s.trim();
    if raw.is_empty() {
        bail!("touche vide");
    }
    // Le dernier segment est la touche ; « ctrl++ » désigne la touche « + ».
    let (mods_part, key_part) = match raw.strip_suffix("++") {
        Some(prefix) => (prefix, "+"),
        None => match raw.rfind('+') {
            Some(i) if i + 1 < raw.len() => (&raw[..i], &raw[i + 1..]),
            _ => ("", raw),
        },
    };
    let mut mods = KeyModifiers::NONE;
    for m in mods_part.split('+').filter(|m| !m.is_empty()) {
        match m.trim().to_lowercase().as_str() {
            "ctrl" | "control" | "c" => mods.insert(KeyModifiers::CONTROL),
            "alt" | "meta" | "m" => mods.insert(KeyModifiers::ALT),
            "shift" | "maj" | "s" => mods.insert(KeyModifiers::SHIFT),
            other => bail!("modificateur inconnu « {other} » dans « {raw} »"),
        }
    }
    let lower = key_part.to_lowercase();
    let code = match lower.as_str() {
        "enter" | "entrée" | "entree" | "return" => KeyCode::Enter,
        "esc" | "escape" | "échap" | "echap" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "backtab" => KeyCode::BackTab,
        "backspace" | "retour" => KeyCode::Backspace,
        "delete" | "del" | "suppr" => KeyCode::Delete,
        "insert" | "ins" | "inser" => KeyCode::Insert,
        "home" | "début" | "debut" => KeyCode::Home,
        "end" | "fin" => KeyCode::End,
        "pageup" | "pgup" => KeyCode::PageUp,
        "pagedown" | "pgdn" | "pgdown" => KeyCode::PageDown,
        "up" | "haut" => KeyCode::Up,
        "down" | "bas" => KeyCode::Down,
        "left" | "gauche" => KeyCode::Left,
        "right" | "droite" => KeyCode::Right,
        "space" | "espace" => KeyCode::Char(' '),
        f if f.len() >= 2 && f.starts_with('f') && f[1..].chars().all(|c| c.is_ascii_digit()) => {
            let n: u8 = f[1..]
                .parse()
                .map_err(|_| anyhow!("touche de fonction invalide « {key_part} »"))?;
            if !(1..=24).contains(&n) {
                bail!("touche de fonction invalide « {key_part} »");
            }
            KeyCode::F(n)
        }
        _ => {
            let mut chars = key_part.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => {
                    // Maj+lettre = la majuscule ; avec Ctrl, la casse est normalisée en minuscule.
                    if mods.contains(KeyModifiers::SHIFT)
                        && c.is_alphabetic()
                        && !mods.contains(KeyModifiers::CONTROL)
                    {
                        mods.remove(KeyModifiers::SHIFT);
                        KeyCode::Char(c.to_uppercase().next().unwrap_or(c))
                    } else if mods.contains(KeyModifiers::CONTROL) {
                        KeyCode::Char(c.to_ascii_lowercase())
                    } else {
                        KeyCode::Char(c)
                    }
                }
                _ => bail!("touche inconnue « {key_part} »"),
            }
        }
    };
    if matches!(code, KeyCode::Char(_)) && !mods.contains(KeyModifiers::CONTROL) {
        mods.remove(KeyModifiers::SHIFT);
    }
    Ok(KeySpec { code, mods })
}

#[derive(Debug, Default, Deserialize)]
struct KeysFile {
    #[serde(default)]
    raccourcis: HashMap<String, String>,
}

/// Table des raccourcis personnalisés : touche tapée → touche d'origine.
#[derive(Debug, Clone, Default)]
pub struct Keymap {
    map: HashMap<KeySpec, KeySpec>,
}

impl Keymap {
    pub fn from_toml(text: &str) -> Result<Self> {
        let file: KeysFile = toml::from_str(text).context("keys.toml invalide")?;
        let mut entries: Vec<_> = file.raccourcis.into_iter().collect();
        entries.sort();
        let mut map = HashMap::new();
        for (from, to) in entries {
            let f = parse_key(&from).with_context(|| format!("[raccourcis] « {from} »"))?;
            let t = parse_key(&to).with_context(|| format!("[raccourcis] valeur de « {from} »"))?;
            if f.is_plain_char() {
                bail!(
                    "[raccourcis] « {from} » : un simple caractère gênerait la saisie, utilise ctrl+, alt+ ou une touche spéciale"
                );
            }
            if f != t {
                map.insert(f, t);
            }
        }
        Ok(Keymap { map })
    }

    /// Charge `keys.toml` s'il existe. En cas d'erreur, aucun raccourci et le message.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match Self::from_toml(&text) {
                Ok(k) => (k, None),
                Err(e) => (Self::default(), Some(format!("Raccourcis ignorés : {e:#}"))),
            },
            Err(_) => (Self::default(), None),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Paires lisibles « touche tapée → touche d'origine », triées.
    pub fn entries(&self) -> Vec<(String, String)> {
        let mut v: Vec<_> = self.map.iter().map(|(f, t)| (f.display(), t.display())).collect();
        v.sort();
        v
    }

    /// Traduit une touche tapée. Les touches non personnalisées passent telles quelles.
    pub fn translate(&self, key: KeyEvent) -> KeyEvent {
        if self.is_empty() {
            return key;
        }
        match self.map.get(&KeySpec::from_event(&key)) {
            Some(target) => {
                let mut ev = target.to_event();
                ev.kind = key.kind;
                ev
            }
            None => key,
        }
    }
}

/// Chemin de `keys.toml` (`~/.config/pgadmin4-tui/keys.toml`).
pub fn default_path() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("pgadmin4-tui").join("keys.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn analyse_des_touches() {
        assert_eq!(
            parse_key("ctrl+e").unwrap(),
            KeySpec { code: KeyCode::Char('e'), mods: KeyModifiers::CONTROL }
        );
        assert_eq!(
            parse_key("Ctrl+E").unwrap(),
            KeySpec { code: KeyCode::Char('e'), mods: KeyModifiers::CONTROL }
        );
        assert_eq!(
            parse_key("F5").unwrap(),
            KeySpec { code: KeyCode::F(5), mods: KeyModifiers::NONE }
        );
        assert_eq!(
            parse_key("alt+shift+f").unwrap(),
            KeySpec { code: KeyCode::Char('F'), mods: KeyModifiers::ALT }
        );
        assert_eq!(
            parse_key("ctrl+pagedown").unwrap(),
            KeySpec { code: KeyCode::PageDown, mods: KeyModifiers::CONTROL }
        );
        assert_eq!(
            parse_key("ctrl++").unwrap(),
            KeySpec { code: KeyCode::Char('+'), mods: KeyModifiers::CONTROL }
        );
        assert_eq!(parse_key("S").unwrap().code, KeyCode::Char('S'));
        assert!(parse_key("hyper+x").is_err());
        assert!(parse_key("f99").is_err());
        assert!(parse_key("foo").is_err());
    }

    #[test]
    fn traduction() {
        let km = Keymap::from_toml(
            "[raccourcis]\n\"ctrl+e\" = \"f5\"\n\"f6\" = \"ctrl+t\"\n\"alt+s\" = \"S\"\n",
        )
        .unwrap();
        let out = km.translate(ev(KeyCode::Char('e'), KeyModifiers::CONTROL));
        assert_eq!((out.code, out.modifiers), (KeyCode::F(5), KeyModifiers::NONE));
        // Certains terminaux envoient la majuscule avec Ctrl.
        let out = km.translate(ev(KeyCode::Char('E'), KeyModifiers::CONTROL | KeyModifiers::SHIFT));
        assert_eq!(out.code, KeyCode::F(5));
        let out = km.translate(ev(KeyCode::F(6), KeyModifiers::NONE));
        assert_eq!((out.code, out.modifiers), (KeyCode::Char('t'), KeyModifiers::CONTROL));
        let out = km.translate(ev(KeyCode::Char('s'), KeyModifiers::ALT));
        assert_eq!((out.code, out.modifiers), (KeyCode::Char('S'), KeyModifiers::SHIFT));
        // Touche non personnalisée : inchangée.
        let k = ev(KeyCode::Char('x'), KeyModifiers::NONE);
        assert_eq!(km.translate(k), k);
    }

    #[test]
    fn caractere_simple_refuse() {
        let e = Keymap::from_toml("[raccourcis]\n\"x\" = \"f5\"").unwrap_err();
        assert!(format!("{e:#}").contains("simple caractère"));
        let e = Keymap::from_toml("[raccourcis]\n\"shift+x\" = \"f5\"").unwrap_err();
        assert!(format!("{e:#}").contains("simple caractère"));
        // Mais un caractère reste possible comme touche d'origine.
        assert!(Keymap::from_toml("[raccourcis]\n\"alt+p\" = \"p\"").is_ok());
    }

    #[test]
    fn affichage_et_entrees() {
        let km =
            Keymap::from_toml("[raccourcis]\n\"ctrl+e\" = \"f5\"\n\"f6\" = \"ctrl+t\"\n").unwrap();
        assert_eq!(
            km.entries(),
            vec![("Ctrl+E".into(), "F5".into()), ("F6".into(), "Ctrl+T".into())]
        );
    }

    #[test]
    fn fichier_absent_ou_invalide() {
        let (km, err) = Keymap::load(Path::new("/nonexistent/keys.toml"));
        assert!(km.is_empty() && err.is_none());
        assert!(Keymap::from_toml("[raccourcis]\n\"ctrl+e\" = 5").is_err());
    }
}
