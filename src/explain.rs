//! Plan d'exécution PostgreSQL (`EXPLAIN` / `EXPLAIN ANALYZE`), inspiré de pgAdmin4
//! et de la mise en évidence d'explain.depesz.com.
//!
//! - `F7` : `EXPLAIN (FORMAT JSON)` (coûts et lignes estimés, sans exécuter la requête).
//! - `F8` / `Maj+F7` : `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` (exécution réelle).
//!   Pour toute requête modifiant des données (`INSERT`, `UPDATE`, `DELETE`, `MERGE`,
//!   CTE modifiant des données, `SELECT INTO`, `CREATE TABLE AS`…), l'exécution est
//!   enveloppée dans `BEGIN … ROLLBACK` pour ne rien modifier en base.
//! - Affichage en panneau arborescent avec navigation (`↑`/`↓`), mise en évidence des
//!   nœuds les plus coûteux en temps exclusif et des erreurs d'estimation (facteur > 10),
//!   détail JSON complet du nœud (`Entrée`) et résumé des temps en bas.

use std::fmt::Write as _;

use anyhow::{Context, Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Row, Table, TableState, Wrap};
use serde_json::{Map, Value};

use crate::db::Db;

/// Facteur d'estimation au-delà duquel l'erreur est mise en évidence (jaune).
pub const ESTIMATE_WARN_FACTOR: f64 = 10.0;
/// Facteur d'estimation au-delà duquel l'erreur est jugée critique (rouge gras).
pub const ESTIMATE_CRIT_FACTOR: f64 = 100.0;

/// Sens de l'erreur d'estimation entre lignes estimées et lignes réelles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EstimateDirection {
    /// PostgreSQL a sous-estimé le nombre de lignes (réel > estimé).
    Under,
    /// PostgreSQL a surestimé le nombre de lignes (estimé > réel).
    Over,
}

/// Écart entre les lignes estimées (`Plan Rows`) et réelles (`Actual Rows`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowEstimateError {
    /// Facteur multiplicatif (>= 1.0).
    pub factor: f64,
    pub direction: EstimateDirection,
}

/// Niveau de gravité visuel (temps exclusif ou erreur d'estimation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Normal,
    Warn,
    High,
    Critical,
}

/// Compteurs de tampons (`BUFFERS`) d'un nœud.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Buffers {
    pub shared_hit: u64,
    pub shared_read: u64,
    pub shared_dirtied: u64,
    pub shared_written: u64,
    pub local_hit: u64,
    pub local_read: u64,
    pub local_dirtied: u64,
    pub local_written: u64,
    pub temp_read: u64,
    pub temp_written: u64,
}

impl Buffers {
    fn from_map(map: &Map<String, Value>) -> Option<Self> {
        let keys = [
            "Shared Hit Blocks",
            "Shared Read Blocks",
            "Shared Dirtied Blocks",
            "Shared Written Blocks",
            "Local Hit Blocks",
            "Local Read Blocks",
            "Local Dirtied Blocks",
            "Local Written Blocks",
            "Temp Read Blocks",
            "Temp Written Blocks",
        ];
        if !keys.iter().any(|k| map.contains_key(*k)) {
            return None;
        }
        let get = |k: &str| map.get(k).and_then(Value::as_u64).unwrap_or(0);
        Some(Self {
            shared_hit: get("Shared Hit Blocks"),
            shared_read: get("Shared Read Blocks"),
            shared_dirtied: get("Shared Dirtied Blocks"),
            shared_written: get("Shared Written Blocks"),
            local_hit: get("Local Hit Blocks"),
            local_read: get("Local Read Blocks"),
            local_dirtied: get("Local Dirtied Blocks"),
            local_written: get("Local Written Blocks"),
            temp_read: get("Temp Read Blocks"),
            temp_written: get("Temp Written Blocks"),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.shared_hit == 0
            && self.shared_read == 0
            && self.shared_dirtied == 0
            && self.shared_written == 0
            && self.local_hit == 0
            && self.local_read == 0
            && self.local_dirtied == 0
            && self.local_written == 0
            && self.temp_read == 0
            && self.temp_written == 0
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        let mut shared = Vec::new();
        if self.shared_hit > 0 {
            shared.push(format!("hit={}", self.shared_hit));
        }
        if self.shared_read > 0 {
            shared.push(format!("read={}", self.shared_read));
        }
        if self.shared_dirtied > 0 {
            shared.push(format!("dirtied={}", self.shared_dirtied));
        }
        if self.shared_written > 0 {
            shared.push(format!("written={}", self.shared_written));
        }
        if !shared.is_empty() {
            parts.push(format!("shared {}", shared.join(" ")));
        }

        let mut local = Vec::new();
        if self.local_hit > 0 {
            local.push(format!("hit={}", self.local_hit));
        }
        if self.local_read > 0 {
            local.push(format!("read={}", self.local_read));
        }
        if self.local_dirtied > 0 {
            local.push(format!("dirtied={}", self.local_dirtied));
        }
        if self.local_written > 0 {
            local.push(format!("written={}", self.local_written));
        }
        if !local.is_empty() {
            parts.push(format!("local {}", local.join(" ")));
        }

        let mut temp = Vec::new();
        if self.temp_read > 0 {
            temp.push(format!("read={}", self.temp_read));
        }
        if self.temp_written > 0 {
            temp.push(format!("written={}", self.temp_written));
        }
        if !temp.is_empty() {
            parts.push(format!("temp {}", temp.join(" ")));
        }
        parts.join(", ")
    }
}

/// Un nœud aplati de l'arbre du plan d'exécution, prêt pour l'affichage.
#[derive(Debug, Clone)]
pub struct PlanNode {
    /// Profondeur dans l'arbre (0 pour la racine).
    pub depth: usize,
    /// Préfixe graphique d'indentation (`│  ├─ `, `└─ `…).
    pub tree_prefix: String,
    /// Type de nœud PostgreSQL (`Seq Scan`, `Index Scan`, `Hash Join`…).
    pub node_type: String,
    /// Indique si le nœud est exécuté en parallèle (`Parallel Aware`).
    pub parallel_aware: bool,
    /// Relation de parenté (`Outer`, `Inner`, `InitPlan`, `SubPlan`…).
    pub parent_rel: Option<String>,
    /// Nom du sous-plan ou CTE si présent (`InitPlan 1 (returns $0)`, `CTE …`).
    pub subplan_name: Option<String>,
    /// Type de jointure (`Inner`, `Left`, `Right`, `Full`, `Semi`, `Anti`).
    pub join_type: Option<String>,
    /// Opération DML sur `ModifyTable` (`Insert`, `Update`, `Delete`, `Merge`).
    pub operation: Option<String>,
    /// Nom de la table ou relation ciblée.
    pub relation_name: Option<String>,
    /// Schéma éventuel.
    pub schema: Option<String>,
    /// Alias de la relation.
    pub alias: Option<String>,
    /// Nom de l'index utilisé (`Index Scan`, `Bitmap Index Scan`, `Index Only Scan`).
    pub index_name: Option<String>,
    /// Nom de la CTE (`CTE Scan`).
    pub cte_name: Option<String>,
    /// Nom de la fonction (`Function Scan`).
    pub function_name: Option<String>,
    /// Coût de démarrage estimé.
    pub startup_cost: f64,
    /// Coût total estimé.
    pub total_cost: f64,
    /// Coût exclusif estimé (mode sans ANALYZE).
    pub exclusive_cost: f64,
    /// Lignes estimées par boucle (`Plan Rows`).
    pub plan_rows: f64,
    /// Largeur moyenne d'une ligne en octets (`Plan Width`).
    pub plan_width: u64,
    /// Lignes réelles par boucle (si ANALYZE).
    pub actual_rows: Option<f64>,
    /// Nombre de boucles réelles (si ANALYZE).
    pub actual_loops: Option<f64>,
    /// Temps inclusif total en ms (nœud + enfants, corrigé du parallélisme).
    pub inclusive_time_ms: Option<f64>,
    /// Temps exclusif en ms (temps passé uniquement dans ce nœud).
    pub exclusive_time_ms: Option<f64>,
    /// Part du temps total d'exécution (%) pour ce nœud.
    pub exclusive_time_pct: Option<f64>,
    /// Erreur d'estimation entre lignes estimées et réelles.
    pub row_error: Option<RowEstimateError>,
    /// Tampons utilisés par ce nœud (si BUFFERS).
    pub buffers: Option<Buffers>,
    /// Nombre d'enfants directs de ce nœud.
    pub child_count: usize,
    /// Propriétés JSON propres au nœud (toutes les clés sauf `"Plans"`).
    pub raw_properties: Map<String, Value>,
}

impl PlanNode {
    /// Libellé principal du nœud (ex. `Index Scan sur idx_clients (clients)`).
    pub fn display_label(&self) -> String {
        let mut out = String::new();

        if let Some(sub) = &self.subplan_name {
            let _ = write!(out, "[{sub}] ");
        } else if let Some(rel) = &self.parent_rel
            && matches!(rel.as_str(), "InitPlan" | "SubPlan")
        {
            let _ = write!(out, "[{rel}] ");
        }

        if self.parallel_aware && !self.node_type.starts_with("Parallel ") {
            out.push_str("Parallel ");
        }
        out.push_str(&self.node_type);

        if let Some(op) = &self.operation
            && !self.node_type.eq_ignore_ascii_case(op)
        {
            let _ = write!(out, " ({op})");
        }
        if let Some(jt) = &self.join_type
            && jt != "Inner"
        {
            let _ = write!(out, " ({jt})");
        }

        let target = self.target_label();
        if !target.is_empty() {
            let _ = write!(out, " sur {target}");
        }

        if self.actual_loops == Some(0.0) {
            out.push_str(" (jamais exécuté)");
        }

        out
    }

    /// Relation, index, CTE ou fonction ciblée par le nœud.
    pub fn target_label(&self) -> String {
        let rel = self.relation_name.as_deref().map(|r| {
            let qualified = match self.schema.as_deref() {
                Some(s) if !s.is_empty() => format!("{s}.{r}"),
                _ => r.to_string(),
            };
            match self.alias.as_deref() {
                Some(a) if !a.is_empty() && a != r => format!("{qualified} {a}"),
                _ => qualified,
            }
        });

        if let Some(idx) = &self.index_name {
            match rel {
                Some(r) => format!("{idx} ({r})"),
                None => idx.clone(),
            }
        } else if let Some(r) = rel {
            r
        } else if let Some(cte) = &self.cte_name {
            match self.alias.as_deref() {
                Some(a) if !a.is_empty() && a != cte => format!("{cte} ({a})"),
                _ => cte.clone(),
            }
        } else if let Some(func) = &self.function_name {
            match self.alias.as_deref() {
                Some(a) if !a.is_empty() && a != func => format!("{func} ({a})"),
                _ => func.clone(),
            }
        } else if self.node_type == "Subquery Scan" {
            self.alias.clone().unwrap_or_default()
        } else {
            String::new()
        }
    }

    /// Conditions ou informations clés du nœud, pour la ligne d'aperçu rapide en bas.
    pub fn highlight_cond(&self) -> Option<String> {
        const KEYS: &[(&str, &str)] = &[
            ("Index Cond", "Index Cond"),
            ("Hash Cond", "Hash Cond"),
            ("Merge Cond", "Merge Cond"),
            ("Join Filter", "Join Filter"),
            ("Filter", "Filtre"),
            ("Recheck Cond", "Recheck"),
            ("Sort Key", "Tri"),
            ("Group Key", "Groupe"),
            ("One-Time Filter", "Filtre unique"),
        ];
        let mut parts = Vec::new();
        for (key, label) in KEYS {
            if let Some(val) = self.raw_properties.get(*key) {
                let text = match val {
                    Value::String(s) => s.clone(),
                    Value::Array(arr) => arr
                        .iter()
                        .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
                        .collect::<Vec<_>>()
                        .join(", "),
                    other => other.to_string(),
                };
                if !text.is_empty() {
                    parts.push(format!("{label} : {text}"));
                }
            }
        }
        if let Some(removed) =
            self.raw_properties.get("Rows Removed by Filter").and_then(Value::as_u64)
            && removed > 0
        {
            parts.push(format!("Filtrées : {removed}"));
        }
        if parts.is_empty() { None } else { Some(parts.join(" · ")) }
    }

    /// Gravité liée au temps exclusif (ou au coût exclusif si estimation seule).
    pub fn time_severity(&self, root_total_cost: f64, analyzed: bool) -> Severity {
        if analyzed {
            let pct = self.exclusive_time_pct.unwrap_or(0.0);
            if pct >= 50.0 {
                Severity::Critical
            } else if pct >= 25.0 {
                Severity::High
            } else if pct >= 10.0 {
                Severity::Warn
            } else {
                Severity::Normal
            }
        } else if root_total_cost > 0.0 {
            let pct = self.exclusive_cost / root_total_cost * 100.0;
            if pct >= 50.0 {
                Severity::High
            } else if pct >= 25.0 {
                Severity::Warn
            } else {
                Severity::Normal
            }
        } else {
            Severity::Normal
        }
    }

    /// Gravité liée à l'erreur d'estimation de cardinalité.
    pub fn estimate_severity(&self) -> Severity {
        match self.row_error {
            Some(err) if err.factor > ESTIMATE_CRIT_FACTOR => Severity::Critical,
            Some(err) if err.factor > ESTIMATE_WARN_FACTOR => Severity::Warn,
            _ => Severity::Normal,
        }
    }
}

/// Plan d'exécution complet parsé depuis le JSON PostgreSQL.
#[derive(Debug, Clone)]
pub struct ExplainPlan {
    /// Vrai si exécuté avec `ANALYZE` (données réelles présentes).
    pub analyzed: bool,
    /// Vrai si exécuté dans une transaction `BEGIN … ROLLBACK` (requête de modification).
    pub rolled_back: bool,
    /// Liste aplatie des nœuds dans l'ordre préfixe (pour affichage en arbre).
    pub nodes: Vec<PlanNode>,
    /// Temps de planification total en ms (si renvoyé par PostgreSQL).
    pub planning_time_ms: Option<f64>,
    /// Temps d'exécution total en ms (si ANALYZE).
    pub execution_time_ms: Option<f64>,
    /// Temps cumulé des triggers en ms (si présents).
    pub triggers_time_ms: Option<f64>,
    /// Tampons utilisés pendant la planification (si BUFFERS).
    pub planning_buffers: Option<Buffers>,
    /// Coût total estimé du nœud racine.
    pub root_total_cost: f64,
}

impl ExplainPlan {
    /// Message concis pour la barre d'état après exécution.
    pub fn status_line(&self) -> String {
        let mut parts = Vec::new();
        if self.analyzed {
            parts.push("EXPLAIN ANALYZE".to_string());
        } else {
            parts.push("EXPLAIN".to_string());
        }
        parts.push(format!("{} nœud(s)", self.nodes.len()));
        if let Some(p) = self.planning_time_ms {
            parts.push(format!("planif. {}", format_ms(p)));
        }
        if let Some(e) = self.execution_time_ms {
            parts.push(format!("exéc. {}", format_ms(e)));
        } else {
            parts.push(format!("coût {:.2}", self.root_total_cost));
        }
        if self.rolled_back {
            parts.push("ROLLBACK effectué".to_string());
        }
        parts.join(" · ")
    }
}

// ---------- Analyse SQL & exécution ----------

/// Vérifie et nettoie la requête avant de l'envelopper dans `EXPLAIN`.
///
/// Supprime les espaces et points-virgules de fin, vérifie qu'il n'y a qu'une
/// seule instruction (en ignorant les commentaires et littéraux) et qu'elle ne
/// commence pas déjà par `EXPLAIN`.
pub fn prepare_sql(raw: &str) -> Result<String> {
    let tokens = tokenize_sql(raw);
    if tokens.is_empty() {
        return Err(anyhow!("Aucune requête à analyser."));
    }

    // Coupe les points-virgules en fin de requête.
    let mut last_non_semi = tokens.len();
    while last_non_semi > 0 && tokens[last_non_semi - 1].kind == TokenKind::Semicolon {
        last_non_semi -= 1;
    }
    if last_non_semi == 0 {
        return Err(anyhow!("Aucune requête à analyser."));
    }

    let active = &tokens[..last_non_semi];
    if active.iter().any(|t| t.kind == TokenKind::Semicolon) {
        return Err(anyhow!("EXPLAIN ne peut analyser qu'une seule instruction à la fois."));
    }

    if active[0].kind == TokenKind::Word && active[0].upper == "EXPLAIN" {
        return Err(anyhow!(
            "La requête commence déjà par EXPLAIN : retire-le avant d'utiliser F7/F8."
        ));
    }

    // Coupe la chaîne originale juste après le dernier jeton utile (retire les `;` finaux).
    let end_byte = active[active.len() - 1].end;
    Ok(raw[..end_byte].trim().to_string())
}

/// Construit la commande `EXPLAIN (...)` pour une requête déjà nettoyée.
pub fn build_explain_sql(cleaned_sql: &str, analyze: bool) -> String {
    if analyze {
        format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)\n{cleaned_sql}")
    } else {
        format!("EXPLAIN (FORMAT JSON)\n{cleaned_sql}")
    }
}

/// Indique si la requête est susceptible de modifier des données ou le schéma,
/// auquel cas `EXPLAIN ANALYZE` doit être exécuté dans `BEGIN … ROLLBACK`.
///
/// Détecte :
/// - `INSERT`, `UPDATE`, `DELETE`, `MERGE`
/// - CTE modifiant des données (`WITH ... (INSERT|UPDATE|DELETE|MERGE ...) SELECT ...`)
/// - `SELECT ... INTO ...`
/// - `CREATE`, `ALTER`, `DROP`, `TRUNCATE`, `REFRESH`, `COPY`, `CALL`, `DO`, etc.
///
/// Ignore les commentaires (`--`, `/* ... */`), les chaînes (`'...'`, `$tag$...$tag$`)
/// et les identifiants entre guillemets (`"..."`).
#[cfg_attr(not(test), allow(dead_code))]
pub fn is_modifying_query(sql: &str) -> bool {
    let tokens = tokenize_sql(sql);
    let Some(first) = tokens.iter().find(|t| t.kind == TokenKind::Word) else {
        return false;
    };

    match first.upper.as_str() {
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "CREATE" | "ALTER" | "DROP" | "TRUNCATE"
        | "REFRESH" | "COPY" | "CALL" | "DO" | "GRANT" | "REVOKE" | "VACUUM" | "CLUSTER"
        | "REINDEX" | "LOCK" | "IMPORT" => true,
        "WITH" => tokens.iter().any(|t| {
            t.kind == TokenKind::Word
                && matches!(t.upper.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE")
        }),
        "SELECT" => {
            // Détecte `SELECT ... INTO ...` au niveau racine (hors parenthèses).
            let mut depth = 0usize;
            for tok in &tokens {
                match tok.kind {
                    TokenKind::LParen => depth += 1,
                    TokenKind::RParen => depth = depth.saturating_sub(1),
                    TokenKind::Word if depth == 0 && tok.upper == "INTO" => return true,
                    _ => {}
                }
            }
            false
        }
        _ => false,
    }
}

/// Exécute `EXPLAIN` (ou `EXPLAIN ANALYZE, BUFFERS`) sur la connexion PostgreSQL
/// et renvoie le plan parsé.
///
/// Si `analyze` est vrai, la commande est TOUJOURS entourée de `BEGIN` puis
/// `ROLLBACK` (garanti même en cas d'erreur) : la détection syntaxique ne voit pas
/// un `SELECT` qui appelle une fonction modifiant des données.
pub async fn fetch_explain(db: &Db, raw_sql: &str, analyze: bool) -> Result<ExplainPlan> {
    let cleaned = prepare_sql(raw_sql)?;
    let needs_rollback = analyze;
    let explain_sql = build_explain_sql(&cleaned, analyze);

    let res = if needs_rollback {
        db.run("BEGIN").await.context("impossible de démarrer la transaction (BEGIN)")?;
        let outcome = db.run(&explain_sql).await;
        let rollback = db.run("ROLLBACK").await;
        let res = outcome?;
        rollback.context("échec du ROLLBACK après EXPLAIN ANALYZE")?;
        res
    } else {
        db.run(&explain_sql).await?
    };

    let json_text: String = res
        .rows
        .iter()
        .filter_map(|row| row.first().and_then(|c| c.as_deref()))
        .collect::<Vec<_>>()
        .join("\n");

    if json_text.trim().is_empty() {
        return Err(anyhow!("PostgreSQL n'a renvoyé aucun plan JSON."));
    }

    parse_explain_json(&json_text, analyze, needs_rollback)
}

// ---------- Lexer SQL léger ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Word,
    Semicolon,
    LParen,
    RParen,
    Other,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    upper: String,
    end: usize,
}

/// Tokenise sommairement du SQL PostgreSQL en ignorant les commentaires (`--`, `/* ... */`
/// y compris imbriqués), les littéraux `'...'`, les identifiants `"..."` et les chaînes
/// dollar-quotées (`$$...$$`, `$tag$...$tag$`).
fn tokenize_sql(sql: &str) -> Vec<Token> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut tokens = Vec::new();

    while i < len {
        let b = bytes[i];
        // Espaces
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Commentaire de ligne `-- ...`
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Commentaire de bloc `/* ... */` (imbriqué comme PostgreSQL)
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Chaîne simple `'...'` (avec `''` et préfixe `E'...'` géré aussi pour `\'`)
        if b == b'\'' {
            let escaped_mode = i > 0 && matches!(bytes[i - 1], b'e' | b'E');
            i += 1;
            while i < len {
                if escaped_mode && bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\'' {
                    i += 1;
                    if i < len && bytes[i] == b'\'' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            tokens.push(Token { kind: TokenKind::Other, upper: String::new(), end: i });
            continue;
        }
        // Identifiant quoté `"..."`
        if b == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'"' {
                    i += 1;
                    if i < len && bytes[i] == b'"' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            tokens.push(Token { kind: TokenKind::Other, upper: String::new(), end: i });
            continue;
        }
        // Chaîne dollar-quotée `$tag$...$tag$`
        if b == b'$'
            && let Some(tag_end) = parse_dollar_tag(bytes, i)
        {
            let tag = &bytes[i..=tag_end];
            i = tag_end + 1;
            while i + tag.len() <= len {
                if &bytes[i..i + tag.len()] == tag {
                    i += tag.len();
                    break;
                }
                i += 1;
            }
            if i > len {
                i = len;
            }
            tokens.push(Token { kind: TokenKind::Other, upper: String::new(), end: i });
            continue;
        }
        // Point-virgule et parenthèses
        if b == b';' {
            i += 1;
            tokens.push(Token { kind: TokenKind::Semicolon, upper: String::new(), end: i });
            continue;
        }
        if b == b'(' {
            i += 1;
            tokens.push(Token { kind: TokenKind::LParen, upper: String::new(), end: i });
            continue;
        }
        if b == b')' {
            i += 1;
            tokens.push(Token { kind: TokenKind::RParen, upper: String::new(), end: i });
            continue;
        }
        // Mot-clé / identifiant non quoté
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
            {
                i += 1;
            }
            // Préfixe de chaîne `E'...'` / `B'...'` / `X'...'` / `U&'...'`
            if i < len
                && bytes[i] == b'\''
                && i - start == 1
                && matches!(bytes[start], b'e' | b'E' | b'b' | b'B' | b'x' | b'X' | b'n' | b'N')
            {
                continue;
            }
            let upper = sql[start..i].to_ascii_uppercase();
            tokens.push(Token { kind: TokenKind::Word, upper, end: i });
            continue;
        }
        // Autre caractère (opérateurs, nombres, virgules, UTF-8 multi-octets…)
        let ch_len = sql[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
        tokens.push(Token { kind: TokenKind::Other, upper: String::new(), end: i });
    }

    tokens
}

/// Si `bytes[start..]` commence par un tag dollar PostgreSQL valide (`$$` ou `$ident$`),
/// renvoie l'indice du `$` fermant.
fn parse_dollar_tag(bytes: &[u8], start: usize) -> Option<usize> {
    let mut j = start + 1;
    if j >= bytes.len() {
        return None;
    }
    if bytes[j] == b'$' {
        return Some(j);
    }
    if !(bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
        return None;
    }
    j += 1;
    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
        j += 1;
    }
    if j < bytes.len() && bytes[j] == b'$' { Some(j) } else { None }
}

// ---------- Parsing JSON & calcul des temps exclusifs ----------

/// Parse la sortie JSON de `EXPLAIN (FORMAT JSON)` ou `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)`.
pub fn parse_explain_json(
    json_str: &str,
    analyzed: bool,
    rolled_back: bool,
) -> Result<ExplainPlan> {
    let value: Value =
        serde_json::from_str(json_str).context("impossible de lire le JSON du plan d'exécution")?;

    let root_obj = match &value {
        Value::Array(arr) => arr
            .first()
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow!("plan JSON vide ou inattendu"))?,
        Value::Object(obj) => obj,
        _ => return Err(anyhow!("format JSON du plan non reconnu")),
    };

    let plan_val = root_obj
        .get("Plan")
        .ok_or_else(|| anyhow!("champ \"Plan\" manquant dans le JSON EXPLAIN"))?;

    let planning_time_ms = root_obj.get("Planning Time").and_then(Value::as_f64);
    let execution_time_ms = root_obj.get("Execution Time").and_then(Value::as_f64);
    let planning_buffers =
        root_obj.get("Planning").and_then(Value::as_object).and_then(Buffers::from_map);

    let triggers_time_ms = root_obj.get("Triggers").and_then(Value::as_array).and_then(|arr| {
        if arr.is_empty() {
            return None;
        }
        let sum: f64 = arr.iter().filter_map(|t| t.get("Time").and_then(Value::as_f64)).sum();
        Some(sum)
    });

    // Détecte si le plan contient effectivement des temps réels (même si `analyzed` est false).
    let has_actuals = analyzed
        || plan_val.get("Actual Total Time").is_some()
        || plan_val.get("Actual Loops").is_some();

    let mut nodes = Vec::new();
    let mut ancestors_have_next = Vec::new();
    let root_metrics = parse_node_recursive(
        plan_val,
        0,
        true,
        &mut ancestors_have_next,
        1.0,
        has_actuals,
        &mut nodes,
    )?;

    let root_total_cost = nodes.first().map_or(0.0, |n| n.total_cost);

    // Temps total de référence pour les pourcentages de temps exclusif.
    if has_actuals {
        let fallback_root = root_metrics.inclusive_time_ms.unwrap_or(0.0);
        let sum_excl: f64 = nodes.iter().filter_map(|n| n.exclusive_time_ms).sum();
        let reference = execution_time_ms
            .filter(|&t| t > 0.0)
            .or_else(|| (fallback_root > 0.0).then_some(fallback_root))
            .or_else(|| (sum_excl > 0.0).then_some(sum_excl))
            .unwrap_or(0.0);
        for node in &mut nodes {
            if let Some(excl) = node.exclusive_time_ms {
                node.exclusive_time_pct =
                    Some(if reference > 0.0 { (excl / reference * 100.0).min(100.0) } else { 0.0 });
            }
        }
    }

    Ok(ExplainPlan {
        analyzed: has_actuals,
        rolled_back,
        nodes,
        planning_time_ms,
        execution_time_ms,
        triggers_time_ms,
        planning_buffers,
        root_total_cost,
    })
}

struct ChildMetrics {
    inclusive_time_ms: Option<f64>,
    total_cost: f64,
}

fn parse_node_recursive(
    val: &Value,
    depth: usize,
    is_last: bool,
    ancestors_have_next: &mut Vec<bool>,
    inherited_parallel_divisor: f64,
    has_actuals: bool,
    out: &mut Vec<PlanNode>,
) -> Result<ChildMetrics> {
    let map =
        val.as_object().ok_or_else(|| anyhow!("nœud de plan JSON invalide (objet attendu)"))?;

    let str_field = |k: &str| map.get(k).and_then(Value::as_str).map(str::to_string);
    let f64_field = |k: &str| map.get(k).and_then(Value::as_f64);

    let node_type = str_field("Node Type").unwrap_or_else(|| "Inconnu".into());
    let parallel_aware = map.get("Parallel Aware").and_then(Value::as_bool).unwrap_or(false);
    let parent_rel = str_field("Parent Relationship");
    let subplan_name = str_field("Subplan Name");
    let join_type = str_field("Join Type");
    let operation = str_field("Operation");
    let relation_name = str_field("Relation Name");
    let schema = str_field("Schema");
    let alias = str_field("Alias");
    let index_name = str_field("Index Name");
    let cte_name = str_field("CTE Name");
    let function_name = str_field("Function Name");
    let startup_cost = f64_field("Startup Cost").unwrap_or(0.0);
    let total_cost = f64_field("Total Cost").unwrap_or(0.0);
    let plan_rows = f64_field("Plan Rows").unwrap_or(0.0);
    let plan_width = map.get("Plan Width").and_then(Value::as_u64).unwrap_or(0);

    let actual_total_time = f64_field("Actual Total Time");
    let actual_rows = f64_field("Actual Rows");
    let actual_loops = f64_field("Actual Loops");
    let buffers = Buffers::from_map(map);

    // Un InitPlan s'exécute une seule fois (pas multiplié par les workers parallèles).
    let my_divisor =
        if parent_rel.as_deref() == Some("InitPlan") { 1.0 } else { inherited_parallel_divisor };

    // Temps inclusif de ce nœud, corrigé du facteur de parallélisme si sous Gather/Gather Merge.
    let inclusive_time_ms = if has_actuals {
        match (actual_total_time, actual_loops) {
            (_, Some(loops)) if loops <= 0.0 => Some(0.0),
            (Some(t), Some(loops)) => {
                let eff_divisor = my_divisor.min(loops).max(1.0);
                Some((t * loops) / eff_divisor)
            }
            (Some(t), None) => Some(t),
            _ => Some(0.0),
        }
    } else {
        None
    };

    // Facteur d'erreur d'estimation (uniquement si le nœud a réellement été exécuté).
    let row_error = if has_actuals {
        match (actual_rows, actual_loops) {
            (_, Some(loops)) if loops <= 0.0 => None,
            (Some(actual), _) => Some(compute_row_estimate_error(plan_rows, actual)),
            _ => None,
        }
    } else {
        None
    };

    // Préfixe d'indentation graphique de l'arbre.
    let tree_prefix = build_tree_prefix(depth, is_last, ancestors_have_next);

    let children_vals = map.get("Plans").and_then(Value::as_array);
    let child_count = children_vals.map_or(0, Vec::len);

    // Copie toutes les propriétés JSON propres au nœud (hors "Plans" pour ne pas dupliquer le sous-arbre).
    let mut raw_properties = Map::with_capacity(map.len());
    for (k, v) in map {
        if k != "Plans" {
            raw_properties.insert(k.clone(), v.clone());
        }
    }

    // Place le nœud dans la liste aplatie avant ses enfants (ordre préfixe).
    let my_idx = out.len();
    out.push(PlanNode {
        depth,
        tree_prefix,
        node_type: node_type.clone(),
        parallel_aware,
        parent_rel,
        subplan_name,
        join_type,
        operation,
        relation_name,
        schema,
        alias,
        index_name,
        cte_name,
        function_name,
        startup_cost,
        total_cost,
        exclusive_cost: total_cost,
        plan_rows,
        plan_width,
        actual_rows,
        actual_loops,
        inclusive_time_ms,
        exclusive_time_ms: None,
        exclusive_time_pct: None,
        row_error,
        buffers,
        child_count,
        raw_properties,
    });

    // Diviseur de parallélisme transmis aux enfants (Gather / Gather Merge avec workers lancés).
    let single_copy = map.get("Single Copy").and_then(Value::as_bool).unwrap_or(false);
    let workers_launched = map.get("Workers Launched").and_then(Value::as_u64).unwrap_or(0);
    let child_divisor = if !single_copy
        && workers_launched > 0
        && matches!(node_type.as_str(), "Gather" | "Gather Merge")
    {
        (workers_launched + 1) as f64
    } else {
        my_divisor
    };

    let mut children_time_sum = 0.0;
    let mut children_cost_sum = 0.0;

    if let Some(children) = children_vals {
        if depth > 0 {
            ancestors_have_next.push(!is_last);
        }
        let n = children.len();
        for (i, child) in children.iter().enumerate() {
            let child_is_last = i + 1 == n;
            let m = parse_node_recursive(
                child,
                depth + 1,
                child_is_last,
                ancestors_have_next,
                child_divisor,
                has_actuals,
                out,
            )?;
            if let Some(ct) = m.inclusive_time_ms {
                children_time_sum += ct;
            }
            children_cost_sum += m.total_cost;
        }
        if depth > 0 {
            ancestors_have_next.pop();
        }
    }

    // Temps exclusif = temps inclusif du nœud moins somme des temps inclusifs des enfants directs.
    if let Some(incl) = inclusive_time_ms {
        let excl = (incl - children_time_sum).max(0.0);
        out[my_idx].exclusive_time_ms = Some(excl);
    }
    out[my_idx].exclusive_cost = (total_cost - children_cost_sum).max(0.0);

    Ok(ChildMetrics { inclusive_time_ms, total_cost })
}

/// Calcule le facteur d'erreur entre lignes estimées et lignes réelles (comme explain.depesz.com).
pub fn compute_row_estimate_error(plan_rows: f64, actual_rows: f64) -> RowEstimateError {
    if actual_rows <= 0.0 && plan_rows <= 0.0 {
        return RowEstimateError { factor: 1.0, direction: EstimateDirection::Under };
    }
    let est = plan_rows.max(1.0);
    let act = actual_rows.max(1.0);
    if actual_rows >= plan_rows {
        RowEstimateError { factor: act / est, direction: EstimateDirection::Under }
    } else {
        RowEstimateError { factor: est / act, direction: EstimateDirection::Over }
    }
}

fn build_tree_prefix(depth: usize, is_last: bool, ancestors_have_next: &[bool]) -> String {
    if depth == 0 {
        return String::new();
    }
    let mut s = String::new();
    for &has_next in ancestors_have_next {
        if has_next {
            s.push_str("│ ");
        } else {
            s.push_str("  ");
        }
    }
    if is_last {
        s.push_str("└─");
    } else {
        s.push_str("├─");
    }
    s
}

// ---------- État du panneau & gestion des touches ----------

/// État du panneau d'affichage du plan d'exécution (`F7` / `F8`).
#[derive(Default)]
pub struct ExplainPanel {
    /// Panneau visible ou non.
    pub open: bool,
    /// Plan actuellement affiché.
    pub plan: Option<ExplainPlan>,
    /// Sélection dans l'arbre des nœuds.
    pub table_state: TableState,
    /// Vrai lorsque la vue détaillée JSON du nœud sélectionné est ouverte (`Entrée`).
    pub detail_open: bool,
    /// Décalage vertical (en lignes) dans la vue détaillée JSON.
    pub detail_scroll: u16,
    /// Vue affichée : arbre des nœuds ou statistiques agrégées (`Tab`).
    pub view: ExplainView,
    /// Décalage vertical de la vue statistiques.
    pub stats_scroll: u16,
}

/// Vue du panneau EXPLAIN.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExplainView {
    /// Arbre des nœuds avec barres de temps / coût.
    #[default]
    Tree,
    /// Statistiques par type de nœud et par table (comme l'onglet « Statistics » de pgAdmin).
    Stats,
}

impl ExplainPanel {
    /// Ouvre le panneau avec un nouveau plan et sélectionne la racine.
    pub fn open(&mut self, plan: ExplainPlan) {
        let has_nodes = !plan.nodes.is_empty();
        self.plan = Some(plan);
        self.open = true;
        self.detail_open = false;
        self.detail_scroll = 0;
        self.view = ExplainView::Tree;
        self.stats_scroll = 0;
        self.table_state = TableState::default();
        if has_nodes {
            self.table_state.select(Some(0));
        }
    }

    /// Ferme complètement le panneau.
    pub fn close(&mut self) {
        self.open = false;
        self.detail_open = false;
        self.detail_scroll = 0;
    }

    /// Traite une touche lorsque le panneau Explain est ouvert.
    pub fn on_key(&mut self, key: KeyEvent) {
        if self.detail_open {
            self.on_detail_key(key);
            return;
        }
        if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
            self.view = match self.view {
                ExplainView::Tree => ExplainView::Stats,
                ExplainView::Stats => ExplainView::Tree,
            };
            self.stats_scroll = 0;
            return;
        }
        if self.view == ExplainView::Stats {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => self.close(),
                KeyCode::Up | KeyCode::Char('k') => {
                    self.stats_scroll = self.stats_scroll.saturating_sub(1)
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.stats_scroll = self.stats_scroll.saturating_add(1)
                }
                KeyCode::PageUp => self.stats_scroll = self.stats_scroll.saturating_sub(15),
                KeyCode::PageDown => self.stats_scroll = self.stats_scroll.saturating_add(15),
                KeyCode::Home => self.stats_scroll = 0,
                _ => {}
            }
            return;
        }
        let count = self.plan.as_ref().map_or(0, |p| p.nodes.len());
        let sel = self.table_state.selected().unwrap_or(0);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.close(),
            KeyCode::Enter if count > 0 => {
                self.detail_open = true;
                self.detail_scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') if count > 0 => {
                self.table_state.select(Some(sel.saturating_sub(1)));
            }
            KeyCode::Down | KeyCode::Char('j') if count > 0 => {
                self.table_state.select(Some((sel + 1).min(count - 1)));
            }
            KeyCode::PageUp if count > 0 => {
                self.table_state.select(Some(sel.saturating_sub(15)));
            }
            KeyCode::PageDown if count > 0 => {
                self.table_state.select(Some((sel + 15).min(count - 1)));
            }
            KeyCode::Home if count > 0 => self.table_state.select(Some(0)),
            KeyCode::End if count > 0 => self.table_state.select(Some(count - 1)),
            _ => {}
        }
    }

    fn on_detail_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                self.detail_open = false;
                self.detail_scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.detail_scroll = self.detail_scroll.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.detail_scroll = self.detail_scroll.saturating_add(1);
            }
            KeyCode::PageUp => {
                self.detail_scroll = self.detail_scroll.saturating_sub(15);
            }
            KeyCode::PageDown => {
                self.detail_scroll = self.detail_scroll.saturating_add(15);
            }
            KeyCode::Home => self.detail_scroll = 0,
            _ => {}
        }
    }
}

// ---------- Affichage du panneau ----------

/// Dessine le panneau du plan d'exécution en surimpression centrée dans `area`.
pub fn draw(f: &mut Frame, panel: &mut ExplainPanel, area: Rect) {
    let popup = centered_rect(area, 96, 88);
    crate::mouse::popup(f, popup);

    let Some(plan) = panel.plan.as_ref() else {
        return;
    };

    let title = match (plan.analyzed, plan.rolled_back) {
        (true, true) => " Plan d'exécution · EXPLAIN ANALYZE + BUFFERS · ROLLBACK ".to_string(),
        (true, false) => " Plan d'exécution · EXPLAIN ANALYZE + BUFFERS ".to_string(),
        (false, _) => " Plan d'exécution · EXPLAIN (estimation) ".to_string(),
    };
    let help = if panel.detail_open {
        " ↑↓/jk/PgUp/PgDn : défiler · Échap / Entrée : retour à l'arbre "
    } else if panel.view == ExplainView::Stats {
        " ↑↓ : défiler · Tab : arbre des nœuds · Échap : fermer "
    } else {
        " ↑↓/jk : naviguer · Entrée : détail du nœud · Tab : statistiques · Échap : fermer "
    };

    let outer = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Cyan))
        .title(title)
        .title_bottom(Line::from(help).style(Style::default().fg(Color::Gray)));
    let inner = outer.inner(popup);
    f.render_widget(outer, popup);

    if inner.height < 3 || inner.width < 12 {
        return;
    }

    let footer_h = if inner.height >= 8 { 3 } else { 1 };
    let [body_area, footer_area] =
        Layout::vertical([Constraint::Min(2), Constraint::Length(footer_h)]).areas(inner);

    if panel.view == ExplainView::Stats {
        draw_stats(f, plan, &mut panel.stats_scroll, body_area);
    } else {
        draw_tree_table(f, plan, &mut panel.table_state, body_area);
    }
    let selected = panel.table_state.selected().and_then(|i| plan.nodes.get(i));
    draw_footer(f, plan, selected, footer_area);

    if panel.detail_open
        && let Some(node) = selected
    {
        draw_node_detail(f, node, plan, &mut panel.detail_scroll, popup);
    }
}

fn draw_tree_table(f: &mut Frame, plan: &ExplainPlan, state: &mut TableState, area: Rect) {
    if plan.analyzed {
        draw_analyzed_table(f, plan, state, area);
    } else {
        draw_estimated_table(f, plan, state, area);
    }
}

fn draw_analyzed_table(f: &mut Frame, plan: &ExplainPlan, state: &mut TableState, area: Rect) {
    let compact = area.width < 96;

    // Prépare les chaînes pour calculer des largeurs ajustées aux données.
    let excl_strs: Vec<String> = plan
        .nodes
        .iter()
        .map(|n| match (n.exclusive_time_ms, n.exclusive_time_pct) {
            (Some(ms), Some(pct)) => format!("{} ({:.0}%)", format_ms(ms), pct),
            (Some(ms), None) => format_ms(ms),
            _ => "—".into(),
        })
        .collect();
    let incl_strs: Vec<String> = plan
        .nodes
        .iter()
        .map(|n| n.inclusive_time_ms.map_or_else(|| "—".into(), format_ms))
        .collect();
    let cost_strs: Vec<String> =
        plan.nodes.iter().map(|n| format_cost_range(n.startup_cost, n.total_cost)).collect();
    let rows_strs: Vec<String> = plan
        .nodes
        .iter()
        .map(|n| match n.actual_rows {
            Some(act) => format!("{}→{}", format_rows(n.plan_rows), format_rows(act)),
            None => format_rows(n.plan_rows),
        })
        .collect();
    let err_strs: Vec<String> =
        plan.nodes.iter().map(|n| format_estimate_error(n.row_error)).collect();
    let loop_strs: Vec<String> = plan
        .nodes
        .iter()
        .map(|n| match n.actual_loops {
            Some(l) => format!("×{}", format_rows(l)),
            None => "—".into(),
        })
        .collect();

    let col_w = |header: &str, vals: &[String], max_cap: usize| -> u16 {
        let m = vals
            .iter()
            .map(|s| s.chars().count())
            .max()
            .unwrap_or(0)
            .max(header.chars().count())
            .min(max_cap);
        m as u16
    };

    let w_excl = col_w("Exclusif", &excl_strs, 18);
    let w_incl = col_w("Inclusif", &incl_strs, 11);
    let w_cost = col_w("Coût", &cost_strs, 17);
    let w_rows = col_w("Lignes est→réel", &rows_strs, 18);
    let w_err = col_w("Err.", &err_strs, 10);
    let w_loops = col_w("Boucles", &loop_strs, 9);

    let rows: Vec<Row> = plan
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let time_sev = node.time_severity(plan.root_total_cost, true);
            let est_sev = node.estimate_severity();

            let label_style = match time_sev {
                Severity::Critical => Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                Severity::High => Style::default().fg(Color::LightRed),
                Severity::Warn => Style::default().fg(Color::Yellow),
                Severity::Normal if node.actual_loops == Some(0.0) => {
                    Style::default().fg(Color::DarkGray)
                }
                Severity::Normal => Style::default(),
            };

            let node_line = Line::from(vec![
                Span::styled(node.tree_prefix.clone(), Style::default().fg(Color::DarkGray)),
                Span::styled(node.display_label(), label_style),
            ]);

            let excl_span = Span::styled(excl_strs[i].clone(), severity_style(time_sev));
            let bar_span =
                Span::styled(share_bar(node_share(node, plan), BAR_WIDTH), bar_style(time_sev));
            let err_span = Span::styled(err_strs[i].clone(), severity_style(est_sev));
            let rows_span = if est_sev != Severity::Normal {
                Span::styled(rows_strs[i].clone(), severity_style(est_sev))
            } else {
                Span::raw(rows_strs[i].clone())
            };

            if compact {
                Row::new(vec![
                    node_line,
                    Line::from(excl_span),
                    Line::from(rows_span),
                    Line::from(err_span),
                    Line::from(loop_strs[i].clone()),
                ])
            } else {
                Row::new(vec![
                    node_line,
                    Line::from(bar_span),
                    Line::from(excl_span),
                    Line::from(incl_strs[i].clone()),
                    Line::from(rows_span),
                    Line::from(err_span),
                    Line::from(loop_strs[i].clone()),
                    Line::from(Span::styled(
                        cost_strs[i].clone(),
                        Style::default().fg(Color::Gray),
                    )),
                ])
            }
        })
        .collect();

    let (header, widths, spacing) = if compact {
        (
            Row::new(["Nœud", "Exclusif", "Lignes est→réel", "Err.", "Boucles"]),
            vec![
                Constraint::Min(22),
                Constraint::Length(w_excl),
                Constraint::Length(w_rows),
                Constraint::Length(w_err),
                Constraint::Length(w_loops),
            ],
            1,
        )
    } else {
        (
            Row::new([
                "Nœud",
                "Part",
                "Exclusif",
                "Inclusif",
                "Lignes est→réel",
                "Err.",
                "Boucles",
                "Coût",
            ]),
            vec![
                Constraint::Min(24),
                Constraint::Length(BAR_WIDTH as u16),
                Constraint::Length(w_excl),
                Constraint::Length(w_incl),
                Constraint::Length(w_rows),
                Constraint::Length(w_err),
                Constraint::Length(w_loops),
                Constraint::Length(w_cost),
            ],
            2,
        )
    };

    let table = Table::new(rows, widths)
        .header(header.style(Style::default().add_modifier(Modifier::BOLD).fg(Color::Yellow)))
        .column_spacing(spacing)
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    f.render_stateful_widget(table, area, state);
}

fn draw_estimated_table(f: &mut Frame, plan: &ExplainPlan, state: &mut TableState, area: Rect) {
    let cost_strs: Vec<String> =
        plan.nodes.iter().map(|n| format_cost_range(n.startup_cost, n.total_cost)).collect();
    let rows_strs: Vec<String> = plan.nodes.iter().map(|n| format_rows(n.plan_rows)).collect();
    let width_strs: Vec<String> =
        plan.nodes.iter().map(|n| format!("{} o", n.plan_width)).collect();

    let col_w = |header: &str, vals: &[String], max_cap: usize| -> u16 {
        let m = vals
            .iter()
            .map(|s| s.chars().count())
            .max()
            .unwrap_or(0)
            .max(header.chars().count())
            .min(max_cap);
        m as u16
    };

    let w_cost = col_w("Coût estimé", &cost_strs, 18);
    let w_rows = col_w("Lignes est.", &rows_strs, 12);
    let w_width = col_w("Largeur", &width_strs, 9);

    let rows: Vec<Row> = plan
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let sev = node.time_severity(plan.root_total_cost, false);
            let label_style = match sev {
                Severity::High | Severity::Critical => Style::default().fg(Color::LightRed),
                Severity::Warn => Style::default().fg(Color::Yellow),
                Severity::Normal => Style::default(),
            };
            let node_line = Line::from(vec![
                Span::styled(node.tree_prefix.clone(), Style::default().fg(Color::DarkGray)),
                Span::styled(node.display_label(), label_style),
            ]);
            Row::new(vec![
                node_line,
                Line::from(Span::styled(
                    share_bar(node_share(node, plan), BAR_WIDTH),
                    bar_style(sev),
                )),
                Line::from(Span::styled(cost_strs[i].clone(), severity_style(sev))),
                Line::from(rows_strs[i].clone()),
                Line::from(Span::styled(width_strs[i].clone(), Style::default().fg(Color::Gray))),
            ])
        })
        .collect();

    let header = Row::new(["Nœud", "Part", "Coût estimé", "Lignes est.", "Largeur"])
        .style(Style::default().add_modifier(Modifier::BOLD).fg(Color::Yellow));
    let widths = [
        Constraint::Min(28),
        Constraint::Length(BAR_WIDTH as u16),
        Constraint::Length(w_cost),
        Constraint::Length(w_rows),
        Constraint::Length(w_width),
    ];

    let table = Table::new(rows, widths)
        .header(header)
        .column_spacing(2)
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    f.render_stateful_widget(table, area, state);
}

fn draw_footer(f: &mut Frame, plan: &ExplainPlan, selected: Option<&PlanNode>, area: Rect) {
    let mut totals_spans = Vec::new();
    if let Some(p) = plan.planning_time_ms {
        totals_spans.push(Span::styled("Planification : ", Style::default().fg(Color::Gray)));
        totals_spans.push(Span::styled(
            format_ms(p),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(e) = plan.execution_time_ms {
        if !totals_spans.is_empty() {
            totals_spans.push(Span::raw("  ·  "));
        }
        totals_spans.push(Span::styled("Exécution : ", Style::default().fg(Color::Gray)));
        totals_spans.push(Span::styled(
            format_ms(e),
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(t) = plan.triggers_time_ms {
        if !totals_spans.is_empty() {
            totals_spans.push(Span::raw("  ·  "));
        }
        totals_spans.push(Span::styled("Triggers : ", Style::default().fg(Color::Gray)));
        totals_spans.push(Span::styled(format_ms(t), Style::default().fg(Color::Yellow)));
    }
    if totals_spans.is_empty() {
        totals_spans.push(Span::styled("Coût total estimé : ", Style::default().fg(Color::Gray)));
        totals_spans.push(Span::styled(
            format!("{:.2}", plan.root_total_cost),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ));
        totals_spans
            .push(Span::styled("  ·  F8 / Maj+F7 : ANALYZE", Style::default().fg(Color::DarkGray)));
    }
    totals_spans.push(Span::styled(
        format!("  ·  {} nœud(s)", plan.nodes.len()),
        Style::default().fg(Color::Gray),
    ));
    if plan.rolled_back {
        totals_spans.push(Span::raw("  ·  "));
        totals_spans.push(Span::styled(
            "ROLLBACK (données inchangées)",
            Style::default().fg(Color::Black).bg(Color::Green).add_modifier(Modifier::BOLD),
        ));
    }

    if area.height <= 1 {
        f.render_widget(Paragraph::new(Line::from(totals_spans)), area);
        return;
    }

    // Ligne secondaire : condition / tampons du nœud sélectionné ou légende des couleurs.
    let detail_line = if let Some(node) = selected {
        let mut parts = Vec::new();
        if let Some(cond) = node.highlight_cond() {
            parts.push(cond);
        }
        if let Some(buf) = &node.buffers
            && !buf.is_empty()
        {
            parts.push(format!("Tampons : {}", buf.summary()));
        }
        if parts.is_empty() {
            legend_line(plan.analyzed)
        } else {
            Line::from(vec![
                Span::styled("Nœud : ", Style::default().fg(Color::Cyan)),
                Span::raw(parts.join(" · ")),
            ])
        }
    } else {
        legend_line(plan.analyzed)
    };

    let block = Block::bordered()
        .borders(ratatui::widgets::Borders::TOP)
        .border_style(Style::default().fg(Color::DarkGray));
    let inner = block.inner(area);
    f.render_widget(block, area);
    f.render_widget(Paragraph::new(vec![Line::from(totals_spans), detail_line]), inner);
}

fn legend_line(analyzed: bool) -> Line<'static> {
    if analyzed {
        Line::from(vec![
            Span::styled("Légende : ", Style::default().fg(Color::DarkGray)),
            Span::styled("■ ", Style::default().fg(Color::Yellow)),
            Span::styled("≥10 % temps excl. ou err. >10×  ", Style::default().fg(Color::Gray)),
            Span::styled("■ ", Style::default().fg(Color::LightRed)),
            Span::styled("≥25 % temps excl.  ", Style::default().fg(Color::Gray)),
            Span::styled("■ ", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
            Span::styled("≥50 % temps excl. ou err. >100×", Style::default().fg(Color::Gray)),
        ])
    } else {
        Line::from(vec![
            Span::styled("Légende : ", Style::default().fg(Color::DarkGray)),
            Span::styled("■ ", Style::default().fg(Color::Yellow)),
            Span::styled("≥25 % coût exclusif  ", Style::default().fg(Color::Gray)),
            Span::styled("■ ", Style::default().fg(Color::LightRed)),
            Span::styled("≥50 % coût exclusif", Style::default().fg(Color::Gray)),
        ])
    }
}

/// Dessine la fenêtre détaillée présentant les métriques calculées et toutes les propriétés JSON du nœud.
fn draw_node_detail(
    f: &mut Frame,
    node: &PlanNode,
    plan: &ExplainPlan,
    scroll: &mut u16,
    outer_area: Rect,
) {
    let modal = centered_rect(outer_area, 86, 84);
    crate::mouse::popup(f, modal);

    let title = format!(" Détail du nœud · {} ", node.display_label());
    let help = " ↑↓/jk/PgUp/PgDn : défiler · Échap / Entrée : retour ";
    let block = Block::bordered()
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(Color::Yellow))
        .title(title)
        .title_bottom(Line::from(help).style(Style::default().fg(Color::Gray)));
    let inner = block.inner(modal);
    f.render_widget(block, modal);

    if inner.height == 0 || inner.width < 8 {
        return;
    }

    let lines = build_detail_lines(node, plan);
    let max_scroll = lines.len().saturating_sub(inner.height as usize) as u16;
    if *scroll > max_scroll {
        *scroll = max_scroll;
    }

    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((*scroll, 0));
    f.render_widget(paragraph, inner);
}

/// Construit les lignes formatées du détail d'un nœud (métriques calculées + JSON complet).
pub fn build_detail_lines(node: &PlanNode, plan: &ExplainPlan) -> Vec<Line<'static>> {
    let mut lines = Vec::new();

    // Résumé des métriques calculées.
    if plan.analyzed {
        if let Some(excl) = node.exclusive_time_ms {
            let pct = node.exclusive_time_pct.unwrap_or(0.0);
            let sev = node.time_severity(plan.root_total_cost, true);
            lines.push(Line::from(vec![
                Span::styled("Temps exclusif : ", Style::default().fg(Color::Gray)),
                Span::styled(format!("{} ({pct:.1} %)", format_ms(excl)), severity_style(sev)),
            ]));
        }
        if let Some(incl) = node.inclusive_time_ms {
            lines.push(Line::from(vec![
                Span::styled("Temps inclusif : ", Style::default().fg(Color::Gray)),
                Span::raw(format_ms(incl)),
            ]));
        }
        if let Some(err) = node.row_error {
            let dir = match err.direction {
                EstimateDirection::Under => "sous-estimation",
                EstimateDirection::Over => "surestimation",
            };
            let sev = node.estimate_severity();
            lines.push(Line::from(vec![
                Span::styled("Estimation : ", Style::default().fg(Color::Gray)),
                Span::styled(
                    format!(
                        "{} estimées → {} réelles ({dir} ×{:.1})",
                        format_rows(node.plan_rows),
                        format_rows(node.actual_rows.unwrap_or(0.0)),
                        err.factor
                    ),
                    severity_style(sev),
                ),
            ]));
        }
        if let Some(buf) = &node.buffers
            && !buf.is_empty()
        {
            lines.push(Line::from(vec![
                Span::styled("Tampons : ", Style::default().fg(Color::Gray)),
                Span::raw(buf.summary()),
            ]));
        }
        if let Some(pbuf) = &plan.planning_buffers
            && node.depth == 0
            && !pbuf.is_empty()
        {
            lines.push(Line::from(vec![
                Span::styled("Tampons (planification) : ", Style::default().fg(Color::Gray)),
                Span::raw(pbuf.summary()),
            ]));
        }
        lines.push(Line::default());
    }

    lines.push(Line::from(Span::styled(
        "Propriétés JSON du nœud :",
        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
    )));

    // Ajoute une indication du nombre de sous-nœuds sans dupliquer tout le sous-arbre JSON.
    let mut display_map = node.raw_properties.clone();
    if node.child_count > 0 {
        display_map.insert(
            "Plans (sous-nœuds)".into(),
            Value::String(format!("{} enfant(s)", node.child_count)),
        );
    }
    let pretty =
        serde_json::to_string_pretty(&Value::Object(display_map)).unwrap_or_else(|_| "{}".into());

    for raw_line in pretty.lines() {
        lines.push(colorize_json_line(raw_line));
    }

    lines
}

fn colorize_json_line(line: &str) -> Line<'static> {
    let trimmed = line.trim_start();
    let indent_len = line.len() - trimmed.len();
    let indent = line[..indent_len].to_string();

    if let Some(rest) = trimmed.strip_prefix('"')
        && let Some(colon_pos) = rest.find("\": ")
    {
        let key = format!("\"{}\"", &rest[..colon_pos]);
        let val_part = &rest[colon_pos + 3..];
        let val_style = if val_part.starts_with('"') {
            Style::default().fg(Color::Green)
        } else if val_part.starts_with('{') || val_part.starts_with('[') {
            Style::default().fg(Color::White)
        } else {
            Style::default().fg(Color::Magenta)
        };
        return Line::from(vec![
            Span::raw(indent),
            Span::styled(key, Style::default().fg(Color::Cyan)),
            Span::raw(": "),
            Span::styled(val_part.to_string(), val_style),
        ]);
    }
    Line::from(line.to_string())
}

// ---------- Formatage & styles ----------

fn severity_style(sev: Severity) -> Style {
    match sev {
        Severity::Critical => Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        Severity::High => Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD),
        Severity::Warn => Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        Severity::Normal => Style::default(),
    }
}

// ---------- Barres de part et statistiques ----------

/// Largeur (en cellules) des barres de part de temps / coût.
pub const BAR_WIDTH: usize = 10;

/// Part du nœud (0..1) : temps exclusif si ANALYZE, sinon coût exclusif rapporté au coût total.
pub fn node_share(node: &PlanNode, plan: &ExplainPlan) -> f64 {
    let v = if plan.analyzed {
        node.exclusive_time_pct.unwrap_or(0.0) / 100.0
    } else if plan.root_total_cost > 0.0 {
        node.exclusive_cost / plan.root_total_cost
    } else {
        0.0
    };
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

/// Barre horizontale à huitièmes de cellule (`█████▌    `), toujours `width` caractères.
pub fn share_bar(share: f64, width: usize) -> String {
    const PARTS: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let eighths = (share.clamp(0.0, 1.0) * (width * 8) as f64).round() as usize;
    let mut out = "█".repeat(eighths / 8);
    if !eighths.is_multiple_of(8) {
        out.push(PARTS[eighths % 8]);
    }
    // Un nœud non nul reste visible.
    if out.is_empty() && share > 0.0 {
        out.push('▏');
    }
    let len = out.chars().count();
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(len)));
    out
}

fn bar_style(sev: Severity) -> Style {
    match sev {
        Severity::Critical => Style::default().fg(Color::Red),
        Severity::High => Style::default().fg(Color::LightRed),
        Severity::Warn => Style::default().fg(Color::Yellow),
        Severity::Normal => Style::default().fg(Color::Green),
    }
}

/// Ligne agrégée de la vue statistiques.
#[derive(Debug, Clone, PartialEq)]
pub struct StatRow {
    /// Type de nœud ou nom de table.
    pub name: String,
    /// Nombre de nœuds concernés.
    pub count: usize,
    /// Temps exclusif cumulé en ms (ANALYZE) ou coût exclusif cumulé (estimation).
    pub total: f64,
    /// Part du total (0..1).
    pub share: f64,
    /// Détail : types de nœuds utilisés (statistiques par table).
    pub detail: String,
}

/// Statistiques par type de nœud et par table, triées par part décroissante.
pub fn compute_stats(plan: &ExplainPlan) -> (Vec<StatRow>, Vec<StatRow>) {
    let value = |n: &PlanNode| {
        if plan.analyzed { n.exclusive_time_ms.unwrap_or(0.0) } else { n.exclusive_cost }
    };
    let grand: f64 = plan.nodes.iter().map(value).sum();
    let mut by_type: Vec<StatRow> = Vec::new();
    let mut by_table: Vec<StatRow> = Vec::new();
    let add = |rows: &mut Vec<StatRow>, name: String, v: f64, detail: Option<&str>| {
        let row = match rows.iter_mut().position(|r| r.name == name) {
            Some(i) => &mut rows[i],
            None => {
                rows.push(StatRow {
                    name,
                    count: 0,
                    total: 0.0,
                    share: 0.0,
                    detail: String::new(),
                });
                rows.last_mut().expect("ligne ajoutée")
            }
        };
        row.count += 1;
        row.total += v;
        if let Some(d) = detail
            && !row.detail.split(", ").any(|x| x == d)
        {
            if !row.detail.is_empty() {
                row.detail.push_str(", ");
            }
            row.detail.push_str(d);
        }
    };
    for n in &plan.nodes {
        let v = value(n);
        add(&mut by_type, n.node_type.clone(), v, None);
        if let Some(rel) = &n.relation_name {
            let name = match &n.schema {
                Some(s) => format!("{s}.{rel}"),
                None => rel.clone(),
            };
            add(&mut by_table, name, v, Some(&n.node_type));
        }
    }
    for rows in [&mut by_type, &mut by_table] {
        for r in rows.iter_mut() {
            r.share = if grand > 0.0 { (r.total / grand).clamp(0.0, 1.0) } else { 0.0 };
        }
        rows.sort_by(|a, b| b.total.total_cmp(&a.total).then_with(|| a.name.cmp(&b.name)));
    }
    (by_type, by_table)
}

fn stat_lines(
    title: &str,
    rows: &[StatRow],
    analyzed: bool,
    with_detail: bool,
) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(Span::styled(
        title.to_string(),
        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
    ))];
    if rows.is_empty() {
        lines.push(Line::from(Span::styled("  (aucune)", Style::default().fg(Color::DarkGray))));
        return lines;
    }
    let w_name = rows.iter().map(|r| r.name.chars().count()).max().unwrap_or(0).clamp(8, 40);
    let unit = if analyzed { "Temps excl." } else { "Coût excl." };
    lines.push(Line::from(Span::styled(
        format!(
            "  {:<w_name$}  {:<BAR_WIDTH$}  {:>6}  {:>12}  {:>5}{}",
            "Nom",
            "Part",
            "%",
            unit,
            "Nb",
            if with_detail { "  Nœuds" } else { "" }
        ),
        Style::default().fg(Color::Gray),
    )));
    for r in rows {
        let sev = if r.share >= 0.5 {
            Severity::Critical
        } else if r.share >= 0.25 {
            Severity::High
        } else if r.share >= 0.1 {
            Severity::Warn
        } else {
            Severity::Normal
        };
        let total = if analyzed { format_ms(r.total) } else { format!("{:.2}", r.total) };
        let name: String = r.name.chars().take(w_name).collect();
        let mut spans = vec![
            Span::raw(format!("  {name:<w_name$}  ")),
            Span::styled(share_bar(r.share, BAR_WIDTH), bar_style(sev)),
            Span::styled(format!("  {:>5.1}%", r.share * 100.0), severity_style(sev)),
            Span::raw(format!("  {total:>12}  {:>5}", r.count)),
        ];
        if with_detail {
            spans.push(Span::styled(format!("  {}", r.detail), Style::default().fg(Color::Gray)));
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn draw_stats(f: &mut Frame, plan: &ExplainPlan, scroll: &mut u16, area: Rect) {
    let (by_type, by_table) = compute_stats(plan);
    let mut lines = stat_lines("Par type de nœud", &by_type, plan.analyzed, false);
    lines.push(Line::raw(""));
    lines.extend(stat_lines("Par table", &by_table, plan.analyzed, true));
    let max_scroll = lines.len().saturating_sub(area.height as usize) as u16;
    *scroll = (*scroll).min(max_scroll);
    f.render_widget(Paragraph::new(lines).scroll((*scroll, 0)), area);
}

/// Met en forme une durée en millisecondes (`0.04 ms`, `12.3 ms`, `1.45 s`).
pub fn format_ms(ms: f64) -> String {
    if ms < 1.0 {
        format!("{ms:.3} ms")
    } else if ms < 10.0 {
        format!("{ms:.2} ms")
    } else if ms < 1000.0 {
        format!("{ms:.1} ms")
    } else {
        format!("{:.2} s", ms / 1000.0)
    }
}

/// Met en forme une plage de coût (`0.00..42.50`).
pub fn format_cost_range(startup: f64, total: f64) -> String {
    if total >= 100_000.0 {
        format!("{startup:.0}..{total:.0}")
    } else {
        format!("{startup:.2}..{total:.2}")
    }
}

/// Met en forme un nombre de lignes (entier si exact, sinon 1 décimale, ou abrégé `k`/`M`).
pub fn format_rows(rows: f64) -> String {
    if rows >= 1_000_000.0 {
        format!("{:.1}M", rows / 1_000_000.0)
    } else if rows >= 10_000.0 {
        format!("{:.1}k", rows / 1_000.0)
    } else if (rows - rows.round()).abs() < 0.05 {
        format!("{:.0}", rows.round())
    } else {
        format!("{rows:.1}")
    }
}

/// Met en forme le facteur d'erreur d'estimation (`↑×150`, `↓×25`, `×1.2`).
pub fn format_estimate_error(err: Option<RowEstimateError>) -> String {
    let Some(err) = err else {
        return "—".into();
    };
    let arrow = if err.factor <= 1.05 {
        ""
    } else {
        match err.direction {
            EstimateDirection::Under => "↑",
            EstimateDirection::Over => "↓",
        }
    };
    if err.factor >= 100.0 {
        format!("{arrow}×{:.0}", err.factor)
    } else {
        format!("{arrow}×{:.1}", err.factor)
    }
}

fn centered_rect(area: Rect, pct_x: u16, pct_y: u16) -> Rect {
    let [_, mid_y, _] = Layout::vertical([
        Constraint::Percentage((100 - pct_y) / 2),
        Constraint::Percentage(pct_y),
        Constraint::Percentage((100 - pct_y) / 2),
    ])
    .areas(area);
    let [_, center, _] = Layout::horizontal([
        Constraint::Percentage((100 - pct_x) / 2),
        Constraint::Percentage(pct_x),
        Constraint::Percentage((100 - pct_x) / 2),
    ])
    .areas(mid_y);
    center
}

// ---------- Tests ----------

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyModifiers;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    const SAMPLE_JOIN_ANALYZE: &str = r#"[
      {
        "Plan": {
          "Node Type": "Hash Join",
          "Parallel Aware": false,
          "Join Type": "Inner",
          "Startup Cost": 22.50,
          "Total Cost": 145.80,
          "Plan Rows": 100,
          "Plan Width": 48,
          "Actual Startup Time": 1.200,
          "Actual Total Time": 18.500,
          "Actual Rows": 2500,
          "Actual Loops": 1,
          "Hash Cond": "(o.client_id = c.id)",
          "Shared Hit Blocks": 42,
          "Shared Read Blocks": 3,
          "Plans": [
            {
              "Node Type": "Seq Scan",
              "Parent Relationship": "Outer",
              "Parallel Aware": false,
              "Relation Name": "orders",
              "Alias": "o",
              "Startup Cost": 0.00,
              "Total Cost": 90.00,
              "Plan Rows": 5000,
              "Plan Width": 32,
              "Actual Startup Time": 0.050,
              "Actual Total Time": 6.000,
              "Actual Rows": 5000,
              "Actual Loops": 1,
              "Filter": "(amount > 10)",
              "Rows Removed by Filter": 200
            },
            {
              "Node Type": "Hash",
              "Parent Relationship": "Inner",
              "Parallel Aware": false,
              "Startup Cost": 15.00,
              "Total Cost": 15.00,
              "Plan Rows": 500,
              "Plan Width": 16,
              "Actual Startup Time": 1.100,
              "Actual Total Time": 1.100,
              "Actual Rows": 500,
              "Actual Loops": 1,
              "Plans": [
                {
                  "Node Type": "Index Scan",
                  "Parent Relationship": "Outer",
                  "Parallel Aware": false,
                  "Index Name": "clients_pkey",
                  "Relation Name": "clients",
                  "Alias": "c",
                  "Startup Cost": 0.15,
                  "Total Cost": 15.00,
                  "Plan Rows": 500,
                  "Plan Width": 16,
                  "Actual Startup Time": 0.020,
                  "Actual Total Time": 0.800,
                  "Actual Rows": 500,
                  "Actual Loops": 1
                }
              ]
            }
          ]
        },
        "Planning": {
          "Shared Hit Blocks": 12
        },
        "Planning Time": 0.412,
        "Triggers": [],
        "Execution Time": 20.000
      }
    ]"#;

    #[test]
    fn parses_join_plan_and_computes_exclusive_times() {
        let plan = parse_explain_json(SAMPLE_JOIN_ANALYZE, true, false).unwrap();
        assert!(plan.analyzed);
        assert!(!plan.rolled_back);
        assert_eq!(plan.planning_time_ms, Some(0.412));
        assert_eq!(plan.execution_time_ms, Some(20.0));
        assert_eq!(plan.nodes.len(), 4);

        // 0: Hash Join — incl = 18.5, children = 6.0 + 1.1 = 7.1 => excl = 11.4 ms (57%)
        let hj = &plan.nodes[0];
        assert_eq!(hj.depth, 0);
        assert_eq!(hj.tree_prefix, "");
        assert_eq!(hj.display_label(), "Hash Join");
        assert!((hj.inclusive_time_ms.unwrap() - 18.5).abs() < 1e-6);
        assert!((hj.exclusive_time_ms.unwrap() - 11.4).abs() < 1e-6);
        assert!((hj.exclusive_time_pct.unwrap() - 57.0).abs() < 1e-6);
        assert_eq!(hj.time_severity(plan.root_total_cost, true), Severity::Critical);
        // Estimation: 100 est vs 2500 réel => sous-estimation ×25 (> 10 => Warn)
        let err = hj.row_error.unwrap();
        assert_eq!(err.direction, EstimateDirection::Under);
        assert!((err.factor - 25.0).abs() < 1e-6);
        assert_eq!(hj.estimate_severity(), Severity::Warn);
        assert!(!hj.raw_properties.contains_key("Plans"));
        assert_eq!(hj.child_count, 2);

        // 1: Seq Scan sur orders o — feuille : excl = incl = 6.0 ms (30% => High)
        let seq = &plan.nodes[1];
        assert_eq!(seq.depth, 1);
        assert_eq!(seq.tree_prefix, "├─");
        assert_eq!(seq.display_label(), "Seq Scan sur orders o");
        assert!((seq.exclusive_time_ms.unwrap() - 6.0).abs() < 1e-6);
        assert_eq!(seq.time_severity(plan.root_total_cost, true), Severity::High);

        // 2: Hash — incl = 1.1, child Index Scan = 0.8 => excl = 0.3 ms
        let hash = &plan.nodes[2];
        assert_eq!(hash.depth, 1);
        assert_eq!(hash.tree_prefix, "└─");
        assert!((hash.exclusive_time_ms.unwrap() - 0.3).abs() < 1e-6);

        // 3: Index Scan — enfant de Hash (qui est le dernier enfant de Hash Join)
        let idx = &plan.nodes[3];
        assert_eq!(idx.depth, 2);
        assert_eq!(idx.tree_prefix, "  └─");
        assert_eq!(idx.display_label(), "Index Scan sur clients_pkey (clients c)");
        assert!((idx.exclusive_time_ms.unwrap() - 0.8).abs() < 1e-6);
    }

    #[test]
    fn computes_loops_nested_loop_and_never_executed_nodes() {
        let json = r#"[
          {
            "Plan": {
              "Node Type": "Nested Loop",
              "Join Type": "Left",
              "Startup Cost": 0.00,
              "Total Cost": 50.00,
              "Plan Rows": 1000,
              "Plan Width": 16,
              "Actual Startup Time": 0.100,
              "Actual Total Time": 12.000,
              "Actual Rows": 5,
              "Actual Loops": 1,
              "Plans": [
                {
                  "Node Type": "Seq Scan",
                  "Relation Name": "a",
                  "Startup Cost": 0.00,
                  "Total Cost": 5.00,
                  "Plan Rows": 10,
                  "Plan Width": 8,
                  "Actual Startup Time": 0.010,
                  "Actual Total Time": 1.000,
                  "Actual Rows": 10,
                  "Actual Loops": 1
                },
                {
                  "Node Type": "Index Scan",
                  "Index Name": "b_a_idx",
                  "Relation Name": "b",
                  "Startup Cost": 0.00,
                  "Total Cost": 4.00,
                  "Plan Rows": 1,
                  "Plan Width": 8,
                  "Actual Startup Time": 0.050,
                  "Actual Total Time": 0.800,
                  "Actual Rows": 1,
                  "Actual Loops": 10
                },
                {
                  "Node Type": "Result",
                  "Parent Relationship": "SubPlan",
                  "Subplan Name": "SubPlan 1",
                  "Startup Cost": 0.00,
                  "Total Cost": 0.01,
                  "Plan Rows": 1,
                  "Plan Width": 4,
                  "Actual Loops": 0
                }
              ]
            },
            "Execution Time": 12.000
          }
        ]"#;

        let plan = parse_explain_json(json, true, false).unwrap();
        assert_eq!(plan.nodes.len(), 4);

        // Nested Loop : incl = 12.0, enfants = 1.0*1 + 0.8*10 + 0 = 9.0 => excl = 3.0 ms
        let nl = &plan.nodes[0];
        assert_eq!(nl.display_label(), "Nested Loop (Left)");
        assert!((nl.exclusive_time_ms.unwrap() - 3.0).abs() < 1e-6);
        // Surestimation : 1000 est vs 5 réel => facteur 200 (> 100 => Critical)
        let err = nl.row_error.unwrap();
        assert_eq!(err.direction, EstimateDirection::Over);
        assert!((err.factor - 200.0).abs() < 1e-6);
        assert_eq!(nl.estimate_severity(), Severity::Critical);

        // Index Scan : incl = 0.8 * 10 = 8.0, excl = 8.0
        assert!((plan.nodes[2].inclusive_time_ms.unwrap() - 8.0).abs() < 1e-6);
        assert!((plan.nodes[2].exclusive_time_ms.unwrap() - 8.0).abs() < 1e-6);

        // SubPlan jamais exécuté : loops = 0 => incl = 0, excl = 0, pas d'erreur d'estimation
        let sp = &plan.nodes[3];
        assert_eq!(sp.exclusive_time_ms, Some(0.0));
        assert!(sp.row_error.is_none());
        assert!(sp.display_label().contains("jamais exécuté"));
    }

    #[test]
    fn adjusts_exclusive_time_for_parallel_gather() {
        let json = r#"[
          {
            "Plan": {
              "Node Type": "Gather",
              "Workers Planned": 2,
              "Workers Launched": 2,
              "Single Copy": false,
              "Startup Cost": 1000.00,
              "Total Cost": 5000.00,
              "Plan Rows": 10000,
              "Plan Width": 12,
              "Actual Startup Time": 0.500,
              "Actual Total Time": 12.000,
              "Actual Rows": 10000,
              "Actual Loops": 1,
              "Plans": [
                {
                  "Node Type": "Seq Scan",
                  "Parallel Aware": true,
                  "Relation Name": "big_table",
                  "Startup Cost": 0.00,
                  "Total Cost": 4000.00,
                  "Plan Rows": 4167,
                  "Plan Width": 12,
                  "Actual Startup Time": 0.100,
                  "Actual Total Time": 9.000,
                  "Actual Rows": 3333,
                  "Actual Loops": 3
                }
              ]
            },
            "Execution Time": 12.500
          }
        ]"#;

        let plan = parse_explain_json(json, true, false).unwrap();
        // Parallel Seq Scan : 9.0 * 3 / (2 + 1) = 9.0 ms
        assert_eq!(plan.nodes[1].display_label(), "Parallel Seq Scan sur big_table");
        assert!((plan.nodes[1].inclusive_time_ms.unwrap() - 9.0).abs() < 1e-6);
        assert!((plan.nodes[1].exclusive_time_ms.unwrap() - 9.0).abs() < 1e-6);
        // Gather : 12.0 - 9.0 = 3.0 ms
        assert!((plan.nodes[0].exclusive_time_ms.unwrap() - 3.0).abs() < 1e-6);
    }

    #[test]
    fn parses_estimate_only_plan_without_actuals() {
        let json = r#"[
          {
            "Plan": {
              "Node Type": "Seq Scan",
              "Relation Name": "clients",
              "Startup Cost": 0.00,
              "Total Cost": 1.03,
              "Plan Rows": 3,
              "Plan Width": 76
            }
          }
        ]"#;

        let plan = parse_explain_json(json, false, false).unwrap();
        assert!(!plan.analyzed);
        assert!(plan.planning_time_ms.is_none());
        assert!(plan.execution_time_ms.is_none());
        assert!(plan.nodes[0].exclusive_time_ms.is_none());
        assert!(plan.nodes[0].row_error.is_none());
        assert!((plan.root_total_cost - 1.03).abs() < 1e-6);
    }

    #[test]
    fn detects_modifying_queries_and_ignores_comments_and_strings() {
        // Requêtes en lecture seule
        assert!(!is_modifying_query("SELECT * FROM ventes.clients"));
        assert!(!is_modifying_query("  -- DELETE FROM clients\nSELECT 'INSERT INTO x' FROM t"));
        assert!(!is_modifying_query("/* UPDATE t SET a=1 /* imbriqué DELETE */ */ SELECT 1"));
        assert!(!is_modifying_query("SELECT $$DELETE FROM users$$, $tag$UPDATE a SET b=1$tag$"));
        assert!(!is_modifying_query("SELECT \"DELETE\", \"UPDATE\" FROM \"INSERT\""));
        assert!(!is_modifying_query("WITH c AS (SELECT 1) SELECT * FROM c"));
        assert!(!is_modifying_query("VALUES (1, 'DELETE'), (2, 'UPDATE')"));

        // Requêtes modifiant des données
        assert!(is_modifying_query("INSERT INTO t VALUES (1)"));
        assert!(is_modifying_query("  -- commentaire\nupdate t set a = 2"));
        assert!(is_modifying_query("/* bloc */ DELETE FROM t WHERE id = 1"));
        assert!(is_modifying_query("MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN DELETE"));
        assert!(is_modifying_query("WITH d AS (DELETE FROM a RETURNING *) SELECT * FROM d"));
        assert!(is_modifying_query(
            "WITH u AS (UPDATE a SET x = 1 RETURNING *) SELECT count(*) FROM u"
        ));
        assert!(is_modifying_query("SELECT * INTO tmp_t FROM a"));
        assert!(is_modifying_query("CREATE TABLE tmp_t AS SELECT * FROM a"));
        assert!(is_modifying_query("REFRESH MATERIALIZED VIEW mv"));
    }

    #[test]
    fn prepare_sql_handles_semicolons_and_rejects_invalid_inputs() {
        assert_eq!(prepare_sql("  SELECT 1;  ").unwrap(), "SELECT 1");
        assert_eq!(prepare_sql("SELECT ';' FROM t; -- fin").unwrap(), "SELECT ';' FROM t");
        assert!(prepare_sql("   -- seulement un commentaire").is_err());
        assert!(prepare_sql(";;;").is_err());
        assert!(prepare_sql("SELECT 1; DELETE FROM t;").is_err());
        assert!(prepare_sql("EXPLAIN SELECT 1").is_err());
    }

    #[test]
    fn row_estimate_error_edge_cases() {
        let zero = compute_row_estimate_error(0.0, 0.0);
        assert!((zero.factor - 1.0).abs() < 1e-6);

        // PG estime souvent 1 ligne même quand 0 retournée : pas une erreur
        let one_vs_zero = compute_row_estimate_error(1.0, 0.0);
        assert!((one_vs_zero.factor - 1.0).abs() < 1e-6);

        // 500 estimées vs 0 réelle => surestimation ×500
        let over = compute_row_estimate_error(500.0, 0.0);
        assert_eq!(over.direction, EstimateDirection::Over);
        assert!((over.factor - 500.0).abs() < 1e-6);

        // 10 estimées vs 250 réelles => sous-estimation ×25
        let under = compute_row_estimate_error(10.0, 250.0);
        assert_eq!(under.direction, EstimateDirection::Under);
        assert!((under.factor - 25.0).abs() < 1e-6);
    }

    #[test]
    fn panel_navigation_detail_and_rendering_without_panicking() {
        let plan = parse_explain_json(SAMPLE_JOIN_ANALYZE, true, true).unwrap();
        let mut panel = ExplainPanel::default();
        panel.open(plan);
        assert!(panel.open);
        assert_eq!(panel.table_state.selected(), Some(0));

        // Navigation bas / haut / fin / début
        panel.on_key(key(KeyCode::Down));
        assert_eq!(panel.table_state.selected(), Some(1));
        panel.on_key(key(KeyCode::End));
        assert_eq!(panel.table_state.selected(), Some(3));
        panel.on_key(key(KeyCode::Home));
        assert_eq!(panel.table_state.selected(), Some(0));

        // Rendu arbre (large, compact et minuscule)
        for (w, h) in [(130, 36), (80, 22), (10, 4)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| draw(f, &mut panel, f.area())).unwrap();
        }

        // Ouvre le détail JSON avec Entrée
        panel.on_key(key(KeyCode::Enter));
        assert!(panel.detail_open);
        panel.on_key(key(KeyCode::Down));
        assert_eq!(panel.detail_scroll, 1);

        let mut term = Terminal::new(TestBackend::new(120, 32)).unwrap();
        term.draw(|f| draw(f, &mut panel, f.area())).unwrap();
        let buf = term.backend().buffer();
        let text: String = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Hash Join"));
        assert!(text.contains("Propriétés JSON du nœud"));
        assert!(text.contains("Hash Cond"));
        assert!(text.contains("ROLLBACK"));

        // Échap ferme d'abord le détail, puis un second Échap ferme le panneau
        panel.on_key(key(KeyCode::Esc));
        assert!(!panel.detail_open);
        assert!(panel.open);
        panel.on_key(key(KeyCode::Esc));
        assert!(!panel.open);
    }

    #[test]
    fn barres_et_statistiques() {
        assert_eq!(share_bar(0.0, 10), " ".repeat(10));
        assert_eq!(share_bar(1.0, 10), "█".repeat(10));
        assert_eq!(share_bar(0.5, 4), "██  ");
        assert_eq!(share_bar(0.0625, 2), "▏ ");
        assert_eq!(share_bar(0.001, 3), "▏  ", "part non nulle visible");
        assert_eq!(share_bar(2.0, 3).chars().count(), 3);

        let plan = parse_explain_json(SAMPLE_JOIN_ANALYZE, true, true).unwrap();
        let (by_type, by_table) = compute_stats(&plan);
        assert_eq!(by_type.iter().map(|r| r.count).sum::<usize>(), plan.nodes.len());
        let total: f64 = by_type.iter().map(|r| r.share).sum();
        assert!((total - 1.0).abs() < 1e-6, "{total}");
        assert!(by_type.windows(2).all(|w| w[0].total >= w[1].total));
        assert!(!by_table.is_empty());
        assert!(by_table.iter().all(|r| !r.detail.is_empty()));

        let mut panel = ExplainPanel::default();
        panel.open(plan);
        panel.on_key(key(KeyCode::Tab));
        assert_eq!(panel.view, ExplainView::Stats);
        let mut term = Terminal::new(TestBackend::new(130, 36)).unwrap();
        term.draw(|f| draw(f, &mut panel, f.area())).unwrap();
        let buf = term.backend().buffer();
        let text: String = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Par type de nœud"), "{text}");
        assert!(text.contains("Par table"));
        panel.on_key(key(KeyCode::Tab));
        assert_eq!(panel.view, ExplainView::Tree);
        // Estimation : part = coût exclusif / coût total.
        let plan = parse_explain_json(SAMPLE_JOIN_ANALYZE, false, false).unwrap();
        let s: f64 = plan.nodes.iter().map(|n| node_share(n, &plan)).sum();
        assert!(s > 0.0 && s <= 1.0 + 1e-6, "{s}");
    }

    #[test]
    fn parses_triggers_buffers_and_formatting_helpers() {
        let json = r#"[
          {
            "Plan": {
              "Node Type": "ModifyTable",
              "Operation": "Update",
              "Relation Name": "commandes",
              "Schema": "explain_test",
              "Alias": "c",
              "Startup Cost": 0.00,
              "Total Cost": 25.00,
              "Plan Rows": 10,
              "Plan Width": 14,
              "Actual Startup Time": 0.500,
              "Actual Total Time": 5.000,
              "Actual Rows": 10,
              "Actual Loops": 1,
              "Shared Hit Blocks": 15,
              "Shared Dirtied Blocks": 2,
              "Temp Written Blocks": 4
            },
            "Planning Time": 0.200,
            "Triggers": [
              { "Trigger Name": "trg_audit", "Relation": "commandes", "Time": 1.250, "Calls": 10 }
            ],
            "Execution Time": 6.400
          }
        ]"#;

        let plan = parse_explain_json(json, true, true).unwrap();
        assert_eq!(plan.triggers_time_ms, Some(1.25));
        assert_eq!(
            plan.nodes[0].display_label(),
            "ModifyTable (Update) sur explain_test.commandes c"
        );
        let buf = plan.nodes[0].buffers.as_ref().unwrap();
        assert_eq!(buf.summary(), "shared hit=15 dirtied=2, temp written=4");
        assert!(plan.status_line().contains("ROLLBACK effectué"));

        assert_eq!(format_ms(0.042), "0.042 ms");
        assert_eq!(format_ms(4.567), "4.57 ms");
        assert_eq!(format_ms(123.45), "123.5 ms");
        assert_eq!(format_ms(1540.0), "1.54 s");
        assert_eq!(format_rows(12.0), "12");
        assert_eq!(format_rows(12_500.0), "12.5k");
        assert_eq!(format_rows(2_500_000.0), "2.5M");
        assert_eq!(
            format_estimate_error(Some(RowEstimateError {
                factor: 150.4,
                direction: EstimateDirection::Under,
            })),
            "↑×150"
        );
        assert_eq!(
            format_estimate_error(Some(RowEstimateError {
                factor: 25.3,
                direction: EstimateDirection::Over,
            })),
            "↓×25.3"
        );
        assert_eq!(format_estimate_error(None), "—");
    }

    #[test]
    #[ignore = "nécessite PostgreSQL sur localhost:55432 (base demo, schémas ventes et explain_test)"]
    fn integration_postgres_explain_and_rollback() {
        use crate::config::Server;
        use crate::tls::SslMode;

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let srv = Server { group: None,
                name: "test".into(),
                host: "localhost".into(),
                port: crate::testenv::port(),
                user: "postgres".into(),
                password: Some("postgres".into()),
                dbname: "demo".into(),
                sslmode: SslMode::Disable,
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
                password_command: None,
                ssm_target: None,
                ssm_region: None,
                ssm_profile: None,
            };
            let db = Db::connect(&srv, "demo").await.expect("connexion PG demo");

            // 1. EXPLAIN (sans ANALYZE) sur ventes.clients
            let est = fetch_explain(&db, "SELECT * FROM ventes.clients;", false)
                .await
                .expect("EXPLAIN sur ventes.clients");
            assert!(!est.analyzed);
            assert!(!est.rolled_back);
            assert!(!est.nodes.is_empty());

            // 2. EXPLAIN ANALYZE sur ventes.clients
            let ana = fetch_explain(&db, "SELECT * FROM ventes.clients;", true)
                .await
                .expect("EXPLAIN ANALYZE sur ventes.clients");
            assert!(ana.analyzed);
            assert!(ana.rolled_back); // ANALYZE toujours sous ROLLBACK
            assert!(ana.planning_time_ms.is_some());
            assert!(ana.execution_time_ms.is_some());

            // 3. Schéma explain_test avec jointure et vérification du ROLLBACK sur DELETE/INSERT/UPDATE
            db.run("CREATE SCHEMA IF NOT EXISTS explain_test").await.unwrap();
            db.run(
                "CREATE TABLE IF NOT EXISTS explain_test.clients (
                    id serial PRIMARY KEY,
                    nom text NOT NULL,
                    pays text NOT NULL
                )",
            )
            .await
            .unwrap();
            db.run(
                "CREATE TABLE IF NOT EXISTS explain_test.commandes (
                    id serial PRIMARY KEY,
                    client_id int NOT NULL REFERENCES explain_test.clients(id),
                    montant numeric(10,2) NOT NULL,
                    statut text NOT NULL
                )",
            )
            .await
            .unwrap();
            db.run("CREATE INDEX IF NOT EXISTS commandes_client_idx ON explain_test.commandes(client_id)")
                .await
                .unwrap();

            let count_before: i64 = db
                .scalar("SELECT count(*) FROM explain_test.clients")
                .await
                .unwrap()
                .unwrap()
                .parse()
                .unwrap();
            if count_before == 0 {
                db.run(
                    "INSERT INTO explain_test.clients (nom, pays)
                     SELECT 'Client ' || g, (ARRAY['FR','DE','ES','IT'])[1 + (g % 4)]
                     FROM generate_series(1, 500) g",
                )
                .await
                .unwrap();
                db.run(
                    "INSERT INTO explain_test.commandes (client_id, montant, statut)
                     SELECT 1 + (g % 500), (g % 200) + 0.50,
                            (ARRAY['payee','en_cours','annulee'])[1 + (g % 3)]
                     FROM generate_series(1, 10000) g",
                )
                .await
                .unwrap();
                db.run("ANALYZE explain_test.clients; ANALYZE explain_test.commandes;")
                    .await
                    .unwrap();
            }

            let join_plan = fetch_explain(
                &db,
                "SELECT c.pays, count(*), sum(o.montant)
                 FROM explain_test.clients c
                 JOIN explain_test.commandes o ON o.client_id = c.id
                 WHERE o.statut = 'payee'
                 GROUP BY c.pays
                 ORDER BY sum(o.montant) DESC;",
                true,
            )
            .await
            .expect("EXPLAIN ANALYZE jointure explain_test");
            assert!(join_plan.analyzed);
            assert!(join_plan.nodes.len() >= 3);
            assert!(join_plan.execution_time_ms.unwrap() > 0.0);

            // 4. DELETE avec EXPLAIN ANALYZE => doit être annulé par ROLLBACK !
            let before_cmd: i64 = db
                .scalar("SELECT count(*) FROM explain_test.commandes")
                .await
                .unwrap()
                .unwrap()
                .parse()
                .unwrap();
            let del_plan = fetch_explain(
                &db,
                "DELETE FROM explain_test.commandes WHERE statut = 'annulee';",
                true,
            )
            .await
            .expect("EXPLAIN ANALYZE DELETE avec ROLLBACK");
            assert!(del_plan.analyzed);
            assert!(del_plan.rolled_back);
            let after_cmd: i64 = db
                .scalar("SELECT count(*) FROM explain_test.commandes")
                .await
                .unwrap()
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(before_cmd, after_cmd, "DELETE doit avoir été annulé par ROLLBACK");

            // 5. CTE avec UPDATE => doit aussi être annulé par ROLLBACK !
            let cte_plan = fetch_explain(
                &db,
                "WITH u AS (
                    UPDATE explain_test.commandes SET montant = 0 WHERE id <= 10 RETURNING id
                 ) SELECT count(*) FROM u;",
                true,
            )
            .await
            .expect("EXPLAIN ANALYZE CTE UPDATE avec ROLLBACK");
            assert!(cte_plan.rolled_back);
            let zero_count: i64 = db
                .scalar("SELECT count(*) FROM explain_test.commandes WHERE montant = 0")
                .await
                .unwrap()
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(zero_count, 0, "UPDATE dans CTE doit avoir été annulé par ROLLBACK");

            // 6. Erreur SQL pendant EXPLAIN ANALYZE sur DML => connexion doit rester utilisable (ROLLBACK exécuté)
            let bad = fetch_explain(&db, "DELETE FROM explain_test.table_inexistante;", true).await;
            assert!(bad.is_err());
            let ok_after = db.scalar("SELECT 42").await.expect("connexion saine après erreur DML");
            assert_eq!(ok_after.as_deref(), Some("42"));
        });
    }
}
