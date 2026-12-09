//! Collage de lignes dans la grille (collage du terminal, ex. `Ctrl+Maj+V`).
//!
//! Le texte collé est lu en TSV (format de `C` / `Y`, d'un tableur ou de `COPY`) :
//! une ligne par enregistrement, champs séparés par des tabulations, champ vide ou `\N` = NULL,
//! échappements `\t`, `\n`, `\r`, `\\`.
//!
//! Si la première ligne reprend des noms de colonnes de la table, elle sert d'en-tête
//! (les colonnes sont associées par nom) ; sinon l'association se fait dans l'ordre.
//! Une fenêtre montre les colonnes visées et un aperçu : `Espace` exclut une colonne
//! (elle prendra sa valeur par défaut, utile pour `serial` / `identity`), `Entrée` insère
//! tout en une transaction.

use anyhow::{Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Cell, Clear, Paragraph, Row, Table};

use crate::db::Db;
use crate::edit::{EditTarget, qualified_table};
use crate::templates::quote_ident;

/// Nombre de lignes par `INSERT … VALUES (…), (…)`.
const CHUNK: usize = 500;

/// Découpe le texte collé en lignes et champs.
pub fn parse_tsv(text: &str) -> Vec<Vec<Option<String>>> {
    let text = text.replace("\r\n", "\n");
    let mut lines: Vec<&str> = text.split('\n').collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.into_iter().map(|l| l.split('\t').map(unescape_field).collect()).collect()
}

fn unescape_field(raw: &str) -> Option<String> {
    if raw.is_empty() || raw == "\\N" {
        return None;
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    Some(out)
}

/// Collage prêt à être confirmé.
#[derive(Debug, Clone)]
pub struct PasteDialog {
    pub target: EditTarget,
    /// Colonnes de la table (ordre de la grille).
    pub table_cols: Vec<String>,
    /// Pour chaque champ collé : colonne visée.
    pub mapping: Vec<String>,
    /// Champ inclus dans l'insertion (sinon : valeur par défaut).
    pub included: Vec<bool>,
    pub rows: Vec<Vec<Option<String>>>,
    pub header_used: bool,
    cursor: usize,
}

/// Requête d'insertion multiple.
#[derive(Debug, Clone)]
pub struct PasteRequest {
    pub server: usize,
    pub db: String,
    pub schema: String,
    pub table: String,
    pub cols: Vec<String>,
    pub all_cols: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}

pub enum PasteAction {
    Consumed,
    Cancel(String),
    Submit(PasteRequest),
}

impl PasteDialog {
    /// Prépare le collage ; erreur lisible si le texte ne correspond pas à la table.
    pub fn new(target: EditTarget, table_cols: Vec<String>, text: &str) -> Result<Self, String> {
        let mut rows = parse_tsv(text);
        if rows.is_empty() {
            return Err("Collage vide.".into());
        }
        let first = &rows[0];
        let header: Option<Vec<String>> = first
            .iter()
            .map(|f| {
                let f = f.as_deref()?.trim();
                table_cols.iter().find(|c| c.as_str() == f || c.eq_ignore_ascii_case(f)).cloned()
            })
            .collect();
        let header = header.filter(|h| {
            let mut seen = std::collections::HashSet::new();
            h.iter().all(|c| seen.insert(c))
        });
        let (mapping, header_used) = match header {
            Some(h) => {
                rows.remove(0);
                (h, true)
            }
            None => {
                let width = rows.iter().map(Vec::len).max().unwrap_or(0);
                if width > table_cols.len() {
                    return Err(format!(
                        "Collage refusé : {width} champs par ligne pour {} colonnes dans {}.",
                        table_cols.len(),
                        target.table
                    ));
                }
                (table_cols[..width].to_vec(), false)
            }
        };
        if rows.is_empty() {
            return Err("Collage : seulement une ligne d'en-têtes, aucune donnée.".into());
        }
        if let Some((i, r)) = rows.iter().enumerate().find(|(_, r)| r.len() != mapping.len()) {
            return Err(format!(
                "Collage refusé : la ligne {} a {} champ(s), {} attendu(s).",
                i + 1 + usize::from(header_used),
                r.len(),
                mapping.len()
            ));
        }
        let included = vec![true; mapping.len()];
        Ok(Self { target, table_cols, mapping, included, rows, header_used, cursor: 0 })
    }

    pub fn title(&self) -> String {
        format!(
            " Coller {} ligne(s) dans {} ",
            self.rows.len(),
            qualified_table(&self.target.schema, &self.target.table)
        )
    }

    pub fn on_key(&mut self, key: KeyEvent) -> PasteAction {
        match key.code {
            KeyCode::Esc | KeyCode::Char('n') => PasteAction::Cancel("Collage annulé.".into()),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Up => {
                self.cursor = self.cursor.saturating_sub(1);
                PasteAction::Consumed
            }
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Down | KeyCode::Tab => {
                self.cursor = (self.cursor + 1).min(self.mapping.len().saturating_sub(1));
                PasteAction::Consumed
            }
            KeyCode::Char(' ') => {
                if let Some(v) = self.included.get_mut(self.cursor) {
                    *v = !*v;
                }
                PasteAction::Consumed
            }
            KeyCode::Enter | KeyCode::Char('o') => match self.request() {
                Ok(r) => PasteAction::Submit(r),
                Err(e) => PasteAction::Cancel(e),
            },
            _ => PasteAction::Consumed,
        }
    }

    pub fn request(&self) -> Result<PasteRequest, String> {
        let keep: Vec<usize> = (0..self.mapping.len()).filter(|&i| self.included[i]).collect();
        let t = &self.target;
        Ok(PasteRequest {
            server: t.server,
            db: t.db.clone(),
            schema: t.schema.clone(),
            table: t.table.clone(),
            cols: keep.iter().map(|&i| self.mapping[i].clone()).collect(),
            all_cols: self.table_cols.clone(),
            rows: self.rows.iter().map(|r| keep.iter().map(|&i| r[i].clone()).collect()).collect(),
        })
    }
}

/// `INSERT INTO t (a, b) VALUES ($1, $2), ($3, $4) RETURNING …` pour `n` lignes.
pub fn build_multi_insert_sql(req: &PasteRequest, n: usize) -> Result<String> {
    let returning = req
        .all_cols
        .iter()
        .map(|c| {
            let q = quote_ident(c);
            format!("CASE WHEN {q} IS NULL THEN NULL ELSE pg_catalog.format('%s', {q}) END")
        })
        .collect::<Vec<_>>()
        .join(", ");
    if returning.is_empty() {
        return Err(anyhow!("aucune colonne à retourner"));
    }
    let target = qualified_table(&req.schema, &req.table);
    if req.cols.is_empty() {
        // Toutes les colonnes exclues : une ligne par défaut à chaque fois (n requêtes).
        return Ok(format!("INSERT INTO {target} DEFAULT VALUES RETURNING {returning}"));
    }
    let cols = req.cols.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", ");
    let w = req.cols.len();
    let values = (0..n)
        .map(|r| {
            let ph = (1..=w).map(|c| format!("${}", r * w + c)).collect::<Vec<_>>().join(", ");
            format!("({ph})")
        })
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!("INSERT INTO {target} ({cols}) VALUES {values} RETURNING {returning}"))
}

async fn insert_all(db: &Db, req: &PasteRequest) -> Result<Vec<Vec<Option<String>>>> {
    let mut out = Vec::with_capacity(req.rows.len());
    if req.cols.is_empty() {
        let sql = build_multi_insert_sql(req, 1)?;
        for _ in &req.rows {
            out.extend(db.query_text_params(&sql, &[]).await?);
        }
        return Ok(out);
    }
    for chunk in req.rows.chunks(CHUNK) {
        let sql = build_multi_insert_sql(req, chunk.len())?;
        let params: Vec<Option<String>> = chunk.iter().flatten().cloned().collect();
        out.extend(db.query_text_params(&sql, &params).await?);
    }
    Ok(out)
}

/// Insère toutes les lignes dans une transaction ; renvoie les lignes relues.
pub async fn paste_rows(db: &Db, req: &PasteRequest) -> Result<Vec<Vec<Option<String>>>> {
    db.run("BEGIN").await?;
    match insert_all(db, req).await {
        Ok(rows) => {
            if let Err(e) = db.run("COMMIT").await {
                let _ = db.run("ROLLBACK").await;
                return Err(e);
            }
            Ok(rows)
        }
        Err(e) => {
            let _ = db.run("ROLLBACK").await;
            Err(anyhow!("{e:#} — rien n'a été inséré (ROLLBACK)."))
        }
    }
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

pub fn draw(f: &mut Frame, dlg: &PasteDialog, area: Rect) {
    let popup = centered(area, area.width.saturating_sub(6), 20);
    f.render_widget(Clear, popup);
    let outer = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Cyan))
        .title(dlg.title())
        .title_bottom(
            Line::from(" ←→ colonne · Espace : inclure / valeur par défaut · Entrée : insérer · Échap : annuler ")
                .style(Style::default().fg(Color::Gray)),
        );
    let inner = outer.inner(popup);
    f.render_widget(outer, popup);
    let [info, table] = Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).areas(inner);
    let excluded = dlg.included.iter().filter(|i| !**i).count();
    let mut msg = vec![Span::raw(if dlg.header_used {
        "Colonnes associées par nom (1re ligne = en-têtes)."
    } else {
        "Colonnes associées dans l'ordre (pas d'en-têtes reconnus)."
    })];
    if excluded > 0 {
        msg.push(Span::styled(
            format!(" {excluded} colonne(s) exclue(s) : valeur par défaut."),
            Style::default().fg(Color::Yellow),
        ));
    }
    f.render_widget(
        Paragraph::new(vec![
            Line::from(msg),
            Line::styled("Une seule transaction : tout ou rien.", Style::default().fg(Color::Gray)),
        ]),
        info,
    );
    let header = Row::new(dlg.mapping.iter().enumerate().map(|(i, c)| {
        let mark = if dlg.included[i] { "☑ " } else { "☐ " };
        let mut style = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
        if !dlg.included[i] {
            style = Style::default().fg(Color::DarkGray).add_modifier(Modifier::CROSSED_OUT);
        }
        if i == dlg.cursor {
            style = style.bg(Color::Cyan).fg(Color::Black);
        }
        Cell::from(format!("{mark}{c}")).style(style)
    }));
    let rows = dlg.rows.iter().take(50).map(|r| {
        Row::new(r.iter().enumerate().map(|(i, v)| {
            if !dlg.included[i] {
                return Cell::from("DEFAULT").style(Style::default().fg(Color::DarkGray).italic());
            }
            match v {
                Some(v) => Cell::from(v.replace('\n', "⏎")),
                None => Cell::from("NULL").style(Style::default().fg(Color::DarkGray).italic()),
            }
        }))
    });
    let widths: Vec<Constraint> = dlg
        .mapping
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let data = dlg
                .rows
                .iter()
                .take(50)
                .filter_map(|r| r[i].as_ref())
                .map(|v| v.chars().count())
                .max()
                .unwrap_or(4);
            Constraint::Length(data.max(c.chars().count() + 2).clamp(7, 30) as u16)
        })
        .collect();
    f.render_widget(Table::new(rows, widths).header(header).column_spacing(2), table);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> EditTarget {
        EditTarget {
            server: 0,
            db: "demo".into(),
            schema: "ventes".into(),
            table: "clients".into(),
            pk_cols: vec!["id".into()],
            pk_indices: vec![0],
        }
    }

    fn cols() -> Vec<String> {
        vec!["id".into(), "nom".into(), "ville".into()]
    }

    #[test]
    fn analyse_tsv() {
        assert_eq!(
            parse_tsv("a\t\tb\\tc\r\n\\N\tx\\\\y\n\n"),
            vec![
                vec![Some("a".into()), None, Some("b\tc".into())],
                vec![None, Some("x\\y".into())]
            ]
        );
    }

    #[test]
    fn entetes_par_nom_et_exclusion() {
        let mut d =
            PasteDialog::new(target(), cols(), "VILLE\tnom\nLyon\tBob\nNantes\t\n").unwrap();
        assert!(d.header_used);
        assert_eq!(d.mapping, ["ville", "nom"]);
        assert_eq!(d.rows.len(), 2);
        let r = d.request().unwrap();
        assert_eq!(
            build_multi_insert_sql(&r, 2).unwrap().split(" RETURNING").next().unwrap(),
            "INSERT INTO ventes.clients (ville, nom) VALUES ($1, $2), ($3, $4)"
        );
        // Exclure « ville ».
        d.on_key(KeyEvent::from(KeyCode::Char(' ')));
        let r = d.request().unwrap();
        assert_eq!(r.cols, ["nom"]);
        assert_eq!(r.rows, vec![vec![Some("Bob".into())], vec![None]]);
    }

    #[test]
    fn ordre_et_erreurs() {
        let d = PasteDialog::new(target(), cols(), "1\tAlice\n2\tBob").unwrap();
        assert!(!d.header_used);
        assert_eq!(d.mapping, ["id", "nom"]);
        assert!(PasteDialog::new(target(), cols(), "1\t2\t3\t4").unwrap_err().contains("4 champs"));
        assert!(PasteDialog::new(target(), cols(), "1\t2\n3").unwrap_err().contains("ligne 2"));
        assert!(PasteDialog::new(target(), cols(), "id\tnom\n").unwrap_err().contains("en-têtes"));
        assert!(PasteDialog::new(target(), cols(), "\n").is_err());
    }
}
