//! Compléments du Schema Diff (lot 16) :
//! - types (énumérations, composites, intervalles), domaines, politiques RLS ;
//! - ordre des vues selon leurs dépendances (création et suppression).
//!
//! Les objets « simples » sont comparés par leur DDL normalisé (préfixe de schéma retiré).
//! Une énumération dont la cible est un sous-ensemble ordonné de la source est migrée par
//! `ALTER TYPE … ADD VALUE` (pas de suppression). Les autres changements passent par
//! `DROP` + `CREATE`, avec un avertissement dans le script.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use crate::db::Db;
use crate::schema_diff::{
    DiffItem, DiffObjectKind, DiffStatus, normalize_for_compare, retarget_schema,
};
use crate::templates::{quote_ident, quote_literal};

/// Objet comparé par son DDL : type, domaine ou politique RLS.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SimpleDef {
    /// Nom de l'objet (pour une politique : nom de la politique seul).
    pub name: String,
    /// `CREATE …;` qualifié par le schéma d'origine.
    pub definition: String,
    /// Table portant la politique.
    pub relation: Option<String>,
    /// Valeurs d'une énumération, dans l'ordre.
    pub enum_labels: Option<Vec<String>>,
    /// La table de la politique a la sécurité niveau ligne activée.
    pub rls: bool,
}

// ─────────────────────────────────────────────────────────────────────────────
// Chargement
// ─────────────────────────────────────────────────────────────────────────────

fn not_extension(alias: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend d WHERE d.classid = 'pg_catalog.pg_type'::regclass \
         AND d.objid = {alias}.oid AND d.deptype = 'e')"
    )
}

/// Types utilisateur du schéma : énumérations, composites autonomes, intervalles.
pub async fn fetch_types(db: &Db, schema: &str) -> Result<BTreeMap<String, SimpleDef>> {
    let sql = format!(
        r#"SELECT t.typname,
  CASE t.typtype
    WHEN 'e' THEN format('CREATE TYPE %I.%I AS ENUM (%s);', n.nspname, t.typname,
      (SELECT string_agg(quote_literal(e.enumlabel), ', ' ORDER BY e.enumsortorder)
         FROM pg_catalog.pg_enum e WHERE e.enumtypid = t.oid))
    WHEN 'c' THEN format(E'CREATE TYPE %I.%I AS (\n    %s\n);', n.nspname, t.typname,
      (SELECT string_agg(format('%I %s', a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod)),
                         E',\n    ' ORDER BY a.attnum)
         FROM pg_catalog.pg_attribute a
        WHERE a.attrelid = t.typrelid AND a.attnum > 0 AND NOT a.attisdropped))
    ELSE format('CREATE TYPE %I.%I AS RANGE (SUBTYPE = %s%s);', n.nspname, t.typname,
      pg_catalog.format_type(r.rngsubtype, NULL),
      CASE WHEN r.rngsubdiff <> 0 THEN ', SUBTYPE_DIFF = ' || r.rngsubdiff::regproc::text ELSE '' END)
  END,
  CASE WHEN t.typtype = 'e' THEN
    (SELECT json_agg(e.enumlabel ORDER BY e.enumsortorder)::text
       FROM pg_catalog.pg_enum e WHERE e.enumtypid = t.oid)
  END
FROM pg_catalog.pg_type t
JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
LEFT JOIN pg_catalog.pg_range r ON r.rngtypid = t.oid
LEFT JOIN pg_catalog.pg_class c ON c.oid = t.typrelid
WHERE n.nspname = {schema}
  AND (t.typtype IN ('e', 'r') OR (t.typtype = 'c' AND c.relkind = 'c'))
  AND {ext}
ORDER BY 1;"#,
        schema = quote_literal(schema),
        ext = not_extension("t"),
    );
    let res = db.run(&sql).await.with_context(|| format!("types de {schema}"))?;
    let mut out = BTreeMap::new();
    for row in res.rows {
        let (Some(name), Some(definition)) = (row[0].clone(), row[1].clone()) else { continue };
        let enum_labels =
            row[2].as_deref().and_then(|j| serde_json::from_str::<Vec<String>>(j).ok());
        out.insert(name.clone(), SimpleDef { name, definition, enum_labels, ..Default::default() });
    }
    Ok(out)
}

/// Domaines du schéma (type de base, défaut, NOT NULL, contraintes CHECK).
pub async fn fetch_domains(db: &Db, schema: &str) -> Result<BTreeMap<String, SimpleDef>> {
    let sql = format!(
        r#"SELECT t.typname,
  format('CREATE DOMAIN %I.%I AS %s', n.nspname, t.typname, pg_catalog.format_type(t.typbasetype, t.typtypmod))
  || CASE WHEN t.typdefault IS NOT NULL THEN E'\n    DEFAULT ' || t.typdefault ELSE '' END
  || CASE WHEN t.typnotnull THEN E'\n    NOT NULL' ELSE '' END
  || COALESCE((SELECT string_agg(format(E'\n    CONSTRAINT %I %s', c.conname, pg_catalog.pg_get_constraintdef(c.oid)), '' ORDER BY c.conname)
                 FROM pg_catalog.pg_constraint c WHERE c.contypid = t.oid AND c.contype = 'c'), '')
  || ';'
FROM pg_catalog.pg_type t
JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
WHERE n.nspname = {schema} AND t.typtype = 'd' AND {ext}
ORDER BY 1;"#,
        schema = quote_literal(schema),
        ext = not_extension("t"),
    );
    let res = db.run(&sql).await.with_context(|| format!("domaines de {schema}"))?;
    let mut out = BTreeMap::new();
    for row in res.rows {
        let (Some(name), Some(definition)) = (row[0].clone(), row[1].clone()) else { continue };
        out.insert(name.clone(), SimpleDef { name, definition, ..Default::default() });
    }
    Ok(out)
}

/// Politiques RLS des tables du schéma (clé : `table.politique`).
pub async fn fetch_policies(db: &Db, schema: &str) -> Result<BTreeMap<String, SimpleDef>> {
    if db.version_num < 90500 {
        return Ok(BTreeMap::new());
    }
    let sql = format!(
        r#"SELECT p.tablename, p.policyname,
  format('CREATE POLICY %I ON %I.%I', p.policyname, p.schemaname, p.tablename)
  || E'\n    AS ' || p.permissive || E'\n    FOR ' || p.cmd
  || E'\n    TO ' || (SELECT string_agg(CASE WHEN r::text = 'public' THEN 'PUBLIC' ELSE quote_ident(r::text) END, ', ')
                      FROM unnest(p.roles) r)
  || COALESCE(E'\n    USING (' || p.qual || ')', '')
  || COALESCE(E'\n    WITH CHECK (' || p.with_check || ')', '')
  || ';',
  c.relrowsecurity::text
FROM pg_catalog.pg_policies p
JOIN pg_catalog.pg_namespace n ON n.nspname = p.schemaname
JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = p.tablename
WHERE p.schemaname = {schema}
ORDER BY 1, 2;"#,
        schema = quote_literal(schema),
    );
    let res = db.run(&sql).await.with_context(|| format!("politiques de {schema}"))?;
    let mut out = BTreeMap::new();
    for row in res.rows {
        let (Some(table), Some(name), Some(definition)) =
            (row[0].clone(), row[1].clone(), row[2].clone())
        else {
            continue;
        };
        let rls = row[3].as_deref() == Some("true");
        out.insert(
            format!("{table}.{name}"),
            SimpleDef { name, definition, relation: Some(table), enum_labels: None, rls },
        );
    }
    Ok(out)
}

// ─────────────────────────────────────────────────────────────────────────────
// Comparaison
// ─────────────────────────────────────────────────────────────────────────────

/// Valeurs à ajouter si la cible est une sous-suite ordonnée de la source.
fn enum_additions(src: &[String], tgt: &[String]) -> Option<Vec<String>> {
    let mut it = src.iter();
    for t in tgt {
        it.by_ref().find(|s| *s == t)?;
    }
    let added: Vec<String> = src.iter().filter(|s| !tgt.contains(s)).cloned().collect();
    (!added.is_empty()).then_some(added)
}

fn same(s: &SimpleDef, src_s: &str, t: &SimpleDef, tgt_s: &str) -> bool {
    normalize_for_compare(&s.definition, src_s) == normalize_for_compare(&t.definition, tgt_s)
}

/// Ajoute au rapport les lignes d'une catégorie d'objets simples.
pub fn compare_simple(
    kind: DiffObjectKind,
    src: &BTreeMap<String, SimpleDef>,
    src_s: &str,
    tgt: &BTreeMap<String, SimpleDef>,
    tgt_s: &str,
    items: &mut Vec<DiffItem>,
) {
    let keys: BTreeSet<&String> = src.keys().chain(tgt.keys()).collect();
    for key in keys {
        let item = match (src.get(key), tgt.get(key)) {
            (Some(s), None) => DiffItem {
                kind,
                name: key.clone(),
                status: DiffStatus::SourceOnly,
                details: "Absent de la cible".into(),
                source_ddl: Some(s.definition.clone()),
                target_ddl: None,
            },
            (None, Some(t)) => DiffItem {
                kind,
                name: key.clone(),
                status: DiffStatus::TargetOnly,
                details: "Absent de la source".into(),
                source_ddl: None,
                target_ddl: Some(t.definition.clone()),
            },
            (Some(s), Some(t)) => {
                let identical = same(s, src_s, t, tgt_s);
                let details = if identical {
                    "—".to_string()
                } else if let Some(added) = s
                    .enum_labels
                    .as_ref()
                    .zip(t.enum_labels.as_ref())
                    .and_then(|(sl, tl)| enum_additions(sl, tl))
                {
                    format!("valeur(s) ajoutée(s) : {}", added.join(", "))
                } else {
                    "définition modifiée".to_string()
                };
                DiffItem {
                    kind,
                    name: key.clone(),
                    status: if identical { DiffStatus::Identical } else { DiffStatus::Different },
                    details,
                    source_ddl: Some(s.definition.clone()),
                    target_ddl: Some(t.definition.clone()),
                }
            }
            (None, None) => continue,
        };
        items.push(item);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Script de migration
// ─────────────────────────────────────────────────────────────────────────────

fn ensure_semicolon(sql: &str) -> String {
    let t = sql.trim_end();
    if t.ends_with(';') { t.to_string() } else { format!("{t};") }
}

fn drop_policy(q_tgt: &str, p: &SimpleDef) -> String {
    format!(
        "DROP POLICY IF EXISTS {} ON {q_tgt}.{};",
        quote_ident(&p.name),
        quote_ident(p.relation.as_deref().unwrap_or_default())
    )
}

/// Politiques à supprimer (absentes de la source ou modifiées). En tête du script :
/// une politique peut référencer des colonnes modifiées ensuite.
pub fn policy_drops(
    src: &BTreeMap<String, SimpleDef>,
    src_s: &str,
    tgt: &BTreeMap<String, SimpleDef>,
    tgt_s: &str,
) -> Vec<String> {
    let q_tgt = quote_ident(tgt_s);
    tgt.iter()
        .filter(|(k, t)| src.get(*k).is_none_or(|s| !same(s, src_s, t, tgt_s)))
        .map(|(_, t)| drop_policy(&q_tgt, t))
        .collect()
}

/// Politiques à créer (nouvelles ou modifiées), après les tables. Active la RLS
/// sur la table cible quand elle l'est dans la source.
pub fn policy_creates(
    src: &BTreeMap<String, SimpleDef>,
    src_s: &str,
    tgt: &BTreeMap<String, SimpleDef>,
    tgt_s: &str,
) -> Vec<String> {
    let q_tgt = quote_ident(tgt_s);
    let mut out = Vec::new();
    let mut rls_done = BTreeSet::new();
    for (k, s) in src {
        if tgt.get(k).is_some_and(|t| same(s, src_s, t, tgt_s)) {
            continue;
        }
        let table = s.relation.clone().unwrap_or_default();
        if s.rls && rls_done.insert(table.clone()) {
            out.push(format!(
                "ALTER TABLE {q_tgt}.{} ENABLE ROW LEVEL SECURITY;",
                quote_ident(&table)
            ));
        }
        out.push(ensure_semicolon(&retarget_schema(&s.definition, src_s, tgt_s)));
    }
    out
}

/// Types puis domaines : créations, ajouts de valeurs d'énumération, recréations.
/// Placé avant les séquences, fonctions et tables qui peuvent les utiliser.
pub fn type_domain_creates(
    src_types: &BTreeMap<String, SimpleDef>,
    tgt_types: &BTreeMap<String, SimpleDef>,
    src_domains: &BTreeMap<String, SimpleDef>,
    tgt_domains: &BTreeMap<String, SimpleDef>,
    src_s: &str,
    tgt_s: &str,
) -> Vec<String> {
    let q_tgt = quote_ident(tgt_s);
    let mut out = Vec::new();
    for (kw, src, tgt) in [("TYPE", src_types, tgt_types), ("DOMAIN", src_domains, tgt_domains)] {
        for (name, s) in src {
            let create = ensure_semicolon(&retarget_schema(&s.definition, src_s, tgt_s));
            let Some(t) = tgt.get(name) else {
                out.push(create);
                continue;
            };
            if same(s, src_s, t, tgt_s) {
                continue;
            }
            let qname = format!("{q_tgt}.{}", quote_ident(name));
            if let (Some(sl), Some(tl)) = (&s.enum_labels, &t.enum_labels)
                && enum_additions(sl, tl).is_some()
            {
                // Sous-suite ordonnée : on ajoute les valeurs à leur place.
                for (i, label) in sl.iter().enumerate() {
                    if tl.contains(label) {
                        continue;
                    }
                    let pos = if i > 0 {
                        format!(" AFTER {}", quote_literal(&sl[i - 1]))
                    } else if let Some(first) = tl.first() {
                        format!(" BEFORE {}", quote_literal(first))
                    } else {
                        String::new()
                    };
                    out.push(format!(
                        "ALTER TYPE {qname} ADD VALUE IF NOT EXISTS {}{pos};",
                        quote_literal(label)
                    ));
                }
                continue;
            }
            out.push(format!(
                "-- ⚠ {kw} {name} modifié : DROP puis CREATE (échoue si des colonnes l'utilisent ;\n-- dans ce cas, adapter ces colonnes d'abord).\nDROP {kw} {qname};\n{create}"
            ));
        }
    }
    out
}

/// Domaines puis types absents de la source, après la suppression des tables.
pub fn type_domain_drops(
    src_types: &BTreeMap<String, SimpleDef>,
    tgt_types: &BTreeMap<String, SimpleDef>,
    src_domains: &BTreeMap<String, SimpleDef>,
    tgt_domains: &BTreeMap<String, SimpleDef>,
    tgt_s: &str,
) -> Vec<String> {
    let q_tgt = quote_ident(tgt_s);
    let mut out = Vec::new();
    for (kw, src, tgt) in [("DOMAIN", src_domains, tgt_domains), ("TYPE", src_types, tgt_types)] {
        for name in tgt.keys().filter(|n| !src.contains_key(*n)) {
            out.push(format!("DROP {kw} IF EXISTS {q_tgt}.{};", quote_ident(name)));
        }
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// Ordre des vues
// ─────────────────────────────────────────────────────────────────────────────

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// `def` mentionne-t-elle l'objet `name` (forme citée ou nue, aux frontières d'identifiant) ?
pub fn mentions(def: &str, name: &str) -> bool {
    let quoted = quote_ident(name);
    let needle = if quoted.starts_with('"') { quoted } else { name.to_string() };
    let bytes = def.as_bytes();
    let mut from = 0;
    while let Some(pos) = def[from..].find(&needle) {
        let start = from + pos;
        let end = start + needle.len();
        let before_ok = start == 0 || !is_ident_byte(bytes[start - 1]) && bytes[start - 1] != b'"';
        let after_ok = end >= bytes.len() || !is_ident_byte(bytes[end]) && bytes[end] != b'"';
        if needle.starts_with('"') || before_ok && after_ok {
            return true;
        }
        from = start + needle.len().max(1);
    }
    false
}

/// Ordre de création des vues (dépendances d'abord). Les dépendances sont déduites
/// des noms cités dans les définitions ; en cas de cycle, l'ordre alphabétique reprend.
pub fn dependency_order(defs: &BTreeMap<String, String>) -> Vec<String> {
    let deps: BTreeMap<&String, Vec<&String>> = defs
        .iter()
        .map(|(n, d)| (n, defs.keys().filter(|o| *o != n && mentions(d, o)).collect()))
        .collect();
    let mut done: BTreeSet<&String> = BTreeSet::new();
    let mut order = Vec::new();
    while order.len() < defs.len() {
        let next = deps
            .iter()
            .find(|(n, ds)| !done.contains(*n) && ds.iter().all(|d| done.contains(d)))
            .map(|(n, _)| *n)
            .or_else(|| defs.keys().find(|n| !done.contains(n)));
        let Some(n) = next else { break };
        done.insert(n);
        order.push(n.clone());
    }
    order
}

/// Trie des instructions nommées selon `order` (les noms inconnus restent à la fin).
pub fn sort_named(stmts: Vec<(String, String)>, order: &[String], reverse: bool) -> Vec<String> {
    let rank = |n: &str| order.iter().position(|o| o == n).unwrap_or(usize::MAX);
    let mut v: Vec<(usize, usize, String)> =
        stmts.into_iter().enumerate().map(|(i, (n, s))| (rank(&n), i, s)).collect();
    v.sort_by_key(|(r, i, _)| (if reverse { usize::MAX - *r } else { *r }, *i));
    v.into_iter().map(|(_, _, s)| s).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(name: &str, d: &str) -> SimpleDef {
        SimpleDef { name: name.into(), definition: d.into(), ..Default::default() }
    }

    #[test]
    fn enum_sous_suite() {
        let s: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        assert_eq!(
            enum_additions(&s, &["a".into(), "c".into()]),
            Some(vec!["b".into(), "d".into()])
        );
        assert_eq!(enum_additions(&s, &["c".into(), "a".into()]), None);
        assert_eq!(enum_additions(&s, &s), None);
    }

    #[test]
    fn types_domaines_politiques() {
        let mut st = BTreeMap::new();
        let mut tt = BTreeMap::new();
        st.insert(
            "humeur".to_string(),
            SimpleDef {
                enum_labels: Some(vec!["triste".into(), "ok".into(), "joyeux".into()]),
                ..def("humeur", "CREATE TYPE src.humeur AS ENUM ('triste', 'ok', 'joyeux');")
            },
        );
        tt.insert(
            "humeur".to_string(),
            SimpleDef {
                enum_labels: Some(vec!["triste".into(), "joyeux".into()]),
                ..def("humeur", "CREATE TYPE tgt.humeur AS ENUM ('triste', 'joyeux');")
            },
        );
        st.insert(
            "paire".to_string(),
            def("paire", "CREATE TYPE src.paire AS (\n    a integer\n);"),
        );
        tt.insert(
            "paire".to_string(),
            def("paire", "CREATE TYPE tgt.paire AS (\n    a bigint\n);"),
        );
        tt.insert("vieux".to_string(), def("vieux", "CREATE TYPE tgt.vieux AS ENUM ('x');"));
        let mut sd = BTreeMap::new();
        sd.insert(
            "courriel".to_string(),
            def(
                "courriel",
                "CREATE DOMAIN src.courriel AS text\n    CONSTRAINT c CHECK ((VALUE ~ '@'::text));",
            ),
        );
        let td = BTreeMap::new();

        let mut items = Vec::new();
        compare_simple(DiffObjectKind::Type, &st, "src", &tt, "tgt", &mut items);
        compare_simple(DiffObjectKind::Domain, &sd, "src", &td, "tgt", &mut items);
        let status =
            |n: &str| items.iter().find(|i| i.name == n).map(|i| (i.status, i.details.clone()));
        assert_eq!(
            status("humeur"),
            Some((DiffStatus::Different, "valeur(s) ajoutée(s) : ok".into()))
        );
        assert_eq!(status("paire").unwrap().0, DiffStatus::Different);
        assert_eq!(status("vieux").unwrap().0, DiffStatus::TargetOnly);
        assert_eq!(status("courriel").unwrap().0, DiffStatus::SourceOnly);

        let creates = type_domain_creates(&st, &tt, &sd, &td, "src", "tgt").join("\n");
        assert!(
            creates.contains("ALTER TYPE tgt.humeur ADD VALUE IF NOT EXISTS 'ok' AFTER 'triste';"),
            "{creates}"
        );
        assert!(
            creates.contains("DROP TYPE tgt.paire;\nCREATE TYPE tgt.paire AS (\n    a integer\n);"),
            "{creates}"
        );
        assert!(creates.contains("CREATE DOMAIN tgt.courriel AS text"), "{creates}");
        let drops = type_domain_drops(&st, &tt, &sd, &td, "tgt");
        assert_eq!(drops, ["DROP TYPE IF EXISTS tgt.vieux;"]);

        // Politiques : modifiée → DROP puis CREATE, RLS activée.
        let mut sp = BTreeMap::new();
        let mut tp = BTreeMap::new();
        sp.insert(
            "t.p".to_string(),
            SimpleDef { relation: Some("t".into()), rls: true, ..def("p", "CREATE POLICY p ON src.t\n    AS PERMISSIVE\n    FOR SELECT\n    TO PUBLIC\n    USING ((id > 0));") },
        );
        tp.insert(
            "t.p".to_string(),
            SimpleDef {
                relation: Some("t".into()),
                ..def(
                    "p",
                    "CREATE POLICY p ON tgt.t\n    AS PERMISSIVE\n    FOR ALL\n    TO PUBLIC;",
                )
            },
        );
        assert_eq!(policy_drops(&sp, "src", &tp, "tgt"), ["DROP POLICY IF EXISTS p ON tgt.t;"]);
        let c = policy_creates(&sp, "src", &tp, "tgt");
        assert_eq!(c[0], "ALTER TABLE tgt.t ENABLE ROW LEVEL SECURITY;");
        assert!(c[1].starts_with("CREATE POLICY p ON tgt.t"));
        // Identiques : rien.
        assert!(policy_drops(&sp, "src", &sp, "src").is_empty());
    }

    #[test]
    fn ordre_des_vues() {
        let mut defs = BTreeMap::new();
        defs.insert("a_total".to_string(), " SELECT sum(x) FROM s.z_base;".to_string());
        defs.insert("b_top".to_string(), " SELECT * FROM a_total;".to_string());
        defs.insert("z_base".to_string(), " SELECT 1 AS x;".to_string());
        defs.insert("Maj".to_string(), " SELECT 1;".to_string());
        defs.insert(
            "m_vue".to_string(),
            " SELECT * FROM \"Maj\" JOIN z_base_bis ON true;".to_string(),
        );
        let order = dependency_order(&defs);
        let pos = |n: &str| order.iter().position(|o| o == n).unwrap();
        assert!(pos("z_base") < pos("a_total"));
        assert!(pos("a_total") < pos("b_top"));
        assert!(pos("Maj") < pos("m_vue"));
        // « z_base_bis » ne doit pas être pris pour « z_base ».
        assert!(!mentions(" SELECT * FROM z_base_bis;", "z_base"));
        let sorted = sort_named(
            vec![
                ("b_top".into(), "B".into()),
                ("a_total".into(), "A".into()),
                ("z_base".into(), "Z".into()),
            ],
            &order,
            false,
        );
        assert_eq!(sorted, ["Z", "A", "B"]);
        let rev = sort_named(
            vec![
                ("z_base".into(), "Z".into()),
                ("b_top".into(), "B".into()),
                ("a_total".into(), "A".into()),
            ],
            &order,
            true,
        );
        assert_eq!(rev, ["B", "A", "Z"]);
    }
}
