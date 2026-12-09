//! Thèmes de couleurs.
//!
//! Tout le code de dessin utilise les 16 couleurs ANSI nommées (`Color::Cyan`, `Color::DarkGray`…).
//! Plutôt que de modifier chaque appel, un thème est une **table de correspondance** appliquée
//! au tampon de l'écran juste avant l'affichage : chaque couleur de premier plan et de fond
//! est remplacée par sa couleur de thème.
//!
//! Fichier `~/.config/pgadmin4-tui/theme.toml` (facultatif, `XDG_CONFIG_HOME` respecté) :
//!
//! ```toml
//! theme = "clair"          # sombre (défaut) | clair | contraste
//!
//! [couleurs]               # remplacements appliqués après le thème
//! cyan = "#00afaf"
//! dark_gray = "gray"
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use serde::Deserialize;

/// Thèmes prédéfinis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeName {
    /// Couleurs d'origine, pensées pour un terminal à fond sombre.
    #[default]
    Sombre,
    /// Pour un terminal à fond clair : textes clairs assombris, jaunes et cyans lisibles.
    Clair,
    /// Fond sombre, gris éclaircis pour un meilleur contraste.
    Contraste,
}

impl ThemeName {
    pub const ALL: [ThemeName; 3] = [ThemeName::Sombre, ThemeName::Clair, ThemeName::Contraste];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sombre => "sombre",
            Self::Clair => "clair",
            Self::Contraste => "contraste",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim().to_lowercase();
        Self::ALL
            .into_iter()
            .find(|t| {
                t.label() == s
                    || (s == "dark" && *t == Self::Sombre)
                    || (s == "light" && *t == Self::Clair)
            })
            .ok_or_else(|| anyhow!("thème inconnu « {s} » (attendu : sombre, clair ou contraste)"))
    }

    /// Correspondances du thème prédéfini.
    fn base_map(self) -> Vec<(Color, Color)> {
        match self {
            Self::Sombre => Vec::new(),
            Self::Clair => vec![
                (Color::White, Color::Black),
                (Color::Black, Color::White),
                (Color::Gray, Color::Rgb(68, 68, 68)),
                (Color::DarkGray, Color::Rgb(128, 128, 128)),
                (Color::Yellow, Color::Rgb(160, 110, 0)),
                (Color::LightYellow, Color::Rgb(135, 95, 0)),
                (Color::Cyan, Color::Rgb(0, 115, 160)),
                (Color::LightCyan, Color::Rgb(0, 95, 135)),
                (Color::Green, Color::Rgb(0, 128, 0)),
                (Color::LightGreen, Color::Rgb(0, 105, 0)),
                (Color::LightRed, Color::Rgb(175, 0, 0)),
                (Color::Magenta, Color::Rgb(135, 0, 135)),
                (Color::LightMagenta, Color::Rgb(135, 0, 175)),
                (Color::LightBlue, Color::Blue),
            ],
            Self::Contraste => vec![
                (Color::DarkGray, Color::Gray),
                (Color::Gray, Color::White),
                (Color::Blue, Color::LightBlue),
            ],
        }
    }
}

/// Contenu du fichier `theme.toml`.
#[derive(Debug, Default, Deserialize)]
struct ThemeFile {
    theme: Option<String>,
    #[serde(default)]
    couleurs: HashMap<String, String>,
}

/// Thème actif : nom et table de correspondance des couleurs.
#[derive(Debug, Clone)]
pub struct Theme {
    pub name: ThemeName,
    map: HashMap<Color, Color>,
    /// Remplacements de l'utilisateur, réappliqués après chaque changement de thème.
    overrides: Vec<(Color, Color)>,
}

/// Lit une couleur : nom ANSI (`cyan`, `dark_gray`, `light-red`…), `#rrggbb` ou indice `0`..`255`.
pub fn parse_color(s: &str) -> Result<Color> {
    let norm = s.trim().to_lowercase().replace(['_', '-', ' '], "");
    let norm = match norm.as_str() {
        "grey" => "gray".to_string(),
        "darkgrey" => "darkgray".to_string(),
        _ => norm,
    };
    Color::from_str(&norm).map_err(|_| anyhow!("couleur invalide « {s} »"))
}

impl Default for Theme {
    fn default() -> Self {
        Self::new(ThemeName::Sombre)
    }
}

impl Theme {
    pub fn new(name: ThemeName) -> Self {
        let mut t = Theme { name, map: HashMap::new(), overrides: Vec::new() };
        t.rebuild();
        t
    }

    fn rebuild(&mut self) {
        self.map = self.name.base_map().into_iter().collect();
        for (from, to) in &self.overrides {
            self.map.insert(*from, *to);
        }
        self.map.retain(|k, v| k != v);
    }

    /// Construit un thème à partir du contenu TOML de `theme.toml`.
    pub fn from_toml(text: &str) -> Result<Self> {
        let file: ThemeFile = toml::from_str(text).context("theme.toml invalide")?;
        let name = match &file.theme {
            Some(n) => ThemeName::parse(n)?,
            None => ThemeName::Sombre,
        };
        let mut overrides = Vec::new();
        let mut keys: Vec<_> = file.couleurs.iter().collect();
        keys.sort();
        for (from, to) in keys {
            let f = parse_color(from).with_context(|| format!("[couleurs] clé « {from} »"))?;
            let t = parse_color(to).with_context(|| format!("[couleurs] valeur de « {from} »"))?;
            if f == Color::Reset {
                bail!("[couleurs] « reset » ne peut pas être remplacé");
            }
            overrides.push((f, t));
        }
        let mut theme = Theme { name, map: HashMap::new(), overrides };
        theme.rebuild();
        Ok(theme)
    }

    /// Charge `theme.toml` s'il existe. En cas d'erreur, renvoie le thème par défaut et le message.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match Self::from_toml(&text) {
                Ok(t) => (t, None),
                Err(e) => (Self::default(), Some(format!("Thème ignoré : {e:#}"))),
            },
            Err(_) => (Self::default(), None),
        }
    }

    /// Choisit un thème prédéfini (les remplacements de l'utilisateur sont conservés).
    pub fn set_name(&mut self, name: ThemeName) {
        self.name = name;
        self.rebuild();
    }

    /// Passe au thème prédéfini suivant (les remplacements de l'utilisateur sont conservés).
    pub fn cycle(&mut self) {
        let i = ThemeName::ALL.iter().position(|t| *t == self.name).unwrap_or(0);
        self.name = ThemeName::ALL[(i + 1) % ThemeName::ALL.len()];
        self.rebuild();
    }

    /// Couleur affichée pour une couleur de dessin.
    pub fn map_color(&self, c: Color) -> Color {
        self.map.get(&c).copied().unwrap_or(c)
    }

    /// Applique le thème à tout le tampon de l'écran.
    pub fn apply(&self, buf: &mut Buffer) {
        if self.map.is_empty() {
            return;
        }
        for cell in buf.content.iter_mut() {
            cell.fg = self.map_color(cell.fg);
            cell.bg = self.map_color(cell.bg);
        }
    }
}

/// Chemin de `theme.toml` (`~/.config/pgadmin4-tui/theme.toml`).
pub fn default_path() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("pgadmin4-tui").join("theme.toml")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;
    use ratatui::style::Style;

    #[test]
    fn defaut_sombre_identite() {
        let t = Theme::default();
        assert_eq!(t.name, ThemeName::Sombre);
        assert_eq!(t.map_color(Color::Cyan), Color::Cyan);
        assert_eq!(t.map_color(Color::White), Color::White);
    }

    #[test]
    fn theme_clair_inverse_blanc_et_noir() {
        let t = Theme::from_toml("theme = \"clair\"").unwrap();
        assert_eq!(t.name, ThemeName::Clair);
        assert_eq!(t.map_color(Color::White), Color::Black);
        assert_eq!(t.map_color(Color::Black), Color::White);
        assert_eq!(t.map_color(Color::Reset), Color::Reset);
        assert_eq!(t.map_color(Color::Rgb(1, 2, 3)), Color::Rgb(1, 2, 3));
    }

    #[test]
    fn remplacements_utilisateur() {
        let t = Theme::from_toml(
            "theme = \"contraste\"\n[couleurs]\ncyan = \"#00afaf\"\ndark_gray = \"light-blue\"\nred = \"196\"\n",
        )
        .unwrap();
        assert_eq!(t.map_color(Color::Cyan), Color::Rgb(0, 0xaf, 0xaf));
        // Le remplacement de l'utilisateur l'emporte sur le thème.
        assert_eq!(t.map_color(Color::DarkGray), Color::LightBlue);
        assert_eq!(t.map_color(Color::Red), Color::Indexed(196));
        assert_eq!(t.map_color(Color::Gray), Color::White);
    }

    #[test]
    fn erreurs_lisibles() {
        let e = Theme::from_toml("theme = \"rose\"").unwrap_err();
        assert!(format!("{e:#}").contains("thème inconnu"));
        let e = Theme::from_toml("[couleurs]\ncyann = \"red\"").unwrap_err();
        assert!(format!("{e:#}").contains("cyann"));
        let e = Theme::from_toml("[couleurs]\nreset = \"red\"").unwrap_err();
        assert!(format!("{e:#}").contains("reset"));
    }

    #[test]
    fn noms_de_couleurs_souples() {
        assert_eq!(parse_color("dark_grey").unwrap(), Color::DarkGray);
        assert_eq!(parse_color("Light-Red").unwrap(), Color::LightRed);
        assert_eq!(parse_color("#FF0000").unwrap(), Color::Rgb(255, 0, 0));
    }

    #[test]
    fn cycle_conserve_les_remplacements() {
        let mut t = Theme::from_toml("[couleurs]\ncyan = \"red\"").unwrap();
        t.cycle();
        assert_eq!(t.name, ThemeName::Clair);
        assert_eq!(t.map_color(Color::Cyan), Color::Red);
        assert_eq!(t.map_color(Color::White), Color::Black);
        t.cycle();
        t.cycle();
        assert_eq!(t.name, ThemeName::Sombre);
        assert_eq!(t.map_color(Color::White), Color::White);
    }

    #[test]
    fn apply_sur_le_tampon() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 3, 1));
        buf.set_string(0, 0, "abc", Style::default().fg(Color::White).bg(Color::Black));
        Theme::new(ThemeName::Clair).apply(&mut buf);
        let cell = &buf.content[1];
        assert_eq!(cell.fg, Color::Black);
        assert_eq!(cell.bg, Color::White);
        assert_eq!(cell.symbol(), "b");
    }

    #[test]
    fn fichier_absent_donne_le_defaut() {
        let (t, err) = Theme::load(Path::new("/nonexistent/theme.toml"));
        assert_eq!(t.name, ThemeName::Sombre);
        assert!(err.is_none());
    }
}
