//! Exports Mermaid et DOT.

use super::*;

// ─────────────────────────────────────────────────────────────────────────────
// Exports Mermaid erDiagram et DOT Graphviz
// ─────────────────────────────────────────────────────────────────────────────

/// Exporte le diagramme au format Mermaid `erDiagram`.
pub fn export_mermaid(diagram: &ErdDiagram) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "%% Diagramme ERD généré par pgadmin4-tui ({} / {} — {})",
        diagram.server,
        diagram.db,
        diagram.scope_label()
    );
    out.push_str("erDiagram\n");

    let multi_schema = diagram.multi_schema();
    for table in &diagram.tables {
        let entity = mermaid_entity_id(table, multi_schema);
        let _ = writeln!(out, "    {entity} {{");
        for col in &table.columns {
            let typ = mermaid_type(&abbreviate_type(&col.data_type));
            let col_name = mermaid_attr_name(&col.name);
            let badge = column_badge(col);
            let comment = if col.not_null { " \"NOT NULL\"" } else { "" };
            if badge.is_empty() {
                let _ = writeln!(out, "        {typ} {col_name}{comment}");
            } else {
                let _ = writeln!(out, "        {typ} {col_name} {badge}{comment}");
            }
        }
        out.push_str("    }\n");
    }

    if !diagram.foreign_keys.is_empty() {
        out.push('\n');
        for fk in &diagram.foreign_keys {
            let parent = mermaid_entity_id(&diagram.tables[fk.to_table], multi_schema);
            let child = mermaid_entity_id(&diagram.tables[fk.from_table], multi_schema);
            let conn = fk.mermaid_connector();
            let label = escape_mermaid_label(&format!(
                "{} ({} -> {})",
                fk.name,
                fk.local_cols_label(),
                fk.ref_cols_label()
            ));
            let _ = writeln!(out, "    {parent} {conn} {child} : \"{label}\"");
        }
    }

    out
}

pub(super) fn mermaid_entity_id(table: &ErdTable, multi_schema: bool) -> String {
    let raw = table.display_title(multi_schema);
    if !raw.is_empty()
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && raw
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    {
        raw
    } else {
        format!("\"{}\"", raw.replace('"', "\\\""))
    }
}

pub(super) fn mermaid_type(short_type: &str) -> String {
    let cleaned: String = short_type
        .chars()
        .map(|c| match c {
            ' ' | '\t' => '_',
            '(' | ')' | ',' => '~',
            other => other,
        })
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

pub(super) fn mermaid_attr_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub(super) fn escape_mermaid_label(s: &str) -> String {
    s.replace('"', "'")
}

/// Exporte le diagramme au format DOT Graphviz (`digraph erd`).
pub fn export_dot(diagram: &ErdDiagram) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Diagramme ERD généré par pgadmin4-tui ({} / {} — {})",
        diagram.server,
        diagram.db,
        diagram.scope_label()
    );
    out.push_str("digraph erd {\n");
    out.push_str("    rankdir=LR;\n");
    out.push_str("    graph [fontname=\"monospace\", pad=\"0.4\", nodesep=\"0.5\", ranksep=\"0.9\"];\n");
    out.push_str("    node [shape=plain, fontname=\"monospace\", fontsize=10];\n");
    out.push_str("    edge [fontname=\"monospace\", fontsize=9];\n\n");

    let multi_schema = diagram.multi_schema();
    for table in &diagram.tables {
        let node_id = dot_quote(&format!("{}.{}", table.schema, table.name));
        let title = escape_html(&table.display_title(multi_schema));
        let _ = writeln!(out, "    {node_id} [label=<");
        out.push_str("        <TABLE BORDER=\"1\" CELLBORDER=\"0\" CELLSPACING=\"0\" CELLPADDING=\"4\">\n");
        let _ = writeln!(
            out,
            "            <TR><TD COLSPAN=\"3\" BGCOLOR=\"#2b4c7e\"><FONT COLOR=\"white\"><B>{title}</B></FONT></TD></TR>"
        );
        if table.columns.is_empty() {
            out.push_str("            <TR><TD COLSPAN=\"3\" ALIGN=\"LEFT\"><I>(aucune colonne)</I></TD></TR>\n");
        } else {
            for col in &table.columns {
                let badge = column_badge(col);
                let badge_html = if badge.is_empty() {
                    String::new()
                } else {
                    format!("<B>{badge}</B>")
                };
                let cname = escape_html(&col.name);
                let ctype = escape_html(&abbreviate_type(&col.data_type));
                let nn = if col.not_null { " NN" } else { "" };
                let _ = writeln!(
                    out,
                    "            <TR><TD ALIGN=\"LEFT\">{badge_html}</TD><TD ALIGN=\"LEFT\">{cname}</TD><TD ALIGN=\"LEFT\">{ctype}{nn}</TD></TR>"
                );
            }
        }
        out.push_str("        </TABLE>\n");
        out.push_str("    >];\n");
    }

    if !diagram.foreign_keys.is_empty() {
        out.push('\n');
        for fk in &diagram.foreign_keys {
            let parent = &diagram.tables[fk.to_table];
            let child = &diagram.tables[fk.from_table];
            let parent_id = dot_quote(&format!("{}.{}", parent.schema, parent.name));
            let child_id = dot_quote(&format!("{}.{}", child.schema, child.name));
            let label = dot_quote(&format!(
                "{} ({} -> {})",
                fk.name,
                fk.local_cols_label(),
                fk.ref_cols_label()
            ));
            let tail = dot_quote(fk.parent_cardinality());
            let head = dot_quote(fk.child_cardinality());
            let _ = writeln!(
                out,
                "    {parent_id} -> {child_id} [taillabel={tail}, headlabel={head}, label={label}];"
            );
        }
    }

    out.push_str("}\n");
    out
}

pub(super) fn dot_quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

pub(super) fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
