//! Tests du module.

use super::*;
use crate::tls::SslMode;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

#[test]
fn restauration_options_avancees() {
    let server = sample_server();
    let mut opts = RestoreOptions {
        no_privileges: true,
        data_only: true,
        exit_on_error: true,
        jobs: 4,
        ..Default::default()
    };
    let p = Path::new("/tmp/d.dump");
    let spec = build_restore_command(&server, "demo", p, ResolvedRestoreFormat::Custom, &opts);
    assert_eq!(
        spec.args,
        [
            "--verbose",
            "-d",
            "demo",
            "--format=c",
            "--no-privileges",
            "--data-only",
            "--exit-on-error",
            "--jobs=4",
            "/tmp/d.dump"
        ]
    );
    // Tar ou transaction unique : pas de --jobs.
    let spec = build_restore_command(&server, "demo", p, ResolvedRestoreFormat::Tar, &opts);
    assert!(!spec.args.iter().any(|a| a.starts_with("--jobs")));
    opts.single_transaction = true;
    let spec = build_restore_command(&server, "demo", p, ResolvedRestoreFormat::Custom, &opts);
    assert!(!spec.args.iter().any(|a| a.starts_with("--jobs")));
    // psql : arrêt à la première erreur sans transaction unique.
    let o = RestoreOptions { exit_on_error: true, ..Default::default() };
    let spec = build_restore_command(
        &server,
        "demo",
        Path::new("/tmp/d.sql"),
        ResolvedRestoreFormat::PlainSql,
        &o,
    );
    assert_eq!(spec.args, ["-X", "-d", "demo", "-v", "ON_ERROR_STOP=1", "-f", "/tmp/d.sql"]);
}

#[test]
fn commande_pg_dumpall() {
    let server = sample_server();
    let target = BackupTarget::Server { name: "prod".into(), db: "postgres".into() };
    let mut opts =
        BackupOptions { format: DumpFormat::Plain, schema_only: true, ..Default::default() };
    let spec = build_backup_command(&server, &target, Path::new("/tmp/x.sql"), &opts);
    assert_eq!(spec.tool, PgTool::PgDumpall);
    assert_eq!(spec.args, ["--verbose", "-l", "postgres", "--schema-only", "-f", "/tmp/x.sql"]);
    // Globals : --schema-only n'a pas de sens, il est ignoré.
    opts.dumpall_scope = DumpallScope::Globals;
    opts.clean_if_exists = true;
    let spec = build_backup_command(&server, &target, Path::new("/tmp/x.sql"), &opts);
    assert_eq!(
        spec.args,
        [
            "--verbose",
            "-l",
            "postgres",
            "--globals-only",
            "--clean",
            "--if-exists",
            "-f",
            "/tmp/x.sql"
        ]
    );
    assert!(!BackupField::SchemaOnly.is_enabled(&opts));
    assert_eq!(target.display(), "Serveur « prod » (pg_dumpall)");
}

fn sample_server() -> Server {
    Server {
        group: None,
        name: "prod".into(),
        host: "db.example.org".into(),
        port: 55432,
        user: "admin".into(),
        password: Some("s3cr3t!".into()),
        dbname: "postgres".into(),
        sslmode: SslMode::VerifyFull,
        sslrootcert: Some(PathBuf::from("/etc/ssl/ca.crt")),
        sslcert: Some(PathBuf::from("/etc/ssl/client.crt")),
        sslkey: Some(PathBuf::from("/etc/ssl/client.key")),
        pg_bin_dir: Some(PathBuf::from("/usr/lib/postgresql/17/bin")),
        color: None,
        read_only: false,
        ssh_host: None,
        ssh_port: 22,
        ssh_user: None,
        ssh_key: None,
        ssh_password: None,
        ssh_key_passphrase: None,
        password_command: None,
        ssm_target: None,
        ssm_region: None,
        ssm_profile: None,
    }
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn parses_tool_versions_across_distributions() {
    let v1 = parse_tool_version("pg_dump (PostgreSQL) 17.12 (Debian 17.12-1.pgdg13+1)\n").unwrap();
    assert_eq!(v1, ToolVersion { major: 17, minor: Some(12), raw: "17.12".into() });

    let v2 = parse_tool_version("pg_restore (PostgreSQL) 16.2").unwrap();
    assert_eq!(v2, ToolVersion { major: 16, minor: Some(2), raw: "16.2".into() });

    let v3 = parse_tool_version("psql (PostgreSQL) 18beta1").unwrap();
    assert_eq!(v3, ToolVersion { major: 18, minor: None, raw: "18beta1".into() });

    let v4 = parse_tool_version("pg_dump (Ubuntu 15.8-1.pgdg22.04+1) 15.8").unwrap();
    assert_eq!(v4, ToolVersion { major: 15, minor: Some(8), raw: "15.8".into() });

    let v5 = parse_tool_version("pg_dump (PostgreSQL) 9.6.24").unwrap();
    assert_eq!(v5, ToolVersion { major: 9, minor: Some(6), raw: "9.6.24".into() });

    assert_eq!(parse_tool_version("aucune version ici"), None);
}

#[test]
fn checks_major_version_compatibility_against_server() {
    let pg17 = ToolVersion { major: 17, minor: Some(12), raw: "17.12".into() };
    let pg16 = ToolVersion { major: 16, minor: Some(4), raw: "16.4".into() };
    let pg18 = ToolVersion { major: 18, minor: Some(0), raw: "18.0".into() };

    assert!(check_version_compatibility(PgTool::PgDump, &pg17, Some(170012)).is_none());
    assert!(check_version_compatibility(PgTool::PgDump, &pg18, Some(170012)).is_none());
    let mismatch = check_version_compatibility(PgTool::PgDump, &pg16, Some(170012)).unwrap();
    assert_eq!(mismatch.client_major, 16);
    assert_eq!(mismatch.server_major, 17);
    assert!(mismatch.message().contains("pg_dump 16.4"));
    assert!(mismatch.message().contains("17.12"));
    assert!(mismatch.message().contains("pg_bin_dir"));

    // PostgreSQL 9.x (mineure significative)
    let pg95 = ToolVersion { major: 9, minor: Some(5), raw: "9.5.25".into() };
    assert!(check_version_compatibility(PgTool::PgDump, &pg95, Some(90624)).is_some());
    assert!(check_version_compatibility(PgTool::PgDump, &pg95, Some(90525)).is_none());
}

#[test]
fn builds_pg_env_with_tls_and_never_leaks_password_in_args() {
    let server = sample_server();
    let env = build_pg_env(&server);
    assert!(env.contains(&("PGHOST".into(), "db.example.org".into())));
    assert!(env.contains(&("PGPORT".into(), "55432".into())));
    assert!(env.contains(&("PGUSER".into(), "admin".into())));
    assert!(env.contains(&("PGPASSWORD".into(), "s3cr3t!".into())));
    assert!(env.contains(&("PGSSLMODE".into(), "verify-full".into())));
    assert!(env.contains(&("PGSSLROOTCERT".into(), "/etc/ssl/ca.crt".into())));
    assert!(env.contains(&("PGSSLCERT".into(), "/etc/ssl/client.crt".into())));
    assert!(env.contains(&("PGSSLKEY".into(), "/etc/ssl/client.key".into())));

    let spec = build_backup_command(
        &server,
        &BackupTarget::Database { db: "demo".into() },
        Path::new("/tmp/demo.dump"),
        &BackupOptions::default(),
    );
    assert!(spec.args.iter().all(|a| !a.contains("s3cr3t!")));
    assert!(!format_command_preview(&spec).contains("s3cr3t!"));
}

#[test]
fn builds_backup_command_for_database_schema_table_and_options() {
    let server = sample_server();

    // Base entière en format custom avec options
    let spec_db = build_backup_command(
        &server,
        &BackupTarget::Database { db: "demo".into() },
        Path::new("/tmp/demo.dump"),
        &BackupOptions {
            format: DumpFormat::Custom,
            schema_only: true,
            data_only: false,
            no_owner: true,
            no_privileges: true,
            clean_if_exists: true, // ignoré hors format plain
            dumpall_scope: DumpallScope::All,
        },
    );
    assert_eq!(spec_db.program, PathBuf::from("/usr/lib/postgresql/17/bin/pg_dump"));
    assert_eq!(
        spec_db.args,
        vec![
            "--verbose",
            "--format=c",
            "-d",
            "demo",
            "--schema-only",
            "--no-owner",
            "--no-privileges",
            "-f",
            "/tmp/demo.dump",
        ]
    );

    // Schéma en format plain avec --clean --if-exists
    let spec_schema = build_backup_command(
        &server,
        &BackupTarget::Schema { db: "demo".into(), schema: "Mon Schéma".into() },
        Path::new("/tmp/schema.sql"),
        &BackupOptions {
            format: DumpFormat::Plain,
            clean_if_exists: true,
            ..BackupOptions::default()
        },
    );
    assert_eq!(
        spec_schema.args,
        vec![
            "--verbose",
            "--format=p",
            "-d",
            "demo",
            "--schema",
            "\"Mon Schéma\"",
            "--clean",
            "--if-exists",
            "-f",
            "/tmp/schema.sql",
        ]
    );

    // Table avec mot réservé et guillemet interne en format tar + --data-only
    let spec_table = build_backup_command(
        &server,
        &BackupTarget::Table { db: "demo".into(), schema: "ventes".into(), table: "a\"b".into() },
        Path::new("/tmp/table.tar"),
        &BackupOptions {
            format: DumpFormat::Tar,
            data_only: true,
            schema_only: true, // ignoré quand data_only est actif
            clean_if_exists: true,
            ..BackupOptions::default()
        },
    );
    assert_eq!(
        spec_table.args,
        vec![
            "--verbose",
            "--format=t",
            "-d",
            "demo",
            "--table",
            "\"ventes\".\"a\"\"b\"",
            "--data-only",
            "-f",
            "/tmp/table.tar",
        ]
    );
}

#[test]
fn builds_restore_command_for_pg_restore_and_psql() {
    let mut server = sample_server();
    server.pg_bin_dir = None;

    // pg_restore (custom) avec toutes les options
    let spec_custom = build_restore_command(
        &server,
        "backup_restore_test",
        Path::new("/tmp/demo.dump"),
        ResolvedRestoreFormat::Custom,
        &RestoreOptions {
            format: RestoreFormat::Auto,
            clean: true,
            no_owner: true,
            single_transaction: true,
            ..Default::default()
        },
    );
    assert_eq!(spec_custom.tool, PgTool::PgRestore);
    assert_eq!(spec_custom.program, PathBuf::from("pg_restore"));
    assert_eq!(
        spec_custom.args,
        vec![
            "--verbose",
            "-d",
            "backup_restore_test",
            "--format=c",
            "--clean",
            "--if-exists",
            "--no-owner",
            "--single-transaction",
            "/tmp/demo.dump",
        ]
    );
    assert!(spec_custom.args.iter().all(|a| !a.contains("s3cr3t!")));

    // pg_restore (directory) sans options
    let spec_dir = build_restore_command(
        &server,
        "backup_restore_test",
        Path::new("/tmp/demo_dir"),
        ResolvedRestoreFormat::Directory,
        &RestoreOptions::default(),
    );
    assert_eq!(
        spec_dir.args,
        vec!["--verbose", "-d", "backup_restore_test", "--format=d", "/tmp/demo_dir"]
    );

    // psql pour .sql avec --single-transaction
    let spec_sql = build_restore_command(
        &server,
        "backup_restore_test",
        Path::new("/tmp/demo.sql"),
        ResolvedRestoreFormat::PlainSql,
        &RestoreOptions {
            format: RestoreFormat::Auto,
            clean: true,    // ignoré pour psql
            no_owner: true, // ignoré pour psql
            single_transaction: true,
            ..Default::default()
        },
    );
    assert_eq!(spec_sql.tool, PgTool::Psql);
    assert_eq!(spec_sql.program, PathBuf::from("psql"));
    assert_eq!(
        spec_sql.args,
        vec![
            "-X",
            "-d",
            "backup_restore_test",
            "-v",
            "ON_ERROR_STOP=1",
            "--single-transaction",
            "-f",
            "/tmp/demo.sql",
        ]
    );
}

#[test]
fn deduces_formats_and_updates_extensions() {
    assert_eq!(DumpFormat::from_extension(Path::new("a.dump")), Some(DumpFormat::Custom));
    assert_eq!(DumpFormat::from_extension(Path::new("a.SQL")), Some(DumpFormat::Plain));
    assert_eq!(DumpFormat::from_extension(Path::new("a.tar")), Some(DumpFormat::Tar));
    assert_eq!(DumpFormat::from_extension(Path::new("dossier")), None);

    assert_eq!(apply_format_extension("~/demo-2026.dump", DumpFormat::Plain), "~/demo-2026.sql");
    assert_eq!(apply_format_extension("~/demo-2026.sql", DumpFormat::Directory), "~/demo-2026");
    assert_eq!(apply_format_extension("~/demo-2026", DumpFormat::Tar), "~/demo-2026.tar");

    assert_eq!(
        resolve_restore_format(RestoreFormat::Auto, Path::new("/tmp/a.sql")).unwrap(),
        ResolvedRestoreFormat::PlainSql
    );
    assert_eq!(
        resolve_restore_format(RestoreFormat::Auto, Path::new("/tmp/a.dump")).unwrap(),
        ResolvedRestoreFormat::Custom
    );
    assert_eq!(
        resolve_restore_format(RestoreFormat::Auto, Path::new("/tmp/a.tar")).unwrap(),
        ResolvedRestoreFormat::Tar
    );
    assert!(resolve_restore_format(RestoreFormat::Auto, Path::new("/tmp/inconnu.xyz")).is_err());
}

#[test]
fn formats_default_path_sizes_and_durations() {
    let z: Zoned = "2026-12-08T09:05:03+01:00[Europe/Paris]".parse().unwrap();
    assert_eq!(default_backup_path_at("demo", &z), "~/demo-20261208-090503.dump");
    assert_eq!(default_backup_path_at("a/b", &z), "~/a_b-20261208-090503.dump");

    assert_eq!(format_size(512), "512 o");
    assert_eq!(format_size(2048), "2,0 Ko");
    assert_eq!(format_size(3 * 1024 * 1024), "3,0 Mo");

    assert_eq!(format_duration(Duration::from_millis(420)), "420 ms");
    assert_eq!(format_duration(Duration::from_millis(1500)), "1,5 s");
    assert_eq!(format_duration(Duration::from_secs(75)), "1 min 15 s");
}

#[test]
fn detects_error_and_warning_lines() {
    assert!(is_error_line("pg_dump: error: connection failed"));
    assert!(is_error_line("psql:file.sql:12: ERROR:  relation \"x\" already exists"));
    assert!(is_error_line("pg_dump: erreur : échec de la connexion"));
    assert!(!is_error_line("pg_dump: reading extensions"));
    assert!(!is_error_line("pg_restore: creating TABLE \"ventes.clients\""));
    assert!(is_warning_line("pg_restore: warning: errors ignored on restore: 1"));
}

#[test]
fn backup_form_navigation_mutual_exclusion_and_rendering() {
    let rt = Runtime::new().unwrap();
    let mut panel = BackupPanel::default();
    let server = sample_server();
    panel.open_backup(
        server,
        Some(170012),
        BackupTarget::Table { db: "demo".into(), schema: "ventes".into(), table: "clients".into() },
        &rt,
    );
    assert!(panel.is_open());

    // Passer au format et basculer en Plain
    panel.on_key(key(KeyCode::Tab), &rt);
    panel.on_key(key(KeyCode::Right), &rt);
    if let Mode::BackupForm(form) = &panel.mode {
        assert_eq!(form.options.format, DumpFormat::Plain);
        assert!(form.path_input.lines().join("").ends_with(".sql"));
    } else {
        panic!("attendu BackupForm");
    }

    // Cocher schema_only puis data_only (mutuellement exclusifs)
    panel.on_key(key(KeyCode::Down), &rt); // SchemaOnly
    panel.on_key(key(KeyCode::Char(' ')), &rt);
    panel.on_key(key(KeyCode::Down), &rt); // DataOnly
    panel.on_key(key(KeyCode::Char(' ')), &rt);
    if let Mode::BackupForm(form) = &panel.mode {
        assert!(!form.options.schema_only);
        assert!(form.options.data_only);
    }

    // Rendu normal et minuscule sans panique
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| panel.draw(f, f.area())).unwrap();
    let mut tiny = Terminal::new(TestBackend::new(15, 6)).unwrap();
    tiny.draw(|f| panel.draw(f, f.area())).unwrap();

    panel.on_key(key(KeyCode::Esc), &rt);
    assert!(!panel.is_open());
}

#[test]
fn restore_form_requires_explicit_confirmation_and_renders() {
    let rt = Runtime::new().unwrap();
    let tmp_dir = std::env::temp_dir().join(format!("pgtui-backup-test-{}", std::process::id()));
    let _ = fs::create_dir_all(&tmp_dir);
    let sql_file = tmp_dir.join("test.sql");
    fs::write(&sql_file, "SELECT 1;\n").unwrap();

    let mut panel = BackupPanel::default();
    panel.open_restore(sample_server(), Some(170012), "backup_restore_test".into(), &rt);

    // Simule la détection réussie de psql
    if let Mode::RestoreForm(form) = &mut panel.mode {
        form.probe_rx = None;
        form.psql_status = ToolStatus::Ready {
            path: PathBuf::from("psql"),
            version: Some(ToolVersion { major: 17, minor: Some(12), raw: "17.12".into() }),
            mismatch: None,
        };
        form.path_input = new_single_line_textarea(&sql_file.to_string_lossy());
    }

    // Entrée ouvre la confirmation explicite sans lancer tout de suite
    let msg = panel.on_key(key(KeyCode::Enter), &rt).unwrap();
    assert!(msg.contains("Confirmer la restauration"));
    if let Mode::RestoreForm(form) = &panel.mode {
        assert!(form.confirm.is_some());
    } else {
        panic!("attendu RestoreForm en confirmation");
    }

    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| panel.draw(f, f.area())).unwrap();

    // 'n' annule la confirmation et revient au formulaire
    panel.on_key(key(KeyCode::Char('n')), &rt);
    if let Mode::RestoreForm(form) = &panel.mode {
        assert!(form.confirm.is_none());
    }

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn process_cancellation_kills_running_child() {
    let rt = Runtime::new().unwrap();
    let mut panel = BackupPanel::default();
    let spec = CommandSpec {
        tool: PgTool::PgDump,
        program: PathBuf::from("sh"),
        args: vec!["-c".into(), "echo 'debut'; exec sleep 30".into()],
        env: Vec::new(),
    };
    panel.start_process(
        &rt,
        OperationKind::Backup {
            target: BackupTarget::Database { db: "demo".into() },
            format: DumpFormat::Custom,
        },
        "local".into(),
        "/tmp/x.dump".into(),
        PathBuf::from("/tmp/x.dump"),
        spec,
    );

    // Attend la première ligne
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        panel.tick();
        if let Mode::Running(view) = &panel.mode
            && !view.lines.is_empty()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    // Annule via Échap
    panel.on_key(key(KeyCode::Esc), &rt);

    let wait_start = Instant::now();
    while wait_start.elapsed() < Duration::from_secs(3) {
        panel.tick();
        if let Mode::Running(view) = &panel.mode
            && matches!(view.state, RunState::Finished(_))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    if let Mode::Running(view) = &panel.mode {
        match &view.state {
            RunState::Finished(sum) => {
                assert!(sum.cancelled);
                assert!(!sum.success);
            }
            RunState::Running { .. } => panic!("le processus aurait dû être tué"),
        }
    } else {
        panic!("attendu Mode::Running terminé");
    }

    // Rendu du panneau terminé puis fermeture par Échap
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| panel.draw(f, f.area())).unwrap();
    panel.on_key(key(KeyCode::Esc), &rt);
    assert!(!panel.is_open());
}

#[test]
fn probe_detects_missing_and_outdated_pg_dump_via_pg_bin_dir() {
    let rt = Runtime::new().unwrap();
    let tmp_dir = std::env::temp_dir().join(format!("pgtui-probe-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();

    // 1. Binaire absent dans pg_bin_dir
    let missing = rt.block_on(probe_tool(PgTool::PgDump, Some(tmp_dir.clone()), Some(170012)));
    assert!(matches!(missing, ToolStatus::Missing { tool: PgTool::PgDump, .. }));
    let msg = missing.blocking_error().unwrap();
    assert!(msg.contains("pg_dump"));
    assert!(msg.contains("pg_bin_dir"));

    // 2. Faux pg_dump version 15.8 contre serveur PG 17.12 → version majeure inférieure
    let fake_dump = tmp_dir.join("pg_dump");
    fs::write(&fake_dump, "#!/bin/sh\necho 'pg_dump (PostgreSQL) 15.8'\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&fake_dump).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_dump, perms).unwrap();
    }
    let outdated = rt.block_on(probe_tool(PgTool::PgDump, Some(tmp_dir.clone()), Some(170012)));
    let err =
        outdated.blocking_error().expect("version 15 doit être signalée incompatible avec PG 17");
    assert!(err.contains("15.8"));
    assert!(err.contains("17.12"));

    // 3. Même faux pg_dump contre serveur PG 15.8 → compatible
    let ok = rt.block_on(probe_tool(PgTool::PgDump, Some(tmp_dir.clone()), Some(150008)));
    assert!(ok.blocking_error().is_none());

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn measures_file_and_directory_sizes_and_detects_pgdmp_magic() {
    let tmp_dir = std::env::temp_dir().join(format!("pgtui-size-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();

    let dump_no_ext = tmp_dir.join("archive_sans_ext");
    fs::write(&dump_no_ext, b"PGDMP12345").unwrap();
    assert_eq!(measure_path_size(&dump_no_ext), Some(FileSizeInfo::File(10)));
    assert_eq!(
        resolve_restore_format(RestoreFormat::Auto, &dump_no_ext).unwrap(),
        ResolvedRestoreFormat::Custom
    );

    let sub = tmp_dir.join("dir_dump");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("toc.dat"), b"1234").unwrap();
    fs::write(sub.join("1234.dat.gz"), b"123456").unwrap();
    assert_eq!(measure_path_size(&sub), Some(FileSizeInfo::Directory { bytes: 10, files: 2 }));
    assert_eq!(
        resolve_restore_format(RestoreFormat::Auto, &sub).unwrap(),
        ResolvedRestoreFormat::Directory
    );

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn app_guards_reject_backup_and_restore_on_ineligible_nodes() {
    let cfg = crate::config::Config { servers: vec![sample_server()] };
    let mut app = crate::app::App::new(cfg).unwrap();

    // Curseur sur le nœud Serveur : b ouvre pg_dumpall, R affiche un message clair
    app.on_key(key(KeyCode::Char('b')));
    assert!(app.backup.is_open());
    assert!(app.status.contains("pg_dumpall"));
    app.on_key(key(KeyCode::Esc));
    assert!(!app.backup.is_open());

    app.on_key(key(KeyCode::Char('R')));
    assert!(!app.backup.is_open());
    assert!(app.status.contains("Sélectionne une base"));
}

#[test]
#[ignore = "nécessite PostgreSQL sur localhost:55432 et PGTUI_E2E_BIN_DIR"]
fn integration_postgres_backup_and_restore_all_formats() {
    use crate::db::Db;

    let bin_dir =
        PathBuf::from(std::env::var("PGTUI_E2E_BIN_DIR").expect(
            "définis PGTUI_E2E_BIN_DIR vers le dossier des binaires pg_dump/pg_restore/psql",
        ));
    let server = Server {
        group: None,
        name: "test".into(),
        host: "localhost".into(),
        port: crate::testenv::port(),
        user: "postgres".into(),
        password: Some("postgres".into()),
        dbname: "postgres".into(),
        sslmode: SslMode::Disable,
        sslrootcert: None,
        sslcert: None,
        sslkey: None,
        pg_bin_dir: Some(bin_dir),
        color: None,
        read_only: false,
        ssh_host: None,
        ssh_port: 22,
        ssh_user: None,
        ssh_key: None,
        ssh_password: None,
        ssh_key_passphrase: None,
        password_command: None,
        ssm_target: None,
        ssm_region: None,
        ssm_profile: None,
    };

    let rt = Runtime::new().unwrap();
    let tmp_dir = std::env::temp_dir().join(format!("pgtui-e2e-dumps-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();

    // Prépare une base propre backup_restore_test et récupère la version du serveur + le nombre de lignes de demo.ventes.clients
    let (server_ver, expected_clients): (u32, String) = rt.block_on(async {
        let admin = Db::connect(&server, "postgres").await.expect("connexion postgres");
        let _ = admin
            .run("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'backup_restore_test' AND pid <> pg_backend_pid();")
            .await;
        admin.run("DROP DATABASE IF EXISTS backup_restore_test;").await.unwrap();
        admin.run("CREATE DATABASE backup_restore_test;").await.unwrap();

        let demo = Db::connect(&server, "demo").await.expect("connexion demo");
        let count = demo.scalar("SELECT count(*)::text FROM ventes.clients;").await.unwrap().unwrap();
        (demo.version_num, count)
    });

    let wait_probe_backup = |panel: &mut BackupPanel| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            panel.tick();
            if let Mode::BackupForm(f) = &panel.mode
                && !matches!(f.tool_status, ToolStatus::Checking)
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timeout détection pg_dump");
    };

    let wait_probe_restore = |panel: &mut BackupPanel| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            panel.tick();
            if let Mode::RestoreForm(f) = &panel.mode
                && !matches!(f.pg_restore_status, ToolStatus::Checking)
                && !matches!(f.psql_status, ToolStatus::Checking)
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timeout détection pg_restore/psql");
    };

    let wait_finish = |panel: &mut BackupPanel| -> RunSummary {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            panel.tick();
            if let Mode::Running(v) = &panel.mode
                && let RunState::Finished(sum) = &v.state
            {
                return sum.clone();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timeout exécution sauvegarde/restauration");
    };

    let mut panel = BackupPanel::default();

    // 1. Sauvegarde Custom du schéma ventes
    let custom_path = tmp_dir.join("ventes.dump");
    panel.open_backup(
        server.clone(),
        Some(server_ver),
        BackupTarget::Schema { db: "demo".into(), schema: "ventes".into() },
        &rt,
    );
    wait_probe_backup(&mut panel);
    if let Mode::BackupForm(f) = &mut panel.mode {
        assert!(f.tool_status.blocking_error().is_none(), "statut pg_dump : {:?}", f.tool_status);
        f.path_input = new_single_line_textarea(&custom_path.to_string_lossy());
        f.options.format = DumpFormat::Custom;
    }
    panel.on_key(key(KeyCode::Enter), &rt);
    let sum = wait_finish(&mut panel);
    assert!(sum.success, "échec backup custom : {:?}", sum.errors);
    assert!(matches!(sum.file_size, Some(FileSizeInfo::File(n)) if n > 0));
    if let Mode::Running(v) = &panel.mode {
        assert!(!v.lines.is_empty(), "attendu des lignes --verbose");
    }
    panel.on_key(key(KeyCode::Esc), &rt);

    // 2. Restauration Custom dans backup_restore_test (avec confirmation explicite)
    panel.open_restore(server.clone(), Some(server_ver), "backup_restore_test".into(), &rt);
    wait_probe_restore(&mut panel);
    if let Mode::RestoreForm(f) = &mut panel.mode {
        f.path_input = new_single_line_textarea(&custom_path.to_string_lossy());
        f.options.no_owner = true;
        f.options.single_transaction = true;
    }
    panel.on_key(key(KeyCode::Enter), &rt); // ouvre confirmation
    panel.on_key(key(KeyCode::Char('o')), &rt); // confirme
    let sum = wait_finish(&mut panel);
    assert!(sum.success, "échec restore custom : {:?}", sum.errors);
    panel.on_key(key(KeyCode::Esc), &rt);

    // Vérifie les données restaurées
    let restored_clients = rt.block_on(async {
        let db = Db::connect(&server, "backup_restore_test").await.unwrap();
        db.scalar("SELECT count(*)::text FROM ventes.clients;").await.unwrap().unwrap()
    });
    assert_eq!(restored_clients, expected_clients);

    // 3. Sauvegarde Plain SQL de la table ventes.clients avec --clean --if-exists --no-owner
    let sql_path = tmp_dir.join("clients.sql");
    panel.open_backup(
        server.clone(),
        Some(server_ver),
        BackupTarget::Table { db: "demo".into(), schema: "ventes".into(), table: "clients".into() },
        &rt,
    );
    wait_probe_backup(&mut panel);
    if let Mode::BackupForm(f) = &mut panel.mode {
        f.path_input = new_single_line_textarea(&sql_path.to_string_lossy());
        f.options.format = DumpFormat::Plain;
        f.options.clean_if_exists = true;
        f.options.no_owner = true;
    }
    panel.on_key(key(KeyCode::Enter), &rt);
    let sum = wait_finish(&mut panel);
    assert!(sum.success, "échec backup plain : {:?}", sum.errors);
    let sql_text = fs::read_to_string(&sql_path).unwrap();
    assert!(sql_text.contains("DROP TABLE IF EXISTS"));
    assert!(sql_text.contains("CREATE TABLE ventes.clients"));
    panel.on_key(key(KeyCode::Esc), &rt);

    // 4. Restauration Plain SQL via psql -f --single-transaction
    // Supprime d'abord les vues qui dépendent de ventes.clients (tout en gardant la fonction trigger ventes.trg)
    rt.block_on(async {
        let db = Db::connect(&server, "backup_restore_test").await.unwrap();
        db.run(
            "DROP VIEW IF EXISTS ventes.v_clients; DROP MATERIALIZED VIEW IF EXISTS ventes.mv_nb;",
        )
        .await
        .unwrap();
    });
    panel.open_restore(server.clone(), Some(server_ver), "backup_restore_test".into(), &rt);
    wait_probe_restore(&mut panel);
    if let Mode::RestoreForm(f) = &mut panel.mode {
        f.path_input = new_single_line_textarea(&sql_path.to_string_lossy());
        f.options.single_transaction = true;
    }
    panel.on_key(key(KeyCode::Enter), &rt);
    panel.on_key(key(KeyCode::Char('o')), &rt);
    let sum = wait_finish(&mut panel);
    assert!(sum.success, "échec restore plain : {:?}", sum.errors);
    panel.on_key(key(KeyCode::Esc), &rt);

    let restored_clients_sql = rt.block_on(async {
        let db = Db::connect(&server, "backup_restore_test").await.unwrap();
        db.scalar("SELECT count(*)::text FROM ventes.clients;").await.unwrap().unwrap()
    });
    assert_eq!(restored_clients_sql, expected_clients);

    // 5. Sauvegarde Directory (-Fd) du schéma ventes puis restauration avec --clean
    let dir_path = tmp_dir.join("ventes_dir");
    panel.open_backup(
        server.clone(),
        Some(server_ver),
        BackupTarget::Schema { db: "demo".into(), schema: "ventes".into() },
        &rt,
    );
    wait_probe_backup(&mut panel);
    if let Mode::BackupForm(f) = &mut panel.mode {
        f.path_input = new_single_line_textarea(&dir_path.to_string_lossy());
        f.options.format = DumpFormat::Directory;
    }
    panel.on_key(key(KeyCode::Enter), &rt);
    let sum = wait_finish(&mut panel);
    assert!(sum.success, "échec backup directory : {:?}", sum.errors);
    assert!(
        matches!(sum.file_size, Some(FileSizeInfo::Directory { bytes, files }) if bytes > 0 && files >= 2)
    );
    panel.on_key(key(KeyCode::Esc), &rt);

    rt.block_on(async {
        let db = Db::connect(&server, "backup_restore_test").await.unwrap();
        db.run("DROP SCHEMA IF EXISTS ventes CASCADE;").await.unwrap();
    });
    panel.open_restore(server.clone(), Some(server_ver), "backup_restore_test".into(), &rt);
    wait_probe_restore(&mut panel);
    if let Mode::RestoreForm(f) = &mut panel.mode {
        f.path_input = new_single_line_textarea(&dir_path.to_string_lossy());
        f.options.clean = true;
        f.options.no_owner = true;
    }
    panel.on_key(key(KeyCode::Enter), &rt);
    panel.on_key(key(KeyCode::Char('o')), &rt);
    let sum = wait_finish(&mut panel);
    assert!(sum.success, "échec restore directory : {:?}", sum.errors);
    panel.on_key(key(KeyCode::Esc), &rt);

    // 6. Sauvegarde Tar de la table réservée ventes."user" + restauration Tar
    let tar_path = tmp_dir.join("user.tar");
    panel.open_backup(
        server.clone(),
        Some(server_ver),
        BackupTarget::Table { db: "demo".into(), schema: "ventes".into(), table: "user".into() },
        &rt,
    );
    wait_probe_backup(&mut panel);
    if let Mode::BackupForm(f) = &mut panel.mode {
        f.path_input = new_single_line_textarea(&tar_path.to_string_lossy());
        f.options.format = DumpFormat::Tar;
    }
    panel.on_key(key(KeyCode::Enter), &rt);
    let sum = wait_finish(&mut panel);
    assert!(sum.success, "échec backup tar : {:?}", sum.errors);
    panel.on_key(key(KeyCode::Esc), &rt);

    panel.open_restore(server.clone(), Some(server_ver), "backup_restore_test".into(), &rt);
    wait_probe_restore(&mut panel);
    if let Mode::RestoreForm(f) = &mut panel.mode {
        f.path_input = new_single_line_textarea(&tar_path.to_string_lossy());
        f.options.clean = true;
        f.options.no_owner = true;
    }
    panel.on_key(key(KeyCode::Enter), &rt);
    panel.on_key(key(KeyCode::Char('o')), &rt);
    let sum = wait_finish(&mut panel);
    assert!(sum.success, "échec restore tar : {:?}", sum.errors);
    panel.on_key(key(KeyCode::Esc), &rt);

    // 7. Erreur SQL remontée dans le résumé
    let bad_sql = tmp_dir.join("invalide.sql");
    fs::write(&bad_sql, "SELECT * FROM table_qui_nexiste_pas_du_tout;\n").unwrap();
    panel.open_restore(server, Some(server_ver), "backup_restore_test".into(), &rt);
    wait_probe_restore(&mut panel);
    if let Mode::RestoreForm(f) = &mut panel.mode {
        f.path_input = new_single_line_textarea(&bad_sql.to_string_lossy());
        f.options.single_transaction = true;
    }
    panel.on_key(key(KeyCode::Enter), &rt);
    panel.on_key(key(KeyCode::Char('o')), &rt);
    let sum = wait_finish(&mut panel);
    assert!(!sum.success);
    assert!(!sum.errors.is_empty(), "les erreurs SQL doivent apparaître dans le résumé");

    let _ = fs::remove_dir_all(&tmp_dir);
}
