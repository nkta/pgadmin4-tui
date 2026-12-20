//! Tests de bout en bout : le vrai binaire tourne dans un pseudo-terminal.
//!
//! - Les touches arrivent comme d'un clavier (séquences d'échappement).
//! - L'écran est reconstitué par un émulateur de terminal (`vt100`).
//! - Chaque test a son propre dossier de config (`HOME`, `XDG_CONFIG_HOME`).
//!
//! Sans PostgreSQL : `cargo test --test e2e`.
//! Avec PostgreSQL (tests `#[ignore]`) : `cargo test --test e2e -- --ignored --test-threads=1`,
//! port choisi par `PGTUI_TEST_PORT` (55432 par défaut), base `demo`
//! de `tests/fixtures/demo.sql`. Les tests créent et suppriment le schéma `e2e`.

mod tui;

use std::process::Command;

use tui::{TempDir, Tui, key, pg_bin_dir, pg_config, sql, sql_in, sql_value};

const BIN: &str = env!("CARGO_BIN_EXE_pgadmin4-tui");

/// Recrée le schéma `e2e` avec une table `e2e.notes` (clé primaire, 2 lignes).
fn reset_schema() {
    sql("DROP SCHEMA IF EXISTS e2e CASCADE;
         CREATE SCHEMA e2e;
         CREATE TABLE e2e.notes (id int PRIMARY KEY, texte text);
         INSERT INTO e2e.notes VALUES (1, 'premiere'), (2, 'seconde');");
}

/// Lance l'application, se connecte et attend la liste des bases.
fn connected() -> Tui {
    let mut t = Tui::start_pg();
    t.wait_for("🖧 pg");
    t.send(key::ENTER);
    t.wait_for("PG ");
    t.wait_for("demo");
    t
}

// ---------- Sans PostgreSQL ----------

#[test]
fn version_et_aide() {
    let out = Command::new(BIN).arg("--version").output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("pgadmin4-tui {}", env!("CARGO_PKG_VERSION"))
    );
    let out = Command::new(BIN).arg("--help").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Usage :"));
}

#[test]
fn option_inconnue_refusee() {
    let out = Command::new(BIN).arg("--nimporte").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Option inconnue : --nimporte"));
}

#[test]
fn premier_lancement_cree_la_config_puis_quitte_proprement() {
    let dir = tui::TempDir::new();
    let config = dir.path().join("config/pgadmin4-tui/config.toml");
    let mut t = Tui::start_in(dir);
    t.wait_for("🖧 local");
    assert!(config.exists(), "config.toml d'exemple non créé");
    assert!(std::fs::read_to_string(&config).unwrap().contains("[[servers]]"));
    t.send("q");
    assert_eq!(t.wait_exit(), 0);
    let raw = t.raw();
    let has = |seq: &[u8]| raw.windows(seq.len()).any(|w| w == seq);
    assert!(has(b"\x1b[?1049h"), "écran alternatif non activé");
    assert!(has(b"\x1b[?1049l"), "écran alternatif non rendu au terminal");
    assert!(has(b"\x1b[?2004l"), "collage entre crochets non désactivé");
    assert!(has(b"\x1b[?1000h"), "souris non captée par défaut");
    assert!(has(b"\x1b[?1000l"), "capture de la souris non rendue au terminal");
}

#[test]
fn aide_f1_puis_retour() {
    let mut t = Tui::start_in(tui::TempDir::new());
    t.wait_for("🖧 local");
    t.send(key::F1);
    t.wait_for("Aide");
    t.send(key::ESC);
    t.wait_gone("Aide");
    t.wait_for("Navigateur");
}

// ---------- Avec PostgreSQL ----------

#[test]
#[ignore = "PostgreSQL requis"]
fn requete_f5_affiche_le_resultat() {
    let mut t = connected();
    t.focus("Requête");
    t.type_text("select 40 + 2 as reponse");
    t.send(key::F5);
    t.wait_for("reponse");
    t.wait_for("42");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn collage_dans_l_editeur() {
    let mut t = connected();
    t.focus("Requête");
    t.paste("select 'texte colle' as origine,\n       2 as deux");
    t.wait_for("2 as deux");
    t.send(key::F5);
    t.wait_for("texte colle");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn arbre_proprietes_et_ddl() {
    let mut t = connected();
    t.open_tree(&["demo", "ventes", "Tables", "clients"]);
    t.send("s");
    t.wait_for("CREATE TABLE");
    println!("{:?}", t.selected_tree_line());
    t.send("p");
    t.wait_for("Propriété");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn edition_d_une_cellule() {
    reset_schema();
    let mut t = connected();
    t.open_tree(&["demo", "e2e", "Tables", "notes"]);
    t.send(key::ENTER);
    t.wait_for("modifiable");
    t.wait_for("premiere");
    t.focus("Résultats");
    t.send(key::RIGHT);
    t.send("e");
    for _ in 0..12 {
        t.send(key::BACKSPACE);
    }
    t.type_text("modifiee");
    t.send(key::ENTER);
    t.wait_for("modifiee");
    assert_eq!(sql_value("SELECT texte FROM e2e.notes WHERE id = 1").as_deref(), Some("modifiee"));
}

#[test]
#[ignore = "PostgreSQL requis"]
fn creation_de_table_puis_modification_f4() {
    reset_schema();
    let mut t = connected();
    t.open_tree(&["demo", "e2e", "Tables"]);
    t.send("n");
    t.wait_for("Nouvelle table");
    t.type_text("taches");
    t.send(key::TAB); // commentaire
    t.send(key::TAB); // nom de colonne
    t.type_text("id");
    t.send(key::TAB); // type
    t.type_text("integer");
    t.send(key::TAB); // NOT NULL
    t.send(key::TAB); // PK
    t.send(" ");
    t.wait_for("PRIMARY KEY (id)");
    t.send(key::CTRL_S);
    t.wait_gone("Nouvelle table");
    assert_eq!(sql_value("SELECT to_regclass('e2e.taches')::text").as_deref(), Some("e2e.taches"));
    t.wait_for("▦ taches"); // l'arbre se rafraîchit après la création
    t.select_tree("taches");
    t.send(key::F4);
    t.wait_for("Propriétés de la table · e2e.taches");
    t.wait_for("Aucun changement");
    for _ in 0..4 {
        t.send(key::DOWN); // Propriétaire, Schéma, Tablespace, Commentaire
    }
    t.type_text("Liste des taches");
    t.wait_for("COMMENT ON TABLE e2e.taches");
    t.send(key::CTRL_S);
    t.wait_gone("Propriétés de la table");
    assert_eq!(
        sql_value("SELECT obj_description('e2e.taches'::regclass)").as_deref(),
        Some("Liste des taches")
    );
}

#[test]
#[ignore = "PostgreSQL requis"]
fn export_csv_des_resultats() {
    let mut t = connected();
    t.focus("Requête");
    t.type_text("select n, 'ligne ' || n as libelle from generate_series(1, 3) n;");
    // Le « ; » final : Tab après un mot partiel lancerait la complétion.
    t.send(key::F5);
    t.wait_for("ligne 3");
    t.focus("Résultats");
    t.send("x");
    t.wait_for(".csv");
    let file = t.dir.path().join("export.csv");
    t.send(key::CTRL_U);
    t.type_text(file.to_str().unwrap());
    t.send(key::ENTER);
    t.wait_for("3 ligne");
    let csv = std::fs::read_to_string(&file).expect("fichier exporté");
    assert_eq!(csv, "n,libelle\r\n1,ligne 1\r\n2,ligne 2\r\n3,ligne 3\r\n");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn raccourci_personnalise_keys_toml() {
    let dir = tui::TempDir::new();
    std::fs::write(dir.config().join("config.toml"), tui::pg_config()).unwrap();
    std::fs::write(dir.config().join("keys.toml"), "[raccourcis]\n\"ctrl+e\" = \"f5\"\n").unwrap();
    let mut t = Tui::start_in(dir);
    t.wait_for("🖧 pg");
    t.send(key::ENTER);
    t.wait_for("demo");
    t.focus("Requête");
    t.type_text("select 'via ctrl+e' as raccourci");
    t.send("\x05"); // Ctrl+E
    t.wait_for("via ctrl+e");
    t.wait_for("1 ligne");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn onglets_independants() {
    let mut t = connected();
    t.focus("Requête");
    t.type_text("select 'onglet un' as o");
    t.send(key::F5);
    t.wait_for("onglet un");
    t.send(key::CTRL_T);
    t.wait_for("2 ");
    t.focus("Requête");
    t.type_text("select 'onglet deux' as o");
    t.send(key::F5);
    t.wait_for("onglet deux");
    t.send("\x1b1"); // Alt+1
    t.wait_for("onglet un");
    t.wait_gone("onglet deux");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn quitter_avec_transaction_ouverte_demande_confirmation() {
    reset_schema();
    let mut t = connected();
    t.focus("Requête");
    t.send("\x0b"); // Ctrl+K : transaction manuelle
    t.wait_for("TRANSACTION");
    t.type_text("insert into e2e.notes values (3, 'non validee')");
    t.send(key::F5);
    t.wait_for("INSERT");
    t.send(key::CTRL_C);
    t.wait_for("Transaction(s) ouverte(s) — Quitter");
    t.send("r");
    // L'éditeur est modifié : seconde confirmation.
    t.wait_for("Quitter sans enregistrer ?");
    t.send("o");
    assert_eq!(t.wait_exit(), 0);
    assert_eq!(sql_value("SELECT count(*) FROM e2e.notes").as_deref(), Some("2"));
}

// ---------- Outils externes (pg_dump, pg_restore, psql) ----------
// Requièrent PGTUI_E2E_BIN_DIR (posé par scripts/pg-matrix.sh) ; sautés sinon.

#[test]
#[ignore = "PostgreSQL et PGTUI_E2E_BIN_DIR requis"]
fn console_psql_puis_retour() {
    if pg_bin_dir().is_none() {
        eprintln!("PGTUI_E2E_BIN_DIR absent : scénario sauté");
        return;
    }
    let mut t = connected();
    t.select_tree("demo");
    t.send("P");
    // L'interface est suspendue : on est dans psql, sur la base du nœud.
    t.wait_for("demo=#");
    t.type_text("SELECT 40 + 2 AS reponse;\r");
    t.wait_for("42");
    t.type_text("\\q\r");
    // Retour à l'interface.
    t.wait_for("Navigateur");
    t.send(key::CTRL_C);
    assert_eq!(t.wait_exit(), 0);
}

#[test]
#[ignore = "PostgreSQL et PGTUI_E2E_BIN_DIR requis"]
fn sauvegarde_puis_restauration() {
    if pg_bin_dir().is_none() {
        eprintln!("PGTUI_E2E_BIN_DIR absent : scénario sauté");
        return;
    }
    reset_schema();
    let mut t = connected();
    let dump = t.dir.path().join("e2e.sql");

    // Sauvegarde du schéma e2e au format SQL (déduit de l'extension).
    t.open_tree(&["demo", "e2e"]);
    t.send("b");
    t.wait_for("Entrée : lancer");
    t.send(key::CTRL_U);
    t.type_text(&dump.display().to_string());
    t.send(key::ENTER);
    t.wait_for("Code de sortie : 0");
    let text = std::fs::read_to_string(&dump).expect("fichier de sauvegarde");
    assert!(text.contains("CREATE TABLE e2e.notes"), "{text}");
    assert!(text.contains("premiere"), "{text}");
    t.send(key::ESC);
    t.wait_gone("Code de sortie");

    // Le schéma disparaît, puis la restauration le recrée.
    sql("DROP SCHEMA e2e CASCADE");
    t.select_tree("demo");
    t.send("R");
    t.wait_for("Entrée : confirmer");
    t.send(key::CTRL_U);
    t.type_text(&dump.display().to_string());
    t.send(key::ENTER);
    t.wait_for("Lancer ?");
    t.send("o");
    t.wait_for("Code de sortie : 0");
    assert_eq!(sql_value("SELECT count(*) FROM e2e.notes").as_deref(), Some("2"));
}

// ---------- Souris (lot 21) ----------

/// Colonne de la flèche ▸/▾ sur la ligne `row` de l'arbre.
fn tree_arrow(t: &Tui, row: u16) -> u16 {
    let line = t.screen().lines().nth(row as usize).unwrap_or_default().to_string();
    let i = line.chars().take(40).position(|c| c == '▸' || c == '▾');
    i.unwrap_or_else(|| panic!("pas de flèche ligne {row} : {line:?}")) as u16
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_arbre_double_clic_et_fleche() {
    reset_schema();
    let mut t = connected();
    // Double-clic sur la base : elle se déplie.
    let (x, y) = t.locate("🛢 demo");
    t.double_click(x + 3, y);
    t.wait_for("e2e");
    // Clic sur la flèche du schéma : il se déplie, puis se replie.
    let (_, y) = t.locate("◆ e2e");
    let ax = tree_arrow(&t, y);
    let below = |s: &str| s.lines().nth(y as usize + 1).unwrap_or_default().to_string();
    t.click(ax, y);
    t.wait_until("e2e déplié", |s| below(s).contains("Tables"));
    t.click(ax, y);
    t.wait_until("e2e replié", |s| below(s).contains("edit_test"));
    // Simple clic sur le libellé : sélection sans dépliage.
    let (x, y) = t.locate("◆ e2e");
    t.click(x + 2, y);
    t.wait_until("e2e sélectionné", |_| {
        t.selected_tree_line().is_some_and(|l| l.ends_with("e2e"))
    });
    assert!(below(&t.screen()).contains("edit_test"));
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_editeur_grille_et_molette() {
    let mut t = connected();
    // Clic dans l'éditeur : il prend le focus.
    let (x, y) = t.locate("Requête");
    t.click(x, y + 1);
    t.wait_focused("Requête");
    t.type_text("select g, 'val' || g as v from generate_series(1, 80) g");
    t.send(key::F5);
    t.wait_for("val1");
    // Molette sur la grille : la sélection descend (3 lignes par cran), la grille défile.
    let (gx, gy) = t.locate("val1");
    for _ in 0..20 {
        t.wheel(gx, gy, 1);
    }
    t.wait_for("val61");
    // Retour en haut, puis double-clic sur une cellule : la valeur s'ouvre.
    for _ in 0..30 {
        t.wheel(gx, gy, -1);
    }
    let (x, y) = t.locate("val3");
    t.double_click(x, y);
    t.wait_for("Cellule · v · ligne 3");
    t.send(key::ESC);
    t.wait_gone("Cellule ·");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_clic_sur_un_onglet() {
    let mut t = connected();
    t.focus("Requête");
    t.type_text("select 'onglet un' as o");
    t.send(key::F5);
    t.wait_for("onglet un");
    t.send(key::CTRL_T);
    t.focus("Requête");
    t.type_text("select 'onglet deux' as o");
    t.send(key::F5);
    t.wait_for("onglet deux");
    // Le premier onglet est à gauche de la barre d'onglets (ligne 1, sous l'en-tête).
    let (x, y) = t.locate("1 demo");
    t.click(x, y);
    t.wait_for("onglet un");
    t.wait_gone("onglet deux");
}

#[test]
fn souris_coupee_dans_config() {
    // `mouse = false` : l'application ne capte pas la souris (pas de séquence 1000/1006).
    let dir = tui::TempDir::new();
    std::fs::write(dir.config().join("config.toml"), "mouse = false\n").unwrap();
    let mut t = Tui::start_in(dir);
    t.wait_for("Navigateur");
    let raw = String::from_utf8_lossy(&t.raw()).to_string();
    assert!(!raw.contains("\x1b[?1000h"), "capture souris active malgré mouse = false");
    t.send("q");
    t.wait_exit();
}

// ---------- Souris dans les fenêtres (lot 22) ----------

/// Colonne du premier coin haut droit de la ligne 1 (bord droit de l'arbre, sous l'en-tête).
fn tree_right_edge(t: &Tui) -> u16 {
    let line = t.screen().lines().nth(1).unwrap_or_default().to_string();
    line.chars().position(|c| matches!(c, '┓' | '┐' | '╮')).expect("bord de l'arbre") as u16
}

#[test]
fn souris_redimensionner_l_arbre_et_l_editeur() {
    let mut t = Tui::start_in(tui::TempDir::new());
    t.wait_for("🖧 local");
    let x = tree_right_edge(&t);
    t.drag(x, 10, x + 20, 10);
    t.wait_until("arbre élargi", |_| tree_right_edge(&t) >= x + 18);
    // Bord bas de l'éditeur : ligne du coin `└` sous « Requête ».
    let (rx, ry) = t.locate("Requête");
    let bottom = |s: &str| {
        s.lines()
            .enumerate()
            .skip(ry as usize + 1)
            .find(|(_, l)| l.contains('└') || l.contains('╰'))
            .map(|(i, _)| i)
    };
    let y = bottom(&t.screen()).expect("bas de l'éditeur") as u16;
    t.drag(rx, y, rx, y + 8);
    t.wait_until("éditeur agrandi", |s| bottom(s).is_some_and(|b| b as u16 >= y + 6));
}

#[test]
fn souris_preferences_et_aide() {
    let mut t = Tui::start_in(tui::TempDir::new());
    t.wait_for("🖧 local");
    t.send("\x1b[23~"); // F11
    t.wait_for("Préférences (F11)");
    let (x, y) = t.locate("[x] activée");
    t.click(x + 1, y);
    t.wait_for("[ ] coupée");
    t.send(key::ESC);
    t.wait_gone("Préférences (F11)");
    // Historique (F3) : un clic hors de la fenêtre la ferme.
    t.send(key::F3);
    t.wait_for("Historique des requêtes");
    t.click(1, tui::ROWS - 1);
    t.wait_gone("Historique des requêtes");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_formulaire_nouvelle_table() {
    reset_schema();
    let mut t = connected();
    t.open_tree(&["demo", "e2e", "Tables"]);
    t.send("n");
    t.wait_for("Nouvelle table");
    t.type_text("souris_t");
    // Clic dans la cellule du nom de colonne, puis dans celle du type.
    let (x, y) = t.locate("colonne");
    t.click(x, y);
    t.type_text("id");
    let (x, y) = t.locate("bigint, text");
    t.click(x, y);
    t.type_text("integer");
    // Case PK de la première colonne : sous l'en-tête « PK ».
    let s = t.screen();
    let (hy, line) = s
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("NOT NULL") && l.contains("DEFAULT"))
        .expect("en-tête");
    let px = line.find(" PK").map(|b| line[..b].chars().count() + 1).expect("PK") as u16;
    t.click(px, hy as u16 + 1);
    t.wait_for("PRIMARY KEY (id)");
    t.send(key::CTRL_S);
    t.wait_gone("Nouvelle table");
    assert_eq!(
        sql_value("SELECT to_regclass('e2e.souris_t')::text").as_deref(),
        Some("e2e.souris_t")
    );
}

// ---------- Souris dans les autres fenêtres (lot 23) ----------

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_f4_table_onglets_et_champs() {
    reset_schema();
    let mut t = connected();
    t.open_tree(&["demo", "e2e", "Tables", "notes"]);
    t.send(key::F4);
    t.wait_for("Propriétés de la table · e2e.notes");
    // Onglets : Colonnes, Contraintes, puis retour à Général.
    let (x, y) = t.locate("Colonnes (");
    t.click(x + 2, y);
    t.wait_for("Édition de la colonne sélectionnée");
    let (x, y) = t.locate("Contraintes (");
    t.click(x + 2, y);
    t.wait_for("Détail / Nouvelle contrainte");
    let (x, y) = t.locate("Général");
    t.click(x, y);
    t.wait_for("Nom de la table");
    // Clic sur le champ Commentaire, saisie, exécution.
    let (x, y) = t.locate("Commentaire :");
    t.click(x, y);
    t.type_text("via la souris");
    t.wait_for("COMMENT ON TABLE e2e.notes");
    t.send(key::CTRL_S);
    t.wait_gone("Propriétés de la table");
    assert_eq!(
        sql_value("SELECT obj_description('e2e.notes'::regclass)").as_deref(),
        Some("via la souris")
    );
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_sauvegarde_options() {
    reset_schema();
    let mut t = connected();
    t.open_tree(&["demo", "e2e"]);
    t.send("b");
    t.wait_for("Entrée : lancer");
    // Option de format puis case à cocher : l'aperçu de la commande suit.
    let (x, y) = t.locate("Plain (.sql)");
    t.click(x + 1, y);
    t.wait_for("--format=p ");
    let (x, y) = t.locate("Sans propriétaire");
    t.click(x, y);
    t.wait_for("--no-owner");
    t.send(key::ESC);
    t.wait_gone("Entrée : lancer");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_f4_role_privileges() {
    sql("DROP ROLE IF EXISTS e2e_souris; CREATE ROLE e2e_souris NOLOGIN");
    let mut t = connected();
    t.open_tree(&["Rôles", "e2e_souris"]);
    t.send(key::F4);
    t.wait_for("Ctrl+S : exécuter");
    let (x, y) = t.locate("2 Privilèges");
    t.click(x, y);
    t.wait_for("CREATEDB");
    let (x, y) = t.locate("CREATEDB    ");
    t.click(x, y);
    t.wait_for("ALTER ROLE e2e_souris");
    t.send(key::CTRL_S);
    t.wait_gone("Ctrl+S : exécuter");
    assert_eq!(
        sql_value("SELECT rolcreatedb::text FROM pg_roles WHERE rolname = 'e2e_souris'").as_deref(),
        Some("true")
    );
    sql("DROP ROLE e2e_souris");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_maintenance_operation_et_option() {
    reset_schema();
    let mut t = connected();
    t.open_tree(&["demo", "e2e", "Tables", "notes"]);
    t.send("M");
    t.wait_for("VACUUM (VERBOSE) e2e.notes");
    // Case FULL, puis l'opération REINDEX.
    let (x, y) = t.locate("[ ] FULL");
    t.click(x + 1, y);
    t.wait_for("VACUUM (VERBOSE, FULL) e2e.notes");
    let (x, y) = t.locate("REINDEX");
    t.click(x, y);
    t.wait_for("REINDEX (VERBOSE) TABLE e2e.notes");
    t.send(key::ESC);
    t.wait_gone("REINDEX (VERBOSE) TABLE");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_droits_grant() {
    reset_schema();
    let mut t = connected();
    t.open_tree(&["demo", "e2e", "Tables", "notes"]);
    t.send("G");
    t.wait_for("Bénéficiaire");
    // Bénéficiaire, puis deux cases dans la grille des privilèges.
    let (x, y) = t.locate("grant_role_a");
    t.click(x, y);
    let (x, y) = t.locate("[ ] INSERT");
    t.click(x + 1, y);
    let (x, y) = t.locate("[ ] DELETE");
    t.click(x + 1, y);
    t.wait_for("GRANT INSERT, DELETE ON TABLE e2e.notes TO grant_role_a;");
    // Mode REVOKE.
    let (x, y) = t.locate("( ) REVOKE");
    t.click(x, y);
    t.wait_for("(●) REVOKE");
    t.send(key::ESC);
    t.wait_gone("Bénéficiaire");
}

// ---------- Souris, étape 3 (lot 24) ----------

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_menu_contextuel_arbre() {
    reset_schema();
    let mut t = connected();
    t.open_tree(&["demo", "e2e", "Tables", "notes"]);
    // Clic droit sur la table : menu de ses actions ; un clic lance le DDL.
    let (x, y) = t.locate("▦ notes");
    t.right_click(x + 2, y);
    t.wait_for("Script SQL (DDL)");
    let (x, y) = t.locate("Script SQL (DDL)");
    t.click(x, y);
    t.wait_for("CREATE TABLE");
    t.wait_gone("Script SQL (DDL)");
    // Au clavier : Maj+F10 ouvre le menu de l'élément sélectionné, Échap le ferme.
    t.focus("Navigateur");
    t.send(key::SHIFT_F10);
    t.wait_for("Colonnes en détail");
    t.send(key::ESC);
    t.wait_gone("Colonnes en détail");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_erd_selection_et_menu() {
    reset_schema();
    sql("CREATE TABLE e2e.auteurs (id int PRIMARY KEY, nom text);");
    let mut t = connected();
    t.open_tree(&["demo", "e2e"]);
    t.send("r");
    t.wait_for("Diagramme ERD");
    // Clic droit sur une table : elle est sélectionnée, le menu porte son nom.
    let (x, y) = t.locate("auteurs");
    t.right_click(x, y);
    t.wait_for("e2e.auteurs ");
    let (x, y) = t.locate("Export Mermaid");
    t.click(x, y);
    t.wait_for("erDiagram");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_tableau_de_bord() {
    let mut t = connected();
    t.select_tree("demo");
    t.send("d");
    t.wait_for("Tableau de bord");
    // Clic sur l'onglet « Configuration » du titre.
    let (x, y) = t.locate(" 4 Configuration ");
    t.click(x + 2, y);
    t.wait_for("category");
    let (x, y) = t.locate(" 1 Activité ");
    t.click(x + 2, y);
    t.wait_gone("category");
    // Clic droit sur une session : menu des actions de session.
    let (x, y) = t.locate("pgadmin4-tui  ");
    t.right_click(x, y);
    t.wait_for("Détail de la session");
    t.send(key::ESC);
    t.wait_gone("Détail de la session");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_debogueur() {
    reset_schema();
    sql("CREATE FUNCTION e2e.dbg_calc(a int) RETURNS int LANGUAGE plpgsql AS $$
DECLARE
  x int;
BEGIN
  x := a + 1;
  x := x * 10;
  RETURN x * 2;
END $$;");
    let mut t = connected();
    t.open_tree(&["demo", "e2e", "Fonctions", "dbg_calc(a integer)"]);
    t.send("B");
    t.wait_for("direct (exécuter la fonction ici)");
    t.type_text("5");
    // Barre d'aide cliquable : lancer.
    let (x, y) = t.locate("Entrée lancer");
    t.click(x, y);
    t.wait_for("Variables");
    t.wait_for("F9/b point d'arrêt");
    // Clic dans la gouttière de la ligne « RETURN » : point d'arrêt.
    // Gouttière : 2 colonnes juste après le cadre du panneau Source (« ││ »).
    let (_, y) = t.locate("RETURN x * 2");
    let line = t.screen().lines().nth(y as usize).unwrap().to_string();
    let x = line.chars().position(|c| c != '│').unwrap() as u16;
    t.click(x, y);
    t.wait_until("point d'arrêt sur RETURN", |s| {
        s.lines().any(|l| l.contains("RETURN x * 2") && l.contains('●'))
    });
    // Continuer : arrêt sur le point d'arrêt, x vaut 60.
    let (x, y) = t.locate("F5/c continuer");
    t.click(x, y);
    t.wait_for("x integer = 60");
    t.click(x, y);
    t.wait_for("Résultat");
    t.wait_for("120");
    let (x, y) = t.locate("Échap fermer");
    t.click(x, y);
    t.wait_gone("Débogueur ·");
}

#[test]
#[ignore = "PostgreSQL requis"]
fn souris_pgagent() {
    let job = "e2e_souris_job";
    let clean = format!("DELETE FROM pgagent.pga_job WHERE jobname = '{job}'");
    sql_in("postgres", &clean);
    sql_in(
        "postgres",
        &format!(
            "WITH j AS (INSERT INTO pgagent.pga_job (jobjclid, jobname) VALUES (1, '{job}') \
             RETURNING jobid) \
             INSERT INTO pgagent.pga_jobstep (jstjobid, jstname, jstkind, jstcode, jstdbname) \
             SELECT jobid, 'etape_e2e', 's', 'SELECT 1', 'postgres' FROM j"
        ),
    );
    let dir = TempDir::new();
    let cfg = pg_config().replace("dbname = \"demo\"", "dbname = \"postgres\"");
    std::fs::write(dir.config().join("config.toml"), cfg).unwrap();
    let mut t = Tui::start_in(dir);
    t.wait_for("🖧 pg");
    t.send(key::ENTER);
    t.wait_for("PG ");
    t.select_tree("pg");
    t.send("J");
    t.wait_for(job);
    // Clic sur la tâche, puis sur l'onglet « Propriétés » du titre.
    let (x, y) = t.locate(job);
    t.click(x, y);
    let (x, y) = t.locate(" 4 Propriétés ");
    t.click(x + 2, y);
    t.wait_for("Agent hôte");
    let (x, y) = t.locate(" 1 Étapes ");
    t.click(x + 2, y);
    t.wait_gone("Agent hôte");
    // Double-clic sur l'étape : formulaire de modification.
    let (x, y) = t.locate("etape_e2e");
    t.double_click(x, y);
    t.wait_for("Échap annuler");
    t.wait_for("Aucun changement");
    // Clic sur la case « Activée » : la case change, le SQL apparaît.
    let (x, y) = t.locate("[x] oui");
    t.click(x, y);
    t.wait_for("[ ] non");
    t.wait_gone("Aucun changement");
    let (x, y) = t.locate("Échap annuler");
    t.click(x, y);
    t.wait_gone("Échap annuler");
    // Barre d'aide : « Échap » revient à la liste des tâches puis ferme pgAgent.
    let (x, y) = t.locate("← tâches");
    t.click(x, y);
    t.wait_for("→ détail");
    let (x, y) = t.locate("· Échap");
    t.click(x + 2, y);
    t.wait_gone("→ détail");
    sql_in("postgres", &clean);
}

/// Tunnel AWS SSM et `password_command` : un faux `aws` relaie le port local vers PostgreSQL,
/// le mot de passe vient d'une commande (aucun `password` dans la config).
#[test]
#[ignore = "PostgreSQL requis"]
fn tunnel_ssm_et_password_command() {
    let dir = TempDir::new();
    let fake = dir.path().join("aws");
    std::fs::write(
        &fake,
        r#"#!/usr/bin/env python3
import re, socket, sys, threading
args = " ".join(sys.argv[1:])
open(sys.argv[0] + ".args", "w").write(args)
host = re.search(r"host=([^,\s]+)", args).group(1)
port = int(re.search(r"portNumber=(\d+)", args).group(1))
local = int(re.search(r"localPortNumber=(\d+)", args).group(1))
def pipe(a, b):
    try:
        while (d := a.recv(65536)):
            b.sendall(d)
    except OSError:
        pass
    finally:
        try: b.shutdown(socket.SHUT_WR)
        except OSError: pass
srv = socket.socket()
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", local))
srv.listen()
print("Waiting for connections...", flush=True)
while True:
    c, _ = srv.accept()
    u = socket.create_connection((host, port))
    threading.Thread(target=pipe, args=(c, u), daemon=True).start()
    threading.Thread(target=pipe, args=(u, c), daemon=True).start()
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let cfg = pg_config().replace("password = \"postgres\"\n", "")
        + "ssm_target = \"i-0e2e\"\nssm_region = \"eu-west-3\"\n\
           password_command = \"printf 'postgres\\\\n'\"\n";
    std::fs::write(dir.config().join("config.toml"), cfg).unwrap();
    let fake_s = fake.to_string_lossy().to_string();
    let mut t = Tui::start_in_env(dir, &[("PGTUI_AWS_BIN", &fake_s)]);
    t.wait_for("🖧 pg");
    t.send(key::ENTER);
    t.wait_for("élément(s)");
    t.wait_for("via SSM i-0e2e");
    let args = std::fs::read_to_string(format!("{fake_s}.args")).unwrap();
    assert!(args.contains("--target i-0e2e"), "{args}");
    assert!(args.contains("--region eu-west-3"), "{args}");
    // Déconnexion (X) sur le serveur : le tunnel se ferme.
    t.select_tree("pg");
    t.send("X");
    t.wait_for("tunnel fermé");
    // Reconnexion puis application tuée (SIGKILL) : le faux `aws` ne doit pas survivre.
    t.send(key::ENTER);
    t.wait_for("élément(s)");
    let alive =
        || Command::new("pgrep").args(["-f", &fake_s]).output().is_ok_and(|o| o.status.success());
    assert!(alive(), "le tunnel devait tourner");
    drop(t);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while alive() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(!alive(), "le processus aws a survécu à l'application");
}
