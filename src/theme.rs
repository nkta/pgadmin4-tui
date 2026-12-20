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
//! theme = "clair"          # moderne (défaut) | sombre | clair | contraste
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
use ratatui::style::{Color, Modifier};
use serde::Deserialize;

/// Thèmes prédéfinis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeName {
    /// Palette douce sur fond gris anthracite, accent doré, bordures arrondies.
    #[default]
    Moderne,
    /// Couleurs ANSI d'origine du terminal, bordures droites.
    Sombre,
    /// Pour un terminal à fond clair : textes clairs assombris, jaunes et cyans lisibles.
    Clair,
    /// Fond sombre, gris éclaircis pour un meilleur contraste.
    Contraste,
}

impl ThemeName {
    pub const ALL: [ThemeName; 4] =
        [ThemeName::Sombre, ThemeName::Clair, ThemeName::Contraste, ThemeName::Moderne];

    pub fn label(self) -> &'static str {
        match self {
            Self::Moderne => "moderne",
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
            .ok_or_else(|| {
                anyhow!("thème inconnu « {s} » (attendu : moderne, sombre, clair ou contraste)")
            })
    }

    /// Correspondances du thème prédéfini.
    fn base_map(self) -> Vec<(Color, Color)> {
        match self {
            Self::Moderne => modern::FG.to_vec(),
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
    /// Correspondances propres aux fonds (thème moderne : fond, surfaces, sélection).
    bg_map: HashMap<Color, Color>,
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
        Self::new(ThemeName::default())
    }
}

impl Theme {
    pub fn new(name: ThemeName) -> Self {
        let mut t =
            Theme { name, map: HashMap::new(), bg_map: HashMap::new(), overrides: Vec::new() };
        t.rebuild();
        t
    }

    fn rebuild(&mut self) {
        self.map = self.name.base_map().into_iter().collect();
        for (from, to) in &self.overrides {
            self.map.insert(*from, *to);
        }
        self.map.retain(|k, v| k != v);
        self.bg_map = if self.name == ThemeName::Moderne {
            modern::BG.iter().copied().collect()
        } else {
            HashMap::new()
        };
        for (from, to) in &self.overrides {
            if self.bg_map.contains_key(from) {
                self.bg_map.insert(*from, *to);
            }
        }
    }

    /// Construit un thème à partir du contenu TOML de `theme.toml`.
    pub fn from_toml(text: &str) -> Result<Self> {
        let file: ThemeFile = toml::from_str(text).context("theme.toml invalide")?;
        let name = match &file.theme {
            Some(n) => ThemeName::parse(n)?,
            None => ThemeName::default(),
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
        let mut theme = Theme { name, map: HashMap::new(), bg_map: HashMap::new(), overrides };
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

    /// Couleur affichée pour un fond.
    pub fn map_bg(&self, c: Color) -> Color {
        self.bg_map.get(&c).copied().unwrap_or_else(|| self.map_color(c))
    }

    /// Applique le thème à tout le tampon de l'écran.
    pub fn apply(&self, buf: &mut Buffer) {
        if self.name == ThemeName::Moderne {
            self.apply_modern(buf);
            return;
        }
        if self.map.is_empty() {
            return;
        }
        for cell in buf.content.iter_mut() {
            cell.fg = self.map_color(cell.fg);
            cell.bg = self.map_color(cell.bg);
        }
    }

    /// Thème moderne : couleurs, bordures arrondies et sélection en bandeau gris.
    ///
    /// Une suite d'au moins 3 cellules en vidéo inverse est une ligne sélectionnée : elle
    /// devient un bandeau `SELECTION` en gras. Une cellule isolée est un curseur : ses couleurs
    /// sont inversées explicitement.
    fn apply_modern(&self, buf: &mut Buffer) {
        let width = buf.area.width as usize;
        if width == 0 {
            return;
        }
        let mut done = vec![false; width];
        for row in buf.content.chunks_mut(width) {
            done.fill(false);
            let mut x = 0;
            while x < row.len() {
                if !row[x].modifier.contains(Modifier::REVERSED) {
                    x += 1;
                    continue;
                }
                let end = (x..row.len())
                    .find(|&i| !row[i].modifier.contains(Modifier::REVERSED))
                    .unwrap_or(row.len());
                let selection = end - x >= 3;
                for cell in &mut row[x..end] {
                    cell.modifier.remove(Modifier::REVERSED);
                    let (fg, bg) = (self.map_color(cell.fg), self.map_bg(cell.bg));
                    if selection {
                        cell.fg = match cell.fg {
                            Color::Reset | Color::White | Color::Gray | Color::Black => {
                                modern::SELECTION_FG
                            }
                            _ => fg,
                        };
                        cell.bg = modern::SELECTION_BG;
                        cell.modifier.insert(Modifier::BOLD);
                    } else {
                        cell.fg = if bg == Color::Reset { modern::BACKGROUND } else { bg };
                        cell.bg = if fg == Color::Reset { modern::TEXT } else { fg };
                    }
                }
                done[x..end].fill(true);
                x = end;
            }
            for (cell, _) in row.iter_mut().zip(&done).filter(|(_, d)| !**d) {
                let border = modern::rounded(cell);
                cell.fg = match (border, cell.fg) {
                    (true, Color::DarkGray | Color::Reset) => modern::BORDER,
                    _ => self.map_color(cell.fg),
                };
                cell.bg = self.map_bg(cell.bg);
            }
        }
    }
}

/// Palette du thème moderne (fond anthracite, accent doré).
mod modern {
    use ratatui::buffer::Cell;
    use ratatui::style::Color;

    pub const BACKGROUND: Color = Color::Rgb(30, 30, 30);
    pub const TEXT: Color = Color::Rgb(212, 212, 212);
    pub const SURFACE: Color = Color::Rgb(45, 45, 48);
    pub const ACCENT: Color = Color::Rgb(214, 170, 90);
    pub const BORDER: Color = Color::Rgb(68, 68, 72);
    pub const MUTED: Color = Color::Rgb(130, 130, 136);
    pub const SELECTION_BG: Color = Color::Rgb(58, 58, 62);
    pub const SELECTION_FG: Color = Color::Rgb(245, 245, 245);

    /// Premier plan.
    pub const FG: [(Color, Color); 18] = [
        (Color::Reset, TEXT),
        (Color::Black, BACKGROUND),
        (Color::White, Color::Rgb(235, 235, 235)),
        (Color::Gray, Color::Rgb(180, 180, 185)),
        (Color::DarkGray, MUTED),
        (Color::Cyan, ACCENT),
        (Color::LightCyan, Color::Rgb(156, 220, 254)),
        (Color::Yellow, Color::Rgb(230, 160, 80)),
        (Color::LightYellow, Color::Rgb(220, 200, 130)),
        (Color::Green, Color::Rgb(115, 195, 115)),
        (Color::LightGreen, Color::Rgb(181, 206, 168)),
        (Color::Red, Color::Rgb(240, 105, 90)),
        (Color::LightRed, Color::Rgb(240, 105, 90)),
        (Color::Magenta, Color::Rgb(185, 140, 250)),
        (Color::LightMagenta, Color::Rgb(197, 134, 192)),
        (Color::Blue, Color::Rgb(120, 170, 240)),
        (Color::LightBlue, Color::Rgb(120, 170, 240)),
        (Color::Indexed(8), MUTED),
    ];

    /// Fonds (prioritaires sur `FG`).
    pub const BG: [(Color, Color); 6] = [
        (Color::Reset, BACKGROUND),
        (Color::Black, BACKGROUND),
        (Color::DarkGray, SURFACE),
        (Color::Gray, SELECTION_BG),
        (Color::Blue, Color::Rgb(38, 79, 120)),
        (Color::Cyan, ACCENT),
    ];

    /// Remplace un trait de cadre épais, double ou droit par son équivalent fin arrondi.
    /// Renvoie vrai si la cellule est un trait de cadre.
    pub fn rounded(cell: &mut Cell) -> bool {
        let to = match cell.symbol() {
            "┏" | "┌" | "╔" => "╭",
            "┓" | "┐" | "╗" => "╮",
            "┗" | "└" | "╚" => "╰",
            "┛" | "┘" | "╝" => "╯",
            "━" | "═" => "─",
            "┃" | "║" => "│",
            "╭" | "╮" | "╰" | "╯" | "─" | "│" => return true,
            _ => return false,
        };
        cell.set_symbol(to);
        true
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
    fn sombre_identite() {
        assert_eq!(Theme::default().name, ThemeName::Moderne);
        let t = Theme::new(ThemeName::Sombre);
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
        let mut t = Theme::from_toml("theme = \"sombre\"\n[couleurs]\ncyan = \"red\"").unwrap();
        t.cycle();
        assert_eq!(t.name, ThemeName::Clair);
        assert_eq!(t.map_color(Color::Cyan), Color::Red);
        assert_eq!(t.map_color(Color::White), Color::Black);
        t.cycle();
        t.cycle();
        assert_eq!(t.name, ThemeName::Moderne);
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
    fn moderne_arrondit_et_surligne() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 6, 2));
        buf.set_string(0, 0, "┏━━┓", Style::default().fg(Color::Cyan));
        buf.set_string(0, 1, "abcd", Style::default().add_modifier(Modifier::REVERSED));
        buf.set_string(5, 1, "x", Style::default().add_modifier(Modifier::REVERSED));
        Theme::default().apply(&mut buf);
        assert_eq!(buf[(0, 0)].symbol(), "╭");
        assert_eq!(buf[(1, 0)].symbol(), "─");
        assert_eq!(buf[(0, 0)].fg, modern::ACCENT);
        // Ligne sélectionnée : bandeau gris, plus d'inversion.
        assert_eq!(buf[(1, 1)].bg, modern::SELECTION_BG);
        assert!(!buf[(1, 1)].modifier.contains(Modifier::REVERSED));
        // Curseur isolé : couleurs inversées explicitement.
        assert_eq!(buf[(5, 1)].bg, modern::TEXT);
        assert_eq!(buf[(5, 1)].fg, modern::BACKGROUND);
        assert_eq!(buf[(4, 1)].bg, modern::BACKGROUND);
    }

    #[test]
    fn fichier_absent_donne_le_defaut() {
        let (t, err) = Theme::load(Path::new("/nonexistent/theme.toml"));
        assert_eq!(t.name, ThemeName::Moderne);
        assert!(err.is_none());
    }
}
