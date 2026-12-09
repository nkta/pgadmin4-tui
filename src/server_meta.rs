//! Couleur visuelle et protection en lecture seule par serveur.
//!
//! Regroupe la logique pure (parsing/validation de couleur, contraste,
//! habillage de l'arbre, de l'éditeur et de la barre d'onglets, ainsi que le
//! garde-fou des actions d'écriture en mode `read_only = true`) afin de limiter
//! les modifications dans `app.rs` et `ui.rs`.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::config::Server;
use crate::transaction::{TxMode, TxState, TxStatus};

/// Palette de préréglages cyclables avec `Alt+←` / `Alt+→` dans la modale serveur.
pub const COLOR_PRESETS: &[&str] = &[
    "",
    "red",
    "orange",
    "yellow",
    "green",
    "cyan",
    "blue",
    "magenta",
    "pink",
    "teal",
];

/// Analyse une couleur exprimée par nom (français ou anglais) ou en hexadécimal (`#RGB` / `#RRGGBB`).
pub fn parse_color(raw: &str) -> Option<Color> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(hex) = trimmed.strip_prefix('#') {
        return parse_hex_color(hex);
    }

    let normalized: String = trimmed
        .to_lowercase()
        .chars()
        .map(|c| match c {
            '_' | ' ' => '-',
            'é' | 'è' | 'ê' => 'e',
            _ => c,
        })
        .collect();

    match normalized.as_str() {
        "red" | "rouge" => Some(Color::Red),
        "lightred" | "light-red" | "rouge-clair" => Some(Color::LightRed),
        "green" | "vert" | "verte" => Some(Color::Green),
        "lightgreen" | "light-green" | "vert-clair" => Some(Color::LightGreen),
        "yellow" | "jaune" => Some(Color::Yellow),
        "lightyellow" | "light-yellow" | "jaune-clair" => Some(Color::LightYellow),
        "blue" | "bleu" | "bleue" => Some(Color::Blue),
        "lightblue" | "light-blue" | "bleu-clair" => Some(Color::LightBlue),
        "magenta" | "purple" | "violet" | "violette" => Some(Color::Magenta),
        "lightmagenta" | "light-magenta" | "violet-clair" => Some(Color::LightMagenta),
        "cyan" | "turquoise" => Some(Color::Cyan),
        "lightcyan" | "light-cyan" | "cyan-clair" => Some(Color::LightCyan),
        "orange" | "amber" | "ambre" => Some(Color::Rgb(255, 165, 0)),
        "pink" | "rose" => Some(Color::Rgb(236, 72, 153)),
        "teal" | "sarcelle" => Some(Color::Rgb(20, 184, 166)),
        "white" | "blanc" | "blanche" => Some(Color::White),
        "gray" | "grey" | "gris" | "grise" => Some(Color::Gray),
        "darkgray" | "dark-gray" | "darkgrey" | "dark-grey" | "gris-fonce" => {
            Some(Color::DarkGray)
        }
        _ => None,
    }
}

fn parse_hex_color(hex: &str) -> Option<Color> {
    if !hex.is_ascii() {
        return None;
    }
    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(Color::Rgb(r, g, b))
        }
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()?;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()?;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()?;
            Some(Color::Rgb(r * 17, g * 17, b * 17))
        }
        _ => None,
    }
}

/// Valide la saisie du champ `color` dans la modale serveur.
/// Chaîne vide → `Ok(None)` ; nom reconnu ou `#RGB`/`#RRGGBB` → `Ok(Some(...))`.
pub fn validate_color(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if parse_color(trimmed).is_some() {
        Ok(Some(trimmed.to_string()))
    } else {
        Err(format!(
            "Couleur invalide « {trimmed} » (utilisez un nom comme red, orange, green, blue ou #RRGGBB)"
        ))
    }
}

/// Passe au préréglage de couleur suivant ou précédent.
pub fn cycle_color_preset(current: &str, forward: bool) -> &'static str {
    let cur = current.trim().to_lowercase();
    let idx = COLOR_PRESETS
        .iter()
        .position(|p| p.eq_ignore_ascii_case(&cur));
    match idx {
        Some(i) => {
            let len = COLOR_PRESETS.len();
            let next = if forward { (i + 1) % len } else { (i + len - 1) % len };
            COLOR_PRESETS[next]
        }
        None => {
            if forward {
                COLOR_PRESETS[1]
            } else {
                COLOR_PRESETS[COLOR_PRESETS.len() - 1]
            }
        }
    }
}

/// Retourne la couleur ratatui configurée pour un serveur, si présente et valide.
pub fn server_color(server: &Server) -> Option<Color> {
    server.color.as_deref().and_then(parse_color)
}

/// Choisit un avant-plan lisible (noir ou blanc) sur un fond coloré.
pub fn contrast_fg(bg: Color) -> Color {
    match bg {
        Color::Rgb(r, g, b) => {
            let luma = 0.299 * (r as f32) + 0.587 * (g as f32) + 0.114 * (b as f32);
            if luma >= 150.0 {
                Color::Black
            } else {
                Color::White
            }
        }
        Color::Red | Color::Blue | Color::Magenta | Color::DarkGray | Color::Black => Color::White,
        _ => Color::Black,
    }
}

/// Construit les spans d'affichage d'un nœud serveur dans l'arbre de gauche.
pub fn server_tree_spans(label: &str, server: Option<&Server>) -> Vec<Span<'static>> {
    let custom_color = server.and_then(server_color);
    let read_only = server.is_some_and(|s| s.read_only);

    let mut spans = Vec::with_capacity(3);
    if let Some(color) = custom_color {
        spans.push(Span::styled("🖧 ", Style::default().fg(color)));
        spans.push(Span::styled(
            label.to_string(),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::styled("🖧 ", Style::default().fg(Color::Yellow)));
        spans.push(Span::raw(label.to_string()));
    }

    if read_only {
        spans.push(Span::styled(
            " [RO]",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    }
    spans
}

/// Couleur de bordure de l'éditeur SQL, tenant compte de l'état de transaction et de la couleur serveur.
pub fn editor_border_color(tx: &TxState, focused: bool, server: Option<&Server>) -> Color {
    if matches!(tx.mode, TxMode::Manual) && matches!(tx.status, TxStatus::Open | TxStatus::Aborted)
    {
        return crate::transaction::editor_border_color(tx, focused);
    }
    if let Some(color) = server.and_then(server_color) {
        return color;
    }
    crate::transaction::editor_border_color(tx, focused)
}

/// Enrichit la ligne de titre de l'éditeur avec la couleur du serveur et le badge « LECTURE SEULE ».
pub fn decorate_editor_title(base_line: Line<'static>, server: Option<&Server>) -> Line<'static> {
    let color = server.and_then(server_color);
    let read_only = server.is_some_and(|s| s.read_only);
    if color.is_none() && !read_only {
        return base_line;
    }

    let mut spans = base_line.spans;
    if let Some(c) = color {
        if let Some(first) = spans.first_mut() {
            first.style = first.style.fg(c).add_modifier(Modifier::BOLD);
        }
        spans.insert(
            0,
            Span::styled(" ●", Style::default().fg(c).add_modifier(Modifier::BOLD)),
        );
    }

    if read_only {
        spans.push(Span::styled(
            " LECTURE SEULE ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(" "));
    }

    Line::from(spans)
}

/// Style de pastille d'onglet dans la barre d'onglets (et marqueur couleur optionnel pour un onglet inactif).
pub fn tab_pill_style(active: bool, server: Option<&Server>) -> (Style, Option<Span<'static>>) {
    match server.and_then(server_color) {
        Some(c) if active => (
            Style::default()
                .fg(contrast_fg(c))
                .bg(c)
                .add_modifier(Modifier::BOLD),
            None,
        ),
        Some(c) => (
            Style::default().fg(Color::White).bg(Color::DarkGray),
            Some(Span::styled(
                "● ",
                Style::default()
                    .fg(c)
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            )),
        ),
        None if active => (
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
            None,
        ),
        None => (Style::default().fg(Color::White).bg(Color::DarkGray), None),
    }
}

/// Actions d'écriture de l'interface bloquées lorsque le serveur est configuré en lecture seule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteAction {
    EditCell,
    InsertRow,
    DeleteRow,
    CreateObject,
    RenameObject,
    DropObject,
    ManageGrants,
    #[allow(dead_code)]
    Import,
    Restore,
    Maintenance,
    AlterObject,
}

impl WriteAction {
    /// Libellé français court utilisé dans le message de refus de la barre d'état.
    pub fn label(self) -> &'static str {
        match self {
            Self::EditCell => "édition de cellule",
            Self::InsertRow => "insertion de ligne",
            Self::DeleteRow => "suppression de ligne",
            Self::CreateObject => "création d'objet",
            Self::RenameObject => "renommage d'objet",
            Self::DropObject => "suppression d'objet",
            Self::ManageGrants => "modification des droits (GRANT/REVOKE)",
            Self::Import => "import",
            Self::Restore => "restauration",
            Self::Maintenance => "maintenance",
            Self::AlterObject => "modification d'objet",
        }
    }
}

/// Vérifie qu'une action d'écriture est autorisée sur ce serveur.
/// Retourne un message explicite pour la barre d'état si `server.read_only` est vrai.
pub fn check_write_allowed(server: &Server, action: WriteAction) -> Result<(), String> {
    if server.read_only {
        Err(format!(
            "Action refusée ({}) : le serveur « {} » est en lecture seule",
            action.label(),
            server.name
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::SslMode;

    fn sample_server(name: &str, color: Option<&str>, read_only: bool) -> Server {
        Server { group: None,
            name: name.into(),
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            password: None,
            dbname: "postgres".into(),
            sslmode: SslMode::Prefer,
            sslrootcert: None,
            sslcert: None,
            sslkey: None,
            pg_bin_dir: None,
            color: color.map(str::to_string),
            read_only,
            ssh_host: None,
            ssh_port: 22,
            ssh_user: None,
            ssh_key: None,
            ssh_password: None,
            ssh_key_passphrase: None,
        }
    }

    #[test]
    fn parse_color_accepts_named_en_and_fr_and_hex() {
        assert_eq!(parse_color("red"), Some(Color::Red));
        assert_eq!(parse_color("ROUGE"), Some(Color::Red));
        assert_eq!(parse_color("  green  "), Some(Color::Green));
        assert_eq!(parse_color("vert"), Some(Color::Green));
        assert_eq!(parse_color("orange"), Some(Color::Rgb(255, 165, 0)));
        assert_eq!(parse_color("ambre"), Some(Color::Rgb(255, 165, 0)));
        assert_eq!(parse_color("gris foncé"), Some(Color::DarkGray));
        assert_eq!(parse_color("light_blue"), Some(Color::LightBlue));
        assert_eq!(parse_color("#ff00aa"), Some(Color::Rgb(255, 0, 170)));
        assert_eq!(parse_color("#0F8"), Some(Color::Rgb(0, 255, 136)));
        assert_eq!(parse_color("#1E293B"), Some(Color::Rgb(30, 41, 59)));
    }

    #[test]
    fn parse_color_rejects_invalid_values() {
        assert_eq!(parse_color(""), None);
        assert_eq!(parse_color("   "), None);
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("#1234567"), None);
        assert_eq!(parse_color("#zzzzzz"), None);
        assert_eq!(parse_color("ff0000"), None);
        assert_eq!(parse_color("inconnue"), None);
        assert_eq!(parse_color("#ééé"), None);
    }

    #[test]
    fn validate_color_distinguishes_empty_valid_and_invalid() {
        assert_eq!(validate_color(""), Ok(None));
        assert_eq!(validate_color("   "), Ok(None));
        assert_eq!(validate_color(" #ef4444 "), Ok(Some("#ef4444".into())));
        assert_eq!(validate_color("red"), Ok(Some("red".into())));
        let err = validate_color("mauve-fluo").unwrap_err();
        assert!(err.contains("Couleur invalide"));
        assert!(err.contains("#RRGGBB"));
    }

    #[test]
    fn cycle_color_preset_wraps_both_ways() {
        assert_eq!(cycle_color_preset("", true), "red");
        assert_eq!(cycle_color_preset("red", true), "orange");
        assert_eq!(cycle_color_preset("red", false), "");
        assert_eq!(cycle_color_preset("", false), "teal");
        assert_eq!(cycle_color_preset("#123456", true), "red");
        assert_eq!(cycle_color_preset("#123456", false), "teal");
    }

    #[test]
    fn contrast_fg_chooses_readable_foreground() {
        assert_eq!(contrast_fg(Color::Red), Color::White);
        assert_eq!(contrast_fg(Color::Blue), Color::White);
        assert_eq!(contrast_fg(Color::Yellow), Color::Black);
        assert_eq!(contrast_fg(Color::Rgb(255, 255, 255)), Color::Black);
        assert_eq!(contrast_fg(Color::Rgb(15, 23, 42)), Color::White);
    }

    #[test]
    fn check_write_allowed_blocks_all_write_actions_on_read_only_server() {
        let rw = sample_server("dev", Some("green"), false);
        let ro = sample_server("prod", Some("red"), true);

        let all_actions = [
            WriteAction::EditCell,
            WriteAction::InsertRow,
            WriteAction::DeleteRow,
            WriteAction::CreateObject,
            WriteAction::RenameObject,
            WriteAction::DropObject,
            WriteAction::ManageGrants,
            WriteAction::Import,
            WriteAction::Restore,
        ];

        for action in all_actions {
            assert!(check_write_allowed(&rw, action).is_ok());
            let err = check_write_allowed(&ro, action).unwrap_err();
            assert!(err.contains("lecture seule"), "message inattendu : {err}");
            assert!(err.contains("prod"), "nom serveur manquant : {err}");
            assert!(err.contains(action.label()), "action manquante : {err}");
        }
    }

    #[test]
    fn decorate_editor_title_and_border_apply_color_and_read_only_badge() {
        let ro_prod = sample_server("prod", Some("#e11d48"), true);
        let base = Line::from(" Requête · prod ".to_string());
        let decorated = decorate_editor_title(base, Some(&ro_prod));
        let rendered: String = decorated.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(rendered.contains("LECTURE SEULE"));
        assert!(rendered.contains("Requête · prod"));
        assert_eq!(decorated.spans[0].style.fg, Some(Color::Rgb(225, 29, 72)));

        let tx_auto = TxState::default();
        assert_eq!(
            editor_border_color(&tx_auto, true, Some(&ro_prod)),
            Color::Rgb(225, 29, 72)
        );
        assert_eq!(
            editor_border_color(&tx_auto, false, Some(&ro_prod)),
            Color::Rgb(225, 29, 72)
        );

        let tree = server_tree_spans("prod", Some(&ro_prod));
        let tree_text: String = tree.iter().map(|s| s.content.as_ref()).collect();
        assert!(tree_text.contains("prod"));
        assert!(tree_text.contains("[RO]"));
        assert_eq!(tree[1].style.fg, Some(Color::Rgb(225, 29, 72)));
    }

    #[test]
    fn app_blocks_ui_write_actions_on_read_only_server_and_renders_badge() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        use crate::app::{App, Coll, Focus, Node, NodeKind};
        use crate::config::Config;
        use crate::db::QueryResult;

        let ro_srv = sample_server("prod-ro", Some("#e11d48"), true);
        let mut app = App::new(Config { servers: vec![ro_srv] }).unwrap();

        // Peuple un sous-arbre minimal : serveur -> base -> schéma -> dossier Tables -> table
        app.nodes.push(Node {
            kind: NodeKind::Database,
            label: "demo".into(),
            depth: 1,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: None,
            table: None,
            oid: Some(100),
        });
        app.nodes.push(Node {
            kind: NodeKind::Schema,
            label: "public".into(),
            depth: 2,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: Some("public".into()),
            table: None,
            oid: Some(200),
        });
        app.nodes.push(Node {
            kind: NodeKind::Folder(Coll::Tables),
            label: "Tables".into(),
            depth: 3,
            expanded: true,
            server: 0,
            db: Some("demo".into()),
            schema: Some("public".into()),
            table: None,
            oid: None,
        });
        app.nodes.push(Node {
            kind: NodeKind::Table,
            label: "clients".into(),
            depth: 4,
            expanded: false,
            server: 0,
            db: Some("demo".into()),
            schema: Some("public".into()),
            table: Some("clients".into()),
            oid: Some(300),
        });

        // Connecte l'onglet actif à prod-ro/demo et charge une table éditable
        app.tabs.active_mut().target = Some((0, "demo".into()));
        let cols = vec!["id".into(), "nom".into()];
        app.tabs.active_mut().result = QueryResult {
            columns: cols.clone(),
            rows: vec![vec![Some("1".into()), Some("Alice".into())]],
            message: "1 ligne".into(),
            truncated: false,
        };
        app.tabs.active_mut().edit.set_table_source(
            0,
            "demo".into(),
            "public".into(),
            "clients".into(),
            vec!["id".into()],
            &cols,
        );

        // 1) Rendu TUI : badge LECTURE SEULE visible + couleur serveur appliquée
        let backend = TestBackend::new(120, 32);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| crate::ui::draw(f, &mut app))
            .unwrap();
        let buf = terminal.backend().buffer();
        let all_text: String = (0..32)
            .map(|y| {
                (0..120)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all_text.contains("LECTURE SEULE"), "badge manquant dans :\n{all_text}");
        assert!(all_text.contains("[RO]"), "marqueur [RO] manquant dans l'arbre");

        // 2) Actions d'écriture dans la grille : e, D, a -> toutes refusées
        app.focus = Focus::Results;
        for (ch, expected) in [
            ('e', "édition de cellule"),
            ('D', "suppression de ligne"),
            ('a', "insertion de ligne"),
        ] {
            app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
            assert!(
                app.status.contains("lecture seule") && app.status.contains(expected),
                "touche '{ch}' : statut inattendu = {}",
                app.status
            );
            assert!(!app.tabs.active().edit.is_modal());
        }

        // 3) Actions d'écriture dans l'arbre :
        app.focus = Focus::Tree;

        // Restauration (R) sur la base (index 1)
        app.selected = 1;
        app.on_key(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::NONE));
        assert!(app.status.contains("restauration") && app.status.contains("lecture seule"));
        assert!(!app.backup.is_open());

        // Création (n) sur dossier Tables (index 3)
        app.selected = 3;
        app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(app.status.contains("création d'objet") && app.status.contains("lecture seule"));
        assert!(!app.forms.is_open());

        // Renommage (F2), Suppression (Suppr), GRANT (G) sur la table (index 4)
        app.selected = 4;
        app.on_key(KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE));
        assert!(app.status.contains("renommage d'objet") && app.status.contains("lecture seule"));
        assert!(!app.forms.is_open());

        app.on_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        assert!(app.status.contains("suppression d'objet") && app.status.contains("lecture seule"));
        assert!(!app.forms.is_open());

        app.on_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE));
        assert!(
            app.status.contains("modification des droits") && app.status.contains("lecture seule")
        );
        assert!(!app.grant.is_open());

        app.on_key(KeyEvent::new(KeyCode::Char('M'), KeyModifiers::NONE));
        assert!(app.status.contains("maintenance") && app.status.contains("lecture seule"));
        assert!(!app.maintenance.is_open());
    }

    /// Test d'intégration contre PostgreSQL 17 local (`localhost:55432`, base `demo`).
    /// Vérifie qu'une connexion ouverte avec `read_only = true` active bien
    /// `default_transaction_read_only = on` et fait échouer un `INSERT`.
    #[tokio::test]
    #[ignore = "nécessite PostgreSQL local sur localhost:55432 (postgres/postgres, base demo)"]
    async fn read_only_connection_rejects_insert_on_live_postgres() {
        let mut srv = sample_server("test-ro", Some("red"), false);
        srv.port = crate::testenv::port();
        srv.password = Some("postgres".into());
        srv.dbname = "demo".into();

        // Prépare un schéma dédié en lecture/écriture (jamais dans `ventes`).
        let rw_db = crate::db::Db::connect(&srv, "demo")
            .await
            .expect("connexion lecture/écriture vers localhost:55432/demo");
        rw_db
            .run(
                "CREATE SCHEMA IF NOT EXISTS test_serveurs_couleur; \
                 CREATE TABLE IF NOT EXISTS test_serveurs_couleur.ro_guard (id int);",
            )
            .await
            .expect("création du schéma/table de test");

        // Ouvre une seconde connexion en lecture seule.
        let mut ro_srv = srv.clone();
        ro_srv.read_only = true;
        let ro_db = crate::db::Db::connect(&ro_srv, "demo")
            .await
            .expect("connexion lecture seule vers localhost:55432/demo");

        // Vérifie le paramètre de session PostgreSQL.
        let setting = ro_db
            .run("SHOW default_transaction_read_only")
            .await
            .expect("SHOW default_transaction_read_only");
        assert_eq!(
            setting.rows.first().and_then(|r| r.first()).and_then(|v| v.as_deref()),
            Some("on")
        );

        // Un INSERT doit être rejeté par PostgreSQL (SQLSTATE 25006 read_only_sql_transaction).
        let err = ro_db
            .run("INSERT INTO test_serveurs_couleur.ro_guard (id) VALUES (1)")
            .await
            .expect_err("INSERT doit échouer sur une connexion read_only = true");
        let msg = format!("{err:#}").to_lowercase();
        assert!(
            msg.contains("read-only") || msg.contains("lecture seule") || msg.contains("25006"),
            "erreur inattendue : {msg}"
        );

        // Nettoyage du schéma de test.
        let _ = rw_db
            .run("DROP SCHEMA IF EXISTS test_serveurs_couleur CASCADE")
            .await;
    }
}
