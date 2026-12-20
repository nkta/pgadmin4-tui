//! Harnais : lance `pgadmin4-tui` dans un pseudo-terminal et lit son écran.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

pub const ROWS: u16 = 50;
pub const COLS: u16 = 140;
/// Délai maximal d'attente d'un texte à l'écran.
pub const TIMEOUT: Duration = Duration::from_secs(15);

/// Séquences envoyées par un terminal xterm pour les touches spéciales.
pub mod key {
    pub const ENTER: &str = "\r";
    pub const TAB: &str = "\t";
    pub const ESC: &str = "\x1b";
    pub const UP: &str = "\x1b[A";
    pub const DOWN: &str = "\x1b[B";
    pub const RIGHT: &str = "\x1b[C";
    pub const LEFT: &str = "\x1b[D";
    pub const BACKSPACE: &str = "\x7f";
    pub const DEL: &str = "\x1b[3~";
    pub const F1: &str = "\x1bOP";
    pub const F2: &str = "\x1bOQ";
    pub const F3: &str = "\x1bOR";
    pub const F4: &str = "\x1bOS";
    pub const F5: &str = "\x1b[15~";
    pub const SHIFT_F10: &str = "\x1b[21;2~";
    pub const CTRL_S: &str = "\x13";
    pub const CTRL_T: &str = "\x14";
    pub const CTRL_U: &str = "\x15";
    pub const CTRL_C: &str = "\x03";
}

/// Port PostgreSQL des tests d'intégration.
pub fn pg_port() -> u16 {
    std::env::var("PGTUI_TEST_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(55432)
}

/// Dossier temporaire propre à un test, supprimé à la fin.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "pgtui-e2e-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// Dossier de config de l'application (`$XDG_CONFIG_HOME/pgadmin4-tui`).
    pub fn config(&self) -> PathBuf {
        let dir = self.0.join("config/pgadmin4-tui");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Le binaire lancé dans un pseudo-terminal.
pub struct Tui {
    pub dir: TempDir,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    parser: Arc<Mutex<vt100::Parser>>,
    raw: Arc<Mutex<Vec<u8>>>,
}

impl Tui {
    /// Lance l'application avec le dossier donné (config déjà écrite ou non).
    pub fn start_in(dir: TempDir) -> Self {
        Self::start_in_env(dir, &[])
    }

    /// Comme `start_in`, avec des variables d'environnement en plus.
    pub fn start_in_env(dir: TempDir, env: &[(&str, &str)]) -> Self {
        let pty = native_pty_system()
            .openpty(PtySize { rows: ROWS, cols: COLS, pixel_width: 0, pixel_height: 0 })
            .expect("ouverture du pseudo-terminal");
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_pgadmin4-tui"));
        cmd.env_clear();
        cmd.env("PATH", std::env::var_os("PATH").unwrap_or_default());
        cmd.env("TERM", "xterm-256color");
        // Relais Docker des outils PostgreSQL (scripts/pgbin-docker).
        if let Some(c) = std::env::var_os("PGTUI_DOCKER_CONTAINER") {
            cmd.env("PGTUI_DOCKER_CONTAINER", c);
        }
        cmd.env("LANG", "C.UTF-8");
        cmd.env("HOME", dir.path());
        cmd.env("XDG_CONFIG_HOME", dir.path().join("config"));
        cmd.env("XDG_DATA_HOME", dir.path().join("data"));
        cmd.env("XDG_STATE_HOME", dir.path().join("state"));
        cmd.cwd(dir.path());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let child = pty.slave.spawn_command(cmd).expect("lancement du binaire");
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().unwrap();
        let writer = pty.master.take_writer().unwrap();
        let parser = Arc::new(Mutex::new(vt100::Parser::new(
            ROWS.try_into().unwrap(),
            COLS.try_into().unwrap(),
            0,
        )));
        let raw = Arc::new(Mutex::new(Vec::new()));
        let (p, r) = (parser.clone(), raw.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 65536];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                p.lock().unwrap().process(&buf[..n]);
                r.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });
        Self { dir, master: pty.master, writer, child, parser, raw }
    }

    /// Lance l'application avec un serveur `pg` pointant sur la base de test.
    pub fn start_pg() -> Self {
        let dir = TempDir::new();
        std::fs::write(dir.config().join("config.toml"), pg_config()).unwrap();
        Self::start_in(dir)
    }

    /// Envoie des octets comme s'ils étaient tapés au clavier.
    pub fn send(&mut self, keys: &str) {
        self.writer.write_all(keys.as_bytes()).unwrap();
        self.writer.flush().unwrap();
        // Laisse l'application traiter la touche avant la suivante.
        std::thread::sleep(Duration::from_millis(60));
    }

    /// Tape un texte caractère par caractère.
    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.send(c.encode_utf8(&mut [0; 4]));
        }
    }

    /// Colle un texte (« bracketed paste », comme un terminal moderne).
    pub fn paste(&mut self, text: &str) {
        self.send(&format!("\x1b[200~{text}\x1b[201~"));
    }

    /// Clic gauche en (colonne, ligne), comptées à partir de 0 (codage SGR 1006).
    pub fn click(&mut self, x: u16, y: u16) {
        self.send(&format!("\x1b[<0;{};{}M\x1b[<0;{};{}m", x + 1, y + 1, x + 1, y + 1));
    }

    /// Clic droit en (colonne, ligne).
    pub fn right_click(&mut self, x: u16, y: u16) {
        self.send(&format!("\x1b[<2;{};{}M\x1b[<2;{};{}m", x + 1, y + 1, x + 1, y + 1));
    }

    /// Double-clic en (colonne, ligne).
    pub fn double_click(&mut self, x: u16, y: u16) {
        let press = format!("\x1b[<0;{};{}M\x1b[<0;{};{}m", x + 1, y + 1, x + 1, y + 1);
        self.send(&format!("{press}{press}"));
    }

    /// Glisser avec le bouton gauche de (x0, y0) à (x1, y1).
    pub fn drag(&mut self, x0: u16, y0: u16, x1: u16, y1: u16) {
        self.send(&format!("\x1b[<0;{};{}M", x0 + 1, y0 + 1));
        self.send(&format!("\x1b[<32;{};{}M", x1 + 1, y1 + 1));
        self.send(&format!("\x1b[<0;{};{}m", x1 + 1, y1 + 1));
    }

    /// Crans de molette en (colonne, ligne) : `n > 0` vers le bas, `n < 0` vers le haut.
    pub fn wheel(&mut self, x: u16, y: u16, n: i32) {
        let b = if n > 0 { 65 } else { 64 };
        for _ in 0..n.unsigned_abs() {
            self.send(&format!("\x1b[<{b};{};{}M", x + 1, y + 1));
        }
    }

    /// Position (colonne, ligne) de la première occurrence de `needle` à l'écran,
    /// en cellules (un caractère large compte pour deux colonnes).
    pub fn find(&self, needle: &str) -> Option<(u16, u16)> {
        let parser = self.parser.lock().unwrap();
        let s = parser.screen();
        for row in 0..ROWS {
            // Texte de la ligne et colonne d'écran de chaque caractère.
            let mut text = String::new();
            let mut cols = Vec::new();
            for col in 0..COLS {
                let Some(cell) = s.cell(row, col) else { continue };
                if cell.is_wide_continuation() {
                    continue;
                }
                let c = cell.contents();
                let c = if c.is_empty() { " " } else { c };
                for _ in c.chars() {
                    cols.push(col);
                }
                text.push_str(c);
            }
            if let Some(i) = text.find(needle) {
                let idx = text[..i].chars().count();
                return Some((cols[idx], row));
            }
        }
        None
    }

    /// Attend `needle` à l'écran et renvoie sa position.
    pub fn locate(&self, needle: &str) -> (u16, u16) {
        self.wait_for(needle);
        self.find(needle).unwrap()
    }

    /// Contenu actuel de l'écran (lignes sans espaces de fin).
    pub fn screen(&self) -> String {
        let parser = self.parser.lock().unwrap();
        parser
            .screen()
            .rows(0, COLS)
            .map(|r| r.trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Attend qu'un texte apparaisse à l'écran ; échoue avec l'écran sinon.
    pub fn wait_for(&self, needle: &str) -> String {
        self.wait_until(needle, |s| s.contains(needle))
    }

    /// Attend qu'un texte disparaisse de l'écran.
    pub fn wait_gone(&self, needle: &str) -> String {
        self.wait_until(&format!("disparition de {needle:?}"), |s| !s.contains(needle))
    }

    pub fn wait_until(&self, what: &str, ok: impl Fn(&str) -> bool) -> String {
        let start = Instant::now();
        loop {
            let s = self.screen();
            if ok(&s) {
                return s;
            }
            if start.elapsed() > TIMEOUT {
                panic!("attente dépassée : {what}\n----- écran -----\n{s}\n-----------------");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Passe à la zone dont le titre commence par `title` (bordure épaisse = active).
    pub fn focus(&mut self, title: &str) {
        let marker = format!("┏ {title}");
        for _ in 0..4 {
            if self.screen().contains(&marker) || self.title_has_accent(title) {
                return;
            }
            self.send(key::TAB);
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("zone {title:?} jamais active\n{}", self.screen());
    }

    /// Attend que la zone `title` devienne active (sans appuyer sur Tab).
    pub fn wait_focused(&self, title: &str) {
        let marker = format!("┏ {title}");
        self.wait_until(&format!("zone active {title}"), |s| {
            s.contains(&marker) || self.title_has_accent(title)
        });
    }

    /// Thème moderne : le titre de la zone active est dessiné en couleur d'accent (or).
    fn title_has_accent(&self, title: &str) -> bool {
        let Some((x, y)) = self.find(&format!("╭ {title}")) else { return false };
        let parser = self.parser.lock().unwrap();
        parser
            .screen()
            .cell(y, x + 2)
            .is_some_and(|c| c.fgcolor() == vt100::Color::Rgb(214, 170, 90))
    }

    /// Ligne sélectionnée de l'arbre (affichée en vidéo inverse), ou `None`.
    pub fn selected_tree_line(&self) -> Option<String> {
        let parser = self.parser.lock().unwrap();
        let s = parser.screen();
        (1..ROWS - 1)
            .find(|&r| {
                s.cell(r, 3)
                    .is_some_and(|c| c.inverse() || c.bgcolor() == vt100::Color::Rgb(58, 58, 62))
            })
            .map(|r| {
                s.rows(0, 35)
                    .nth(r as usize)
                    .unwrap_or_default()
                    .trim_matches(['┃', '│', ' '])
                    .to_string()
            })
    }

    /// Déplace la sélection de l'arbre jusqu'à la ligne `label` (vers le bas, puis vers le haut).
    pub fn select_tree(&mut self, label: &str) {
        let mut dir = key::DOWN;
        let mut same = 0;
        let mut last = None;
        for _ in 0..600 {
            let cur = self.selected_tree_line();
            if cur.as_deref().is_some_and(|l| tree_label(l) == label) {
                return;
            }
            // Bas de l'arbre atteint (la sélection ne bouge plus) : on remonte.
            if cur == last {
                same += 1;
                if same >= 3 && dir == key::DOWN {
                    dir = key::UP;
                    same = 0;
                } else if same >= 3 {
                    break;
                }
            } else {
                same = 0;
            }
            last = cur;
            self.send(dir);
        }
        panic!("{label:?} introuvable dans l'arbre\n{}", self.screen());
    }

    /// Sélectionne puis déplie chaque nœud du chemin, sauf le dernier (seulement sélectionné).
    pub fn open_tree(&mut self, path: &[&str]) {
        for (i, label) in path.iter().enumerate() {
            self.select_tree(label);
            if i + 1 < path.len() {
                self.send(key::RIGHT);
                let start = Instant::now();
                while !self.selected_tree_line().is_some_and(|l| l.starts_with('▾')) {
                    if start.elapsed() > TIMEOUT {
                        panic!("{label:?} ne se déplie pas\n{}", self.screen());
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                // Les enfants arrivent avec la flèche ▾ (chargement asynchrone terminé).
                self.wait_gone("chargement");
            }
        }
    }

    /// Octets bruts reçus du programme depuis le lancement.
    pub fn raw(&self) -> Vec<u8> {
        self.raw.lock().unwrap().clone()
    }

    /// Attend la fin du programme et renvoie son code de sortie.
    pub fn wait_exit(&mut self) -> u32 {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.exit_code();
            }
            if start.elapsed() > TIMEOUT {
                panic!("le programme ne s'est pas arrêté\n{}", self.screen());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Tui {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Libellé d'une ligne d'arbre, sans indentation, flèche ni icône.
pub fn tree_label(line: &str) -> &str {
    let line = line.trim_matches(['┃', '│', ' ']);
    let line = line.trim_start_matches(['▸', '▾', ' ']);
    // Icône (un caractère non alphanumérique ASCII, ex. « ƒ ») suivie d'une espace.
    match line.split_once(' ') {
        Some((icon, rest)) if !icon.chars().any(|c| c.is_ascii_alphanumeric()) => rest.trim(),
        _ => line.trim(),
    }
}

/// Dossier des outils PostgreSQL (`pg_dump`, `psql`…) : `PGTUI_E2E_BIN_DIR`.
/// Absent : les scénarios qui en ont besoin sont sautés.
pub fn pg_bin_dir() -> Option<String> {
    std::env::var("PGTUI_E2E_BIN_DIR").ok().filter(|d| !d.is_empty())
}

/// Config d'un serveur `pg` vers la base de test.
pub fn pg_config() -> String {
    let mut cfg = format!(
        "[[servers]]\nname = \"pg\"\nhost = \"localhost\"\nport = {}\nuser = \"postgres\"\n\
         password = \"postgres\"\ndbname = \"demo\"\n",
        pg_port()
    );
    if let Some(dir) = pg_bin_dir() {
        cfg.push_str(&format!("pg_bin_dir = {dir:?}\n"));
    }
    cfg
}

/// Exécute du SQL sur la base `demo` (préparation et vérification des tests).
/// Renvoie les lignes du dernier résultat, valeurs en texte.
pub fn sql(query: &str) -> Vec<Vec<Option<String>>> {
    sql_in("demo", query)
}

/// Comme `sql`, sur la base `db`.
pub fn sql_in(db: &str, query: &str) -> Vec<Vec<Option<String>>> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let conn_str = format!(
            "host=localhost port={} user=postgres password=postgres dbname={db}",
            pg_port()
        );
        let (client, conn) =
            tokio_postgres::connect(&conn_str, tokio_postgres::NoTls).await.expect("connexion PG");
        tokio::spawn(conn);
        let mut rows = Vec::new();
        for msg in client.simple_query(query).await.expect("requête de test") {
            match msg {
                tokio_postgres::SimpleQueryMessage::RowDescription(_) => rows.clear(),
                tokio_postgres::SimpleQueryMessage::Row(r) => {
                    rows.push((0..r.len()).map(|i| r.get(i).map(str::to_string)).collect())
                }
                _ => {}
            }
        }
        rows
    })
}

/// Première valeur du résultat (`None` si vide ou `NULL`).
pub fn sql_value(query: &str) -> Option<String> {
    sql(query).into_iter().next().and_then(|r| r.into_iter().next().flatten())
}
