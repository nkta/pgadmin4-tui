//! Tests du module.

use super::*;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn key_mod(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

#[test]
fn build_copy_sql_quotes_identifiers_and_options() {
    let opts = ImportOptions::default();
    let sql = build_copy_sql("ventes", "clients", &["id", "nom", "email"], &opts).unwrap();
    assert_eq!(
        sql,
        "COPY ventes.clients (id, nom, email)\nFROM STDIN WITH (FORMAT csv, HEADER true, DELIMITER ',', QUOTE '\"', ESCAPE '\"', NULL '', ENCODING 'UTF8')"
    );

    // Identifiants nécessitant des guillemets doubles (majuscules, espace, mot-clé, guillemet interne)
    // et options spéciales (tabulation, apostrophe, chaîne NULL personnalisée).
    let custom = ImportOptions {
        format: ImportFormat::Csv,
        header: false,
        delimiter: "\\t".to_string(),
        quote: "'".to_string(),
        escape: "\\".to_string(),
        null_str: "N/A".to_string(),
        encoding: "LATIN1".to_string(),
    };
    let sql2 = build_copy_sql(
        "Mon Schéma",
        "order",
        &["Id", "nom \"complet\"", "select"],
        &custom,
    )
    .unwrap();
    assert_eq!(
        sql2,
        "COPY \"Mon Schéma\".\"order\" (\"Id\", \"nom \"\"complet\"\"\", \"select\")\nFROM STDIN WITH (FORMAT csv, HEADER false, DELIMITER E'\\t', QUOTE '''', ESCAPE E'\\\\', NULL 'N/A', ENCODING 'LATIN1')"
    );
}

#[test]
fn build_copy_sql_for_tsv_and_text_omits_quote_and_escape() {
    let mut opts = ImportOptions::default();
    opts.apply_format(ImportFormat::Tsv);
    let sql = build_copy_sql("public", "items", &["id", "libelle"], &opts).unwrap();
    assert_eq!(
        sql,
        "COPY public.items (id, libelle)\nFROM STDIN WITH (FORMAT text, HEADER true, DELIMITER E'\\t', NULL '', ENCODING 'UTF8')"
    );
    assert!(!sql.contains("QUOTE"));
    assert!(!sql.contains("ESCAPE"));

    opts.apply_format(ImportFormat::Text);
    let sql_txt = build_copy_sql("public", "items", &["id", "libelle"], &opts).unwrap();
    assert_eq!(
        sql_txt,
        "COPY public.items (id, libelle)\nFROM STDIN WITH (FORMAT text, HEADER false, DELIMITER E'\\t', NULL E'\\\\N', ENCODING 'UTF8')"
    );
}

#[test]
fn build_copy_sql_rejects_invalid_options() {
    let opts = ImportOptions::default();
    // Aucune colonne cochée.
    assert!(build_copy_sql("public", "t", &[], &opts).is_err());

    // Séparateur multi-caractères.
    let bad_delim = ImportOptions {
        delimiter: ";;".to_string(),
        ..Default::default()
    };
    assert!(build_copy_sql("public", "t", &["a"], &bad_delim).is_err());

    // Séparateur identique au guillemet en CSV.
    let same_dq = ImportOptions {
        delimiter: "\"".to_string(),
        quote: "\"".to_string(),
        ..Default::default()
    };
    assert!(build_copy_sql("public", "t", &["a"], &same_dq).is_err());

    // Séparateur non ASCII.
    let non_ascii = ImportOptions {
        delimiter: "§".to_string(),
        ..Default::default()
    };
    assert!(build_copy_sql("public", "t", &["a"], &non_ascii).is_err());

    // Backslash comme séparateur en mode texte.
    let bad_text = ImportOptions {
        format: ImportFormat::Text,
        delimiter: "\\".to_string(),
        ..Default::default()
    };
    assert!(build_copy_sql("public", "t", &["a"], &bad_text).is_err());
}

#[test]
fn parse_preview_csv_handles_quotes_commas_newlines_nulls_and_accents() {
    let csv = concat!(
        "id,nom,note,montant\n",
        "1,\"Dupont, Élodie\",\"Ligne 1\nLigne 2\",42.50\n",
        "2,\"Jean \"\"le sage\"\"\",,10.00\n",
        "3,\"\",NULL,\n",
        "4,Chloé,café crème,99.95\n",
        "5,Noël,\"a, b, \"\"c\"\"\",0\n",
        "6,Extra,sixième ligne,1\n"
    );
    let opts = ImportOptions::default();
    let preview = parse_preview_text(csv, &opts, 5).unwrap();

    assert_eq!(
        preview.header,
        Some(vec![
            "id".into(),
            "nom".into(),
            "note".into(),
            "montant".into()
        ])
    );
    assert_eq!(preview.rows.len(), 5);
    assert!(preview.has_more);

    // Ligne 1 : virgule dans un champ + retour à la ligne dans un champ + accent.
    assert_eq!(
        preview.rows[0],
        vec![
            Some("1".into()),
            Some("Dupont, Élodie".into()),
            Some("Ligne 1\nLigne 2".into()),
            Some("42.50".into()),
        ]
    );
    // Ligne 2 : guillemets doublés + champ vide non entre guillemets → NULL.
    assert_eq!(
        preview.rows[1],
        vec![
            Some("2".into()),
            Some("Jean \"le sage\"".into()),
            None,
            Some("10.00".into()),
        ]
    );
    // Ligne 3 : "" entre guillemets reste une chaîne vide (non NULL en CSV PostgreSQL),
    // tandis que la dernière colonne vide non entre guillemets est NULL.
    assert_eq!(
        preview.rows[2],
        vec![
            Some("3".into()),
            Some(String::new()),
            Some("NULL".into()),
            None,
        ]
    );
    // Ligne 4 : accents sans guillemets.
    assert_eq!(
        preview.rows[3],
        vec![
            Some("4".into()),
            Some("Chloé".into()),
            Some("café crème".into()),
            Some("99.95".into()),
        ]
    );
}

#[test]
fn parse_preview_csv_custom_escape_and_null_token() {
    let csv = "a;b\r\n\"x\\\"y\\\\z\";\\N\r\nplain;ok\r\n";
    let opts = ImportOptions {
        format: ImportFormat::Csv,
        header: true,
        delimiter: ";".to_string(),
        quote: "\"".to_string(),
        escape: "\\".to_string(),
        null_str: "\\N".to_string(),
        encoding: "UTF8".to_string(),
    };
    let preview = parse_preview_text(csv, &opts, 5).unwrap();
    assert_eq!(preview.header, Some(vec!["a".into(), "b".into()]));
    assert_eq!(preview.rows.len(), 2);
    assert!(!preview.has_more);
    assert_eq!(preview.rows[0], vec![Some("x\"y\\z".into()), None]);
    assert_eq!(preview.rows[1], vec![Some("plain".into()), Some("ok".into())]);
}

#[test]
fn parse_preview_tsv_and_text_formats() {
    let tsv = "id\tnom\tnote\n1\tÉva\tLigne 1\\nLigne 2\n2\tBob\t\n\\.\n";
    let mut opts = ImportOptions::default();
    opts.apply_format(ImportFormat::Tsv);
    let preview = parse_preview_text(tsv, &opts, 5).unwrap();
    assert_eq!(preview.header, Some(vec!["id".into(), "nom".into(), "note".into()]));
    assert_eq!(preview.rows.len(), 2);
    assert_eq!(
        preview.rows[0],
        vec![
            Some("1".into()),
            Some("Éva".into()),
            Some("Ligne 1\nLigne 2".into()),
        ]
    );
    assert_eq!(preview.rows[1], vec![Some("2".into()), Some("Bob".into()), None]);

    let text = "1\t\\N\t\\\\N\n";
    opts.apply_format(ImportFormat::Text);
    let preview_txt = parse_preview_text(text, &opts, 5).unwrap();
    assert_eq!(preview_txt.header, None);
    assert_eq!(
        preview_txt.rows[0],
        vec![Some("1".into()), None, Some("\\N".into())]
    );
}

#[test]
fn decode_preview_bytes_handles_latin1_win1252_and_utf8_boundary() {
    // LATIN1 : "café"
    assert_eq!(decode_preview_bytes(&[b'c', b'a', b'f', 0xE9], "LATIN1", false), "café");
    // WIN1252 : "10 €"
    assert_eq!(decode_preview_bytes(&[b'1', b'0', b' ', 0x80], "WIN1252", false), "10 €");
    // UTF-8 coupé au milieu du caractère 'é' (0xC3 0xA9) sur tampon tronqué.
    assert_eq!(decode_preview_bytes(&[b'a', 0xC3], "UTF8", true), "a");
    // UTF-8 avec BOM en tête.
    assert_eq!(
        decode_preview_bytes(&[0xEF, 0xBB, 0xBF, b'i', b'd'], "UTF8", false),
        "id"
    );
}

#[test]
fn panel_navigation_column_toggle_and_render() {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let tmp = std::env::temp_dir().join(format!(
        "pgadmin4_tui_import_unit_{}",
        std::process::id()
    ));
    let _ = fs::create_dir_all(&tmp);
    let csv_path = tmp.join("clients.csv");
    fs::write(&csv_path, "id,nom\n1,Alice\n2,Émile\n").unwrap();

    let mut panel = ImportPanel::default();
    panel.open(ImportInit {
        server: 0,
        db: "demo".into(),
        schema: "import_test".into(),
        table: "cible".into(),
        columns: vec![
            ImportColumn {
                name: "id".into(),
                data_type: "integer".into(),
                checked: true,
                generated: false,
            },
            ImportColumn {
                name: "nom".into(),
                data_type: "text".into(),
                checked: true,
                generated: false,
            },
            ImportColumn {
                name: "note".into(),
                data_type: "text".into(),
                checked: true,
                generated: false,
            },
        ],
        base_dir: tmp.clone(),
    });

    // Saisie du nom du fichier par complétion Tab.
    panel.on_key(key(KeyCode::Char('c')));
    panel.on_key(key(KeyCode::Tab));
    assert!(panel.path_input.as_str().ends_with("clients.csv"));
    assert!(matches!(panel.preview, PreviewState::Ready(_)));

    // Bascule sur la section Colonnes (Up depuis Path boucle sur Columns).
    panel.on_key(key(KeyCode::Up));
    assert_eq!(panel.focus, ImportFocus::Columns);
    // Décoche la 3e colonne (`note`).
    panel.on_key(key(KeyCode::Down));
    panel.on_key(key(KeyCode::Down));
    panel.on_key(key(KeyCode::Char(' ')));
    assert_eq!(panel.selected_column_names(), vec!["id", "nom"]);

    // Vérifie le rendu sans panique et la présence des sections attendues.
    let backend = TestBackend::new(110, 34);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| panel.draw(f, Rect::new(0, 0, 110, 34)))
        .unwrap();
    let rendered: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(rendered.contains("Importer des données"));
    assert!(rendered.contains("import_test.cible"));
    assert!(rendered.contains("Alice"));
    assert!(rendered.contains("COPY import_test.cible (id, nom)"));

    // Ctrl+S renvoie ImportAction::Execute avec le COPY validé.
    match panel.on_key(key_mod(KeyCode::Char('s'), KeyModifiers::CONTROL)) {
        ImportAction::Execute { spec, .. } => {
            assert_eq!(spec.path, csv_path);
            assert!(spec.copy_sql.starts_with("COPY import_test.cible (id, nom)"));
        }
        other => panic!("Attendu ImportAction::Execute, obtenu {other:?}"),
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn panel_double_slash_restarts_from_root_and_autodetects_tsv() {
    let tmp = std::env::temp_dir().join(format!(
        "pgadmin4_tui_import_root_{}",
        std::process::id()
    ));
    let _ = fs::create_dir_all(&tmp);
    let tsv_path = tmp.join("export.tsv");
    fs::write(&tsv_path, "id\tnom\n1\tLucie\n").unwrap();

    let mut panel = ImportPanel::default();
    panel.open(ImportInit {
        server: 0,
        db: "demo".into(),
        schema: "public".into(),
        table: "t".into(),
        columns: vec![
            ImportColumn {
                name: "id".into(),
                data_type: "integer".into(),
                checked: true,
                generated: false,
            },
            ImportColumn {
                name: "nom".into(),
                data_type: "text".into(),
                checked: true,
                generated: false,
            },
        ],
        base_dir: PathBuf::from("/autre/dossier"),
    });

    // Simule l'astuce « // repart de la racine » à la suite du dossier pré-rempli.
    let suffix = format!("{}", tsv_path.display());
    for ch in suffix.chars() {
        panel.on_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(panel.options.format, ImportFormat::Tsv);
    assert_eq!(panel.options.delimiter, "\\t");
    assert!(matches!(panel.preview, PreviewState::Ready(_)));

    // Vérifie la mise en forme de la progression en octets.
    let prog = ImportProgress::new("public.t".into(), 2048);
    prog.add_read(1024);
    assert_eq!(prog.label(), "Import dans public.t · 1,0 Ko / 2,0 Ko (50 %)");

    let _ = fs::remove_dir_all(&tmp);
}

/// Test d'intégration sur PostgreSQL 17 (`localhost:55432`, base `demo`).
///
/// Crée un schéma `import_test_<pid>` (propre au processus) et sa table `cible`, teste :
/// 1. Import CSV complet (guillemets, virgules, retours à la ligne dans un champ, NULL, accents).
/// 2. Import avec erreur de syntaxe à la ligne 4 → ROLLBACK total (aucune ligne ajoutée)
///    et message PostgreSQL contenant `CONTEXT` + numéro de ligne.
/// 3. Import TSV (format texte avec tabulation, en-tête et échappements).
/// 4. Annulation en cours d'import → ROLLBACK total et connexion toujours saine ensuite.
#[tokio::test]
#[ignore]
async fn integration_import_csv_on_demo() {
    use crate::config::Server;
    use crate::db::Db;

    let srv = Server { group: None,
        name: "local-test".into(),
        host: "localhost".into(),
        port: crate::testenv::port(),
        user: "postgres".into(),
        password: Some("postgres".into()),
        dbname: "demo".into(),
        sslmode: crate::tls::SslMode::Disable,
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
    let db = Db::connect_with_password(&srv, "demo", Some("postgres"))
        .await
        .expect("connexion à localhost:55432/demo impossible");

    // Schéma propre à ce processus : deux exécutions en parallèle (worktrees)
    // ne se marchent pas dessus.
    let sch = format!("import_test_{}", std::process::id());
    let tbl = format!("{sch}.cible");
    db.client()
        .batch_execute(&format!(
            "CREATE SCHEMA IF NOT EXISTS {sch};
             DROP TABLE IF EXISTS {tbl};
             CREATE TABLE {tbl} (
                 id integer PRIMARY KEY,
                 nom text NOT NULL,
                 note text,
                 montant numeric(10, 2)
             );"
        ))
        .await
        .expect("création de la table d'import");

    let tmp_dir = std::env::temp_dir().join(format!(
        "pgadmin4_tui_import_it_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();

    // 1. Fichier CSV riche : guillemets doublés, virgules, retours à la ligne dans un champ,
    //    NULL (vide non entre guillemets), accents (UTF-8).
    let csv_ok = tmp_dir.join("valide.csv");
    let csv_content = concat!(
        "id,nom,note,montant\n",
        "1,\"Dupont, Élodie\",\"Première ligne\nDeuxième ligne avec virgule, et accents éèêàç\",123.45\n",
        "2,\"Jean \"\"le sage\"\"\",,67.80\n",
        "3,\"Chloé Noël\",\"\",0.00\n",
        "4,François,Dernière note,\n"
    );
    fs::write(&csv_ok, csv_content).unwrap();

    let opts = ImportOptions::default();
    let copy_sql =
        build_copy_sql(&sch, "cible", &["id", "nom", "note", "montant"], &opts)
            .unwrap();
    let progress = ImportProgress::new(tbl.clone(), csv_content.len() as u64);
    let res = execute_copy_import(&db, &copy_sql, &csv_ok, &tbl, &progress)
        .await
        .expect("import CSV valide");

    assert!(!res.cancelled);
    assert_eq!(res.rows, 4);
    assert_eq!(res.bytes_read, csv_content.len() as u64);
    assert_eq!(res.status_message(), format!("4 lignes importées dans {tbl}"));

    // Vérifie les valeurs exactes en base.
    let rows = db
        .client()
        .query(
            &format!("SELECT id, nom, note, montant::text FROM {tbl} ORDER BY id"),
            &[],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].get::<_, String>(1), "Dupont, Élodie");
    assert_eq!(
        rows[0].get::<_, Option<String>>(2).as_deref(),
        Some("Première ligne\nDeuxième ligne avec virgule, et accents éèêàç")
    );
    assert_eq!(rows[0].get::<_, Option<String>>(3).as_deref(), Some("123.45"));
    assert_eq!(rows[1].get::<_, String>(1), "Jean \"le sage\"");
    assert_eq!(rows[1].get::<_, Option<String>>(2), None);
    assert_eq!(rows[2].get::<_, String>(1), "Chloé Noël");
    assert_eq!(rows[2].get::<_, Option<String>>(2).as_deref(), Some(""));
    assert_eq!(rows[3].get::<_, Option<String>>(3), None);

    // 2. Fichier CSV avec erreur de type à la ligne 3 (id = "pas_un_entier") :
    //    doit annuler toute la transaction (ROLLBACK) et afficher le CONTEXT avec numéro de ligne.
    let csv_err = tmp_dir.join("erreur.csv");
    let csv_err_content = concat!(
        "id,nom,note,montant\n",
        "10,Valide,ok,1.00\n",
        "pas_un_entier,Cassé,ligne 3,2.00\n",
        "11,JamaisImporté,ok,3.00\n"
    );
    fs::write(&csv_err, csv_err_content).unwrap();

    let progress_err =
        ImportProgress::new(tbl.clone(), csv_err_content.len() as u64);
    let err = execute_copy_import(
        &db,
        &copy_sql,
        &csv_err,
        &tbl,
        &progress_err,
    )
    .await
    .expect_err("l'import avec erreur de type doit échouer");
    let err_msg = err.to_string();
    assert!(
        err_msg.contains("CONTEXT") && err_msg.contains("line 3"),
        "Le message d'erreur doit inclure CONTEXT et le numéro de ligne : {err_msg}"
    );

    // Aucune ligne supplémentaire ne doit avoir été validée.
    let count_after_err: i64 = db
        .client()
        .query_one(&format!("SELECT count(*) FROM {tbl}"), &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count_after_err, 4);

    // 3. Import TSV (sous-ensemble de colonnes : id, nom, note ; montant omis → NULL).
    let tsv_file = tmp_dir.join("ajout.tsv");
    let tsv_content = "id\tnom\tnote\n20\tHélène\tLigne A\\nLigne B\n21\tMarc\t\n";
    fs::write(&tsv_file, tsv_content).unwrap();
    let mut tsv_opts = ImportOptions::default();
    tsv_opts.apply_format(ImportFormat::Tsv);
    let tsv_sql =
        build_copy_sql(&sch, "cible", &["id", "nom", "note"], &tsv_opts).unwrap();
    let progress_tsv =
        ImportProgress::new(tbl.clone(), tsv_content.len() as u64);
    let res_tsv =
        execute_copy_import(&db, &tsv_sql, &tsv_file, &tbl, &progress_tsv)
            .await
            .expect("import TSV valide");
    assert_eq!(res_tsv.rows, 2);

    let helene_note: Option<String> = db
        .client()
        .query_one(&format!("SELECT note FROM {tbl} WHERE id = 20"), &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(helene_note.as_deref(), Some("Ligne A\nLigne B"));

    // 4. Annulation avant la fin → ROLLBACK complet et connexion encore utilisable.
    let cancel_progress =
        ImportProgress::new(tbl.clone(), csv_content.len() as u64);
    cancel_progress.request_cancel();
    let res_cancel = execute_copy_import(
        &db,
        &copy_sql,
        &csv_ok,
        &tbl,
        &cancel_progress,
    )
    .await
    .expect("annulation propre");
    assert!(res_cancel.cancelled);
    assert_eq!(res_cancel.rows, 0);

    let count_final: i64 = db
        .client()
        .query_one(&format!("SELECT count(*) FROM {tbl}"), &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count_final, 6);

    // 5. Streaming multi-blocs (> 128 Ko = plusieurs lectures de 64 Ko) pour vérifier
    //    que le fichier est bien envoyé en morceaux successifs avec comptage exact.
    let big_csv = tmp_dir.join("multi_blocs.csv");
    let mut big_content = String::from("id,nom,note,montant\n");
    for i in 1000..3000 {
        big_content.push_str(&format!(
            "{i},\"Utilisateur éàç #{i}\",\"Commentaire suffisamment long pour dépasser plusieurs blocs de 64 Ko en streaming\",{i}.25\n"
        ));
    }
    assert!(
        big_content.len() > STREAM_CHUNK_SIZE * 2,
        "le fichier de test doit dépasser 2 blocs de streaming"
    );
    fs::write(&big_csv, &big_content).unwrap();

    let big_progress =
        ImportProgress::new(tbl.clone(), big_content.len() as u64);
    let res_big = execute_copy_import(
        &db,
        &copy_sql,
        &big_csv,
        &tbl,
        &big_progress,
    )
    .await
    .expect("import CSV multi-blocs");
    assert_eq!(res_big.rows, 2000);
    assert_eq!(res_big.bytes_read, big_content.len() as u64);
    assert_eq!(
        res_big.status_message(),
        format!("2000 lignes importées dans {tbl}")
    );

    let count_after_big: i64 = db
        .client()
        .query_one(&format!("SELECT count(*) FROM {tbl}"), &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count_after_big, 2006);

    // Nettoyage.
    let _ = db
        .client()
        .batch_execute(&format!("DROP SCHEMA IF EXISTS {sch} CASCADE"))
        .await;
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn entete_texte_avant_pg15() {
    let sql = "COPY t (a) FROM STDIN WITH (FORMAT text, HEADER true, DELIMITER E'\\t')";
    assert_eq!(adapt_text_header(sql, 140000), (sql.replace("HEADER true", "HEADER false"), true));
    assert_eq!(adapt_text_header(sql, 150000), (sql.to_string(), false));
    let csv = "COPY t (a) FROM STDIN WITH (FORMAT csv, HEADER true)";
    assert_eq!(adapt_text_header(csv, 120000), (csv.to_string(), false));
}

