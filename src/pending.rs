//! Mode « modifications en lot » de la grille (`L`).
//!
//! Quand le mode est actif, les éditions de cellule (`e`) et les suppressions de ligne (`D`)
//! ne partent pas tout de suite en base : elles s'accumulent et s'affichent dans la grille
//! (valeur modifiée en jaune, ligne supprimée barrée en rouge).
//!
//! - `Ctrl+S` enregistre tout dans **une seule transaction** (un `UPDATE` par ligne,
//!   toutes colonnes modifiées ensemble, puis les `DELETE`). Une erreur ou une ligne
//!   introuvable annule tout (`ROLLBACK`) et les modifications restent en attente.
//! - `u` annule la dernière modification en attente, `U` les abandonne toutes.

use std::collections::BTreeMap;

use anyhow::{Result, anyhow};

use crate::db::Db;
use crate::edit::{
    DeleteRequest, UpdateRequest, build_delete_sql, format_pk_summary, qualified_table,
};
use crate::templates::quote_ident;

/// Modifications d'une ligne : valeurs de clé d'origine et nouvelles valeurs par colonne.
#[derive(Debug, Clone, PartialEq)]
pub struct RowUpdate {
    pub pk_values: Vec<Option<String>>,
    pub cols: BTreeMap<String, Option<String>>,
}

/// Table visée par le lot.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchTarget {
    pub server: usize,
    pub db: String,
    pub schema: String,
    pub table: String,
    pub pk_cols: Vec<String>,
    pub all_cols: Vec<String>,
}

/// Lot prêt à être exécuté.
#[derive(Debug, Clone)]
pub struct Batch {
    pub target: BatchTarget,
    /// Mises à jour par indice de ligne (dans le résultat d'origine).
    pub updates: BTreeMap<usize, RowUpdate>,
    /// Suppressions : indice de ligne → valeurs de clé.
    pub deletes: BTreeMap<usize, Vec<Option<String>>>,
}

/// Résultat d'un lot enregistré.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchSaved {
    /// Lignes relues après `UPDATE … RETURNING`.
    pub updated: Vec<(usize, Vec<Option<String>>)>,
    /// Indices des lignes supprimées.
    pub deleted: Vec<usize>,
}

#[derive(Debug, Clone)]
enum Undo {
    /// Valeur en attente précédente de la cellule (`None` = pas de modification avant).
    Cell { row: usize, col: String, previous: Option<Option<String>> },
    /// Suppression, avec les mises à jour de la ligne retirées à ce moment-là.
    Delete { row: usize, removed: Option<RowUpdate> },
}

/// Modifications en attente d'un onglet.
#[derive(Debug, Default)]
pub struct PendingChanges {
    pub enabled: bool,
    target: Option<BatchTarget>,
    updates: BTreeMap<usize, RowUpdate>,
    deletes: BTreeMap<usize, Vec<Option<String>>>,
    undo: Vec<Undo>,
}

impl PendingChanges {
    /// Nombre de modifications (cellules modifiées + lignes supprimées).
    pub fn count(&self) -> usize {
        self.updates.values().map(|u| u.cols.len()).sum::<usize>() + self.deletes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// Bascule le mode. Refuse de le quitter s'il reste des modifications.
    pub fn toggle(&mut self) -> String {
        if self.enabled && !self.is_empty() {
            return format!(
                "{} modification(s) en attente : Ctrl+S pour enregistrer ou U pour abandonner avant de quitter le mode lot.",
                self.count()
            );
        }
        self.enabled = !self.enabled;
        if self.enabled {
            "Mode lot activé : e / D s'accumulent · Ctrl+S enregistrer · u annuler la dernière · U tout abandonner · L quitter.".into()
        } else {
            "Mode lot désactivé : les modifications partent de nouveau immédiatement.".into()
        }
    }

    /// Abandonne tout (le mode reste actif).
    pub fn discard(&mut self) -> String {
        let n = self.count();
        self.clear();
        if n == 0 {
            "Aucune modification en attente.".into()
        } else {
            format!("{n} modification(s) abandonnée(s).")
        }
    }

    fn clear(&mut self) {
        self.updates.clear();
        self.deletes.clear();
        self.undo.clear();
        self.target = None;
    }

    /// Le résultat de la grille a changé : on oublie tout et on quitte le mode.
    /// Renvoie le nombre de modifications perdues.
    pub fn reset(&mut self) -> usize {
        let n = self.count();
        self.clear();
        self.enabled = false;
        n
    }

    /// Valeur en attente pour une cellule.
    pub fn cell(&self, row: usize, col: &str) -> Option<&Option<String>> {
        self.updates.get(&row).and_then(|u| u.cols.get(col))
    }

    pub fn is_deleted(&self, row: usize) -> bool {
        self.deletes.contains_key(&row)
    }

    fn check_target(&mut self, target: BatchTarget) -> Result<(), String> {
        match &self.target {
            Some(t) if *t != target => {
                Err("Le lot vise une autre table : Ctrl+S ou U d'abord.".into())
            }
            _ => {
                self.target = Some(target);
                Ok(())
            }
        }
    }

    /// Ajoute une modification de cellule. `original` = valeur actuelle en base (dans la grille).
    pub fn queue_update(&mut self, req: UpdateRequest, original: Option<String>) -> String {
        if self.deletes.contains_key(&req.row_idx) {
            return "Ligne marquée pour suppression : u pour annuler la suppression d'abord."
                .into();
        }
        let target = BatchTarget {
            server: req.server,
            db: req.db.clone(),
            schema: req.schema.clone(),
            table: req.table.clone(),
            pk_cols: req.pk_cols.clone(),
            all_cols: req.all_cols.clone(),
        };
        if let Err(e) = self.check_target(target) {
            return e;
        }
        let mut params = req.params.into_iter();
        let value = params.next().flatten();
        let pk_values: Vec<Option<String>> = params.collect();
        let row = req.row_idx;
        let col = req.col_name;
        let previous = self.cell(row, &col).cloned();
        let entry = self
            .updates
            .entry(row)
            .or_insert_with(|| RowUpdate { pk_values, cols: BTreeMap::new() });
        let reverted = value == original;
        if reverted {
            entry.cols.remove(&col);
        } else {
            entry.cols.insert(col.clone(), value);
        }
        if entry.cols.is_empty() {
            self.updates.remove(&row);
        }
        let msg = if reverted {
            format!("« {col} » revient à sa valeur d'origine.")
        } else {
            format!(
                "« {col} » modifiée (en attente) · {} modification(s) · Ctrl+S pour enregistrer.",
                self.count()
            )
        };
        self.undo.push(Undo::Cell { row, col, previous });
        self.forget_target_if_empty();
        msg
    }

    /// Marque une ligne pour suppression.
    pub fn queue_delete(&mut self, req: DeleteRequest, all_cols: Vec<String>) -> String {
        let target = BatchTarget {
            server: req.server,
            db: req.db.clone(),
            schema: req.schema.clone(),
            table: req.table.clone(),
            pk_cols: req.pk_cols.clone(),
            all_cols,
        };
        if let Err(e) = self.check_target(target) {
            return e;
        }
        let row = req.row_idx;
        if self.deletes.contains_key(&row) {
            return "Ligne déjà marquée pour suppression.".into();
        }
        let removed = self.updates.remove(&row);
        let summary = format_pk_summary(&req.pk_cols, &req.params);
        self.deletes.insert(row, req.params);
        self.undo.push(Undo::Delete { row, removed });
        format!(
            "Ligne ({summary}) marquée pour suppression · {} modification(s) · Ctrl+S pour enregistrer.",
            self.count()
        )
    }

    /// Annule la dernière modification en attente.
    pub fn undo_last(&mut self) -> String {
        let Some(last) = self.undo.pop() else {
            return "Aucune modification en attente à annuler.".into();
        };
        let msg = match last {
            Undo::Cell { row, col, previous } => {
                match previous {
                    Some(v) => {
                        if let Some(u) = self.updates.get_mut(&row) {
                            u.cols.insert(col.clone(), v);
                        }
                    }
                    None => {
                        if let Some(u) = self.updates.get_mut(&row) {
                            u.cols.remove(&col);
                            if u.cols.is_empty() {
                                self.updates.remove(&row);
                            }
                        }
                    }
                }
                format!("Modification de « {col} » annulée.")
            }
            Undo::Delete { row, removed } => {
                self.deletes.remove(&row);
                if let Some(u) = removed {
                    self.updates.insert(row, u);
                }
                "Suppression annulée.".into()
            }
        };
        self.forget_target_if_empty();
        format!("{msg} Reste {} modification(s).", self.count())
    }

    fn forget_target_if_empty(&mut self) {
        if self.is_empty() {
            self.target = None;
        }
    }

    /// Copie du lot pour exécution (les modifications restent en attente jusqu'au succès).
    pub fn batch(&self) -> Option<Batch> {
        let target = self.target.clone()?;
        if self.is_empty() {
            return None;
        }
        Some(Batch { target, updates: self.updates.clone(), deletes: self.deletes.clone() })
    }

    /// Lot enregistré : on vide la file (le mode reste actif).
    pub fn saved(&mut self) {
        self.clear();
    }
}

/// `UPDATE … SET a = $1, b = $2 WHERE pk = $3 RETURNING …` (valeurs en texte).
pub fn build_row_update_sql(target: &BatchTarget, cols: &[&String]) -> Result<String> {
    if target.pk_cols.is_empty() {
        return Err(anyhow!("la table n'a pas de clé primaire"));
    }
    if cols.is_empty() {
        return Err(anyhow!("aucune colonne à modifier"));
    }
    let set = cols
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{} = ${}", quote_ident(c), i + 1))
        .collect::<Vec<_>>()
        .join(", ");
    let where_clause = target
        .pk_cols
        .iter()
        .enumerate()
        .map(|(i, pk)| format!("{} = ${}", quote_ident(pk), cols.len() + i + 1))
        .collect::<Vec<_>>()
        .join(" AND ");
    let returning = target
        .all_cols
        .iter()
        .map(|c| {
            let q = quote_ident(c);
            format!("CASE WHEN {q} IS NULL THEN NULL ELSE pg_catalog.format('%s', {q}) END")
        })
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!(
        "UPDATE {} SET {set} WHERE {where_clause} RETURNING {returning}",
        qualified_table(&target.schema, &target.table)
    ))
}

/// Texte SQL du lot (aperçu, valeurs en paramètres).
#[cfg(test)]
pub fn preview_sql(batch: &Batch) -> Vec<String> {
    let mut out = vec!["BEGIN;".to_string()];
    for u in batch.updates.values() {
        let cols: Vec<&String> = u.cols.keys().collect();
        if let Ok(sql) = build_row_update_sql(&batch.target, &cols) {
            out.push(format!("{};", sql.split(" RETURNING ").next().unwrap_or(&sql)));
        }
    }
    for _ in batch.deletes.values() {
        if let Ok(sql) =
            build_delete_sql(&batch.target.schema, &batch.target.table, &batch.target.pk_cols)
        {
            out.push(format!("{sql};"));
        }
    }
    out.push("COMMIT;".into());
    out
}

async fn run_batch(db: &Db, batch: &Batch) -> Result<BatchSaved> {
    let t = &batch.target;
    let mut updated = Vec::new();
    for (&row, u) in &batch.updates {
        let cols: Vec<&String> = u.cols.keys().collect();
        let sql = build_row_update_sql(t, &cols)?;
        let mut params: Vec<Option<String>> = u.cols.values().cloned().collect();
        params.extend(u.pk_values.iter().cloned());
        let rows = db.query_text_params(&sql, &params).await?;
        let Some(new_row) = rows.into_iter().next() else {
            return Err(anyhow!(
                "ligne introuvable ({}) : modifiée ou supprimée entre-temps. Rien n'a été enregistré.",
                format_pk_summary(&t.pk_cols, &u.pk_values)
            ));
        };
        updated.push((row, new_row));
    }
    let delete_sql = build_delete_sql(&t.schema, &t.table, &t.pk_cols)?;
    let mut deleted = Vec::new();
    for (&row, pk) in &batch.deletes {
        let n = db.execute_text_params(&delete_sql, pk).await?;
        if n == 0 {
            return Err(anyhow!(
                "ligne à supprimer introuvable ({}). Rien n'a été enregistré.",
                format_pk_summary(&t.pk_cols, pk)
            ));
        }
        deleted.push(row);
    }
    Ok(BatchSaved { updated, deleted })
}

/// Exécute le lot dans une transaction (`ROLLBACK` au moindre échec).
pub async fn save_batch(db: &Db, batch: &Batch) -> Result<BatchSaved> {
    db.run("BEGIN").await?;
    match run_batch(db, batch).await {
        Ok(saved) => {
            if let Err(e) = db.run("COMMIT").await {
                let _ = db.run("ROLLBACK").await;
                return Err(e);
            }
            Ok(saved)
        }
        Err(e) => {
            let _ = db.run("ROLLBACK").await;
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upd(row: usize, col: &str, val: Option<&str>) -> UpdateRequest {
        UpdateRequest {
            server: 0,
            db: "demo".into(),
            schema: "ventes".into(),
            table: "clients".into(),
            col_name: col.into(),
            pk_cols: vec!["id".into()],
            all_cols: vec!["id".into(), "nom".into(), "ville".into()],
            row_idx: row,
            params: vec![val.map(str::to_string), Some(format!("{}", row + 1))],
        }
    }

    fn del(row: usize) -> DeleteRequest {
        DeleteRequest {
            server: 0,
            db: "demo".into(),
            schema: "ventes".into(),
            table: "clients".into(),
            pk_cols: vec!["id".into()],
            row_idx: row,
            params: vec![Some(format!("{}", row + 1))],
        }
    }

    fn cols() -> Vec<String> {
        vec!["id".into(), "nom".into(), "ville".into()]
    }

    #[test]
    fn file_annulation_et_sql() {
        let mut p = PendingChanges::default();
        p.toggle();
        assert!(p.enabled);
        p.queue_update(upd(0, "nom", Some("A")), Some("a".into()));
        p.queue_update(upd(0, "ville", None), Some("Paris".into()));
        p.queue_update(upd(0, "nom", Some("B")), Some("a".into()));
        assert_eq!(p.count(), 2);
        assert_eq!(p.cell(0, "nom"), Some(&Some("B".into())));
        // Quitter le mode est refusé tant qu'il reste des modifications.
        assert!(p.toggle().contains("en attente"));
        assert!(p.enabled);
        // Annuler la dernière : « nom » revient à « A ».
        p.undo_last();
        assert_eq!(p.cell(0, "nom"), Some(&Some("A".into())));
        // Revenir à la valeur d'origine retire la modification.
        p.queue_update(upd(0, "nom", Some("a")), Some("a".into()));
        assert_eq!(p.cell(0, "nom"), None);
        assert_eq!(p.count(), 1);
        // Suppression : retire les mises à jour de la ligne ; annuler les remet.
        p.queue_delete(del(0), cols());
        assert!(p.is_deleted(0));
        assert_eq!(p.cell(0, "ville"), None);
        assert!(p.queue_update(upd(0, "nom", Some("x")), None).contains("suppression"));
        p.undo_last();
        assert!(!p.is_deleted(0));
        assert_eq!(p.cell(0, "ville"), Some(&None));
        p.queue_delete(del(2), cols());
        let batch = p.batch().unwrap();
        let sql = preview_sql(&batch);
        assert_eq!(
            sql,
            [
                "BEGIN;",
                "UPDATE ventes.clients SET ville = $1 WHERE id = $2;",
                "DELETE FROM ventes.clients WHERE id = $1;",
                "COMMIT;"
            ]
        );
        assert!(p.discard().contains("2 modification"));
        assert!(p.batch().is_none());
    }

    #[test]
    fn sql_plusieurs_colonnes() {
        let t = BatchTarget {
            server: 0,
            db: "d".into(),
            schema: "public".into(),
            table: "user".into(),
            pk_cols: vec!["a".into(), "b".into()],
            all_cols: vec!["a".into()],
        };
        let (x, y) = ("Nom".to_string(), "v".to_string());
        assert_eq!(
            build_row_update_sql(&t, &[&x, &y]).unwrap(),
            "UPDATE public.\"user\" SET \"Nom\" = $1, v = $2 WHERE a = $3 AND b = $4 RETURNING CASE WHEN a IS NULL THEN NULL ELSE pg_catalog.format('%s', a) END"
        );
    }
}
