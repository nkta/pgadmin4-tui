//! Diff unifié texte (LCS pur Rust).

// ---------- Diff unifié texte (algorithme LCS pur Rust) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DiffOp<'a> {
    Context(&'a str),
    Remove(&'a str),
    Add(&'a str),
}

/// Calcule un diff unifié texte entre `old_text` (`---`) et `new_text` (`+++`) avec `context`
/// lignes de contexte autour de chaque bloc modifié.
pub fn unified_diff(
    old_label: &str,
    new_label: &str,
    old_text: &str,
    new_text: &str,
    context: usize,
) -> String {
    let a: Vec<&str> = old_text.lines().collect();
    let b: Vec<&str> = new_text.lines().collect();
    let ops = compute_line_diff(&a, &b);

    let mut out = String::new();
    out.push_str(&format!("--- {old_label}\n"));
    out.push_str(&format!("+++ {new_label}\n"));

    if ops.iter().all(|op| matches!(op, DiffOp::Context(_))) {
        out.push_str("-- (Aucune différence textuelle)\n");
        return out;
    }

    // Identifie les plages d'opérations contenant au moins une modification + contexte.
    let change_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, DiffOp::Context(_))).then_some(idx))
        .collect();

    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(context);
        let end = (idx + context + 1).min(ops.len());
        if let Some(last) = hunks.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
            continue;
        }
        hunks.push((start, end));
    }

    for (start, end) in hunks {
        let old_start = ops[..start]
            .iter()
            .filter(|op| matches!(op, DiffOp::Context(_) | DiffOp::Remove(_)))
            .count()
            + 1;
        let new_start = ops[..start]
            .iter()
            .filter(|op| matches!(op, DiffOp::Context(_) | DiffOp::Add(_)))
            .count()
            + 1;
        let old_count = ops[start..end]
            .iter()
            .filter(|op| matches!(op, DiffOp::Context(_) | DiffOp::Remove(_)))
            .count();
        let new_count = ops[start..end]
            .iter()
            .filter(|op| matches!(op, DiffOp::Context(_) | DiffOp::Add(_)))
            .count();
        out.push_str(&format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"));
        for op in &ops[start..end] {
            match op {
                DiffOp::Context(line) => {
                    out.push(' ');
                    out.push_str(line);
                    out.push('\n');
                }
                DiffOp::Remove(line) => {
                    out.push('-');
                    out.push_str(line);
                    out.push('\n');
                }
                DiffOp::Add(line) => {
                    out.push('+');
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
    }
    out
}

pub(super) fn compute_line_diff<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<DiffOp<'a>> {
    // Préfixe et suffixe communs pour réduire la matrice LCS sur les gros DDL.
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix + prefix < a.len()
        && suffix + prefix < b.len()
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];

    let mut ops = Vec::with_capacity(a.len() + b.len());
    for line in &a[..prefix] {
        ops.push(DiffOp::Context(line));
    }

    let n = a_mid.len();
    let m = b_mid.len();
    // Garde-fou mémoire sur des DDL gigantesques (> 2000 lignes modifiées) : fallback simple.
    if n.saturating_mul(m) > 4_000_000 {
        for line in a_mid {
            ops.push(DiffOp::Remove(line));
        }
        for line in b_mid {
            ops.push(DiffOp::Add(line));
        }
    } else {
        let mut dp = vec![vec![0u32; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i][j] = if a_mid[i] == b_mid[j] {
                    dp[i + 1][j + 1] + 1
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if a_mid[i] == b_mid[j] {
                ops.push(DiffOp::Context(a_mid[i]));
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                ops.push(DiffOp::Remove(a_mid[i]));
                i += 1;
            } else {
                ops.push(DiffOp::Add(b_mid[j]));
                j += 1;
            }
        }
        while i < n {
            ops.push(DiffOp::Remove(a_mid[i]));
            i += 1;
        }
        while j < m {
            ops.push(DiffOp::Add(b_mid[j]));
            j += 1;
        }
    }

    for line in &a[a.len() - suffix..] {
        ops.push(DiffOp::Context(line));
    }
    ops
}
