//! pgAgent : lecture des tâches, étapes, planifications et historique,
//! conversion des planifications en syntaxe cron et génération du SQL.
//!
//! Les tables sont celles du schéma `pgagent` (extension `pgagent`), dans la
//! base de maintenance du serveur, comme dans pgAdmin.

use anyhow::Result;

use crate::db::Db;

// ---------- Planification au format cron ----------

/// Tailles des tableaux booléens de `pga_schedule`.
const MINUTES: usize = 60;
const HOURS: usize = 24;
/// 31 jours + « dernier jour du mois » (indice 31).
const MONTHDAYS: usize = 32;
const MONTHS: usize = 12;
const WEEKDAYS: usize = 7;

/// Planification pgAgent sous forme de tableaux booléens (tout à `false` = « chaque »).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    pub minutes: Vec<bool>,
    pub hours: Vec<bool>,
    pub monthdays: Vec<bool>,
    pub months: Vec<bool>,
    pub weekdays: Vec<bool>,
}

impl Default for Cron {
    fn default() -> Self {
        Cron {
            minutes: vec![false; MINUTES],
            hours: vec![false; HOURS],
            monthdays: vec![false; MONTHDAYS],
            months: vec![false; MONTHS],
            weekdays: vec![false; WEEKDAYS],
        }
    }
}

/// Champ cron → tableau booléen. `offset` = première valeur (0 ou 1).
fn parse_field(
    text: &str,
    size: usize,
    offset: usize,
    what: &str,
    last_day: bool,
) -> Result<Vec<bool>, String> {
    let mut out = vec![false; size];
    let max = offset + if last_day { size - 2 } else { size - 1 };
    let num = |s: &str| -> Result<usize, String> {
        let v: usize = s.parse().map_err(|_| format!("{what} : « {s} » n'est pas un nombre"))?;
        // 7 = dimanche, comme dans cron.
        let v = if what == "jours de la semaine" && v == 7 { 0 } else { v };
        if v < offset || v > max {
            return Err(format!("{what} : {v} hors de {offset}..{max}"));
        }
        Ok(v)
    };
    if text.trim() == "*" {
        return Ok(out);
    }
    for item in text.split(',') {
        let item = item.trim();
        if item.is_empty() {
            return Err(format!("{what} : élément vide"));
        }
        if last_day && item.eq_ignore_ascii_case("L") {
            out[size - 1] = true;
            continue;
        }
        let (range, step) = match item.split_once('/') {
            Some((r, s)) => {
                let s: usize = s.parse().map_err(|_| format!("{what} : pas « {s} » invalide"))?;
                if s == 0 {
                    return Err(format!("{what} : pas nul"));
                }
                (r, s)
            }
            None => (item, 1),
        };
        let (a, b) = if range == "*" {
            (offset, max)
        } else if let Some((a, b)) = range.split_once('-') {
            let (a, b) = (num(a)?, num(b)?);
            if a > b {
                return Err(format!("{what} : intervalle {a}-{b} inversé"));
            }
            (a, b)
        } else {
            let a = num(range)?;
            (a, if step > 1 { max } else { a })
        };
        for v in (a..=b).step_by(step) {
            out[v - offset] = true;
        }
    }
    Ok(out)
}

/// Tableau booléen → champ cron (`*` si vide, intervalles compactés).
fn format_field(vals: &[bool], offset: usize, last_day: bool) -> String {
    let n = if last_day { vals.len() - 1 } else { vals.len() };
    // `*/k` : valeurs 0, k, 2k… exactement (k ≥ 2, au moins trois valeurs).
    if !(last_day && vals[n]) {
        let set: Vec<usize> = (0..n).filter(|&i| vals[i]).collect();
        if set.len() >= 3 && set[0] == 0 {
            let k = set[1];
            if k >= 2 && (0..n).all(|i| vals[i] == i.is_multiple_of(k)) {
                return format!("*/{k}");
            }
        }
    }
    let mut parts = Vec::new();
    let mut i = 0;
    while i < n {
        if vals[i] {
            let start = i;
            while i + 1 < n && vals[i + 1] {
                i += 1;
            }
            parts.push(if i > start + 1 {
                format!("{}-{}", start + offset, i + offset)
            } else if i == start + 1 {
                format!("{},{}", start + offset, i + offset)
            } else {
                (start + offset).to_string()
            });
        }
        i += 1;
    }
    if last_day && vals[vals.len() - 1] {
        parts.push("L".into());
    }
    if parts.is_empty() { "*".into() } else { parts.join(",") }
}

impl Cron {
    /// Lit « minutes heures jours mois jours-semaine » (`*`, listes, intervalles, `*/n`, `L`).
    pub fn parse(text: &str) -> Result<Cron, String> {
        let f: Vec<&str> = text.split_whitespace().collect();
        if f.len() != 5 {
            return Err(
                "5 champs attendus : minutes heures jours mois jours-semaine (ex. « 0 3 * * 1-5 »)"
                    .into(),
            );
        }
        Ok(Cron {
            minutes: parse_field(f[0], MINUTES, 0, "minutes", false)?,
            hours: parse_field(f[1], HOURS, 0, "heures", false)?,
            monthdays: parse_field(f[2], MONTHDAYS, 1, "jours du mois", true)?,
            months: parse_field(f[3], MONTHS, 1, "mois", false)?,
            weekdays: parse_field(f[4], WEEKDAYS, 0, "jours de la semaine", false)?,
        })
    }

    pub fn format(&self) -> String {
        format!(
            "{} {} {} {} {}",
            format_field(&self.minutes, 0, false),
            format_field(&self.hours, 0, false),
            format_field(&self.monthdays, 1, true),
            format_field(&self.months, 1, false),
            format_field(&self.weekdays, 0, false),
        )
    }

    /// Lit les tableaux texte renvoyés par PostgreSQL (`{f,t,…}`).
    pub fn from_pg(
        minutes: &str,
        hours: &str,
        monthdays: &str,
        months: &str,
        weekdays: &str,
    ) -> Cron {
        let arr = |s: &str, n: usize| {
            let mut v: Vec<bool> = s
                .trim_matches(|c| c == '{' || c == '}')
                .split(',')
                .map(|x| x.trim() == "t")
                .collect();
            v.resize(n, false);
            v
        };
        Cron {
            minutes: arr(minutes, MINUTES),
            hours: arr(hours, HOURS),
            monthdays: arr(monthdays, MONTHDAYS),
            months: arr(months, MONTHS),
            weekdays: arr(weekdays, WEEKDAYS),
        }
    }
}

/// Tableau booléen en SQL lisible : `array_fill(false, ARRAY[n])` si vide,
/// sinon `ARRAY(SELECT i IN (…) FROM generate_series(0, n-1) i)`.
fn pg_bool_array(v: &[bool]) -> String {
    let set: Vec<String> =
        v.iter().enumerate().filter(|(_, b)| **b).map(|(i, _)| i.to_string()).collect();
    if set.is_empty() {
        format!("array_fill(false, ARRAY[{}])", v.len())
    } else {
        format!("ARRAY(SELECT i IN ({}) FROM generate_series(0, {}) i)", set.join(","), v.len() - 1)
    }
}

// ---------- Données lues ----------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Job {
    pub id: i32,
    pub name: String,
    pub enabled: bool,
    pub class_id: i32,
    pub class: String,
    pub desc: String,
    pub host_agent: String,
    pub created: String,
    pub changed: String,
    pub next_run: Option<String>,
    pub last_run: Option<String>,
    /// Statut de la dernière exécution (`r`, `s`, `f`, `i`, `d`).
    pub last_status: Option<char>,
    /// Agent qui exécute la tâche en ce moment.
    pub running_on: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Step {
    pub id: i32,
    pub name: String,
    pub enabled: bool,
    /// `s` SQL, `b` batch.
    pub kind: char,
    pub code: String,
    pub connstr: String,
    pub dbname: String,
    /// `f` échec, `s` succès, `i` ignorer.
    pub on_error: char,
    pub desc: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schedule {
    pub id: i32,
    pub name: String,
    pub enabled: bool,
    pub start: String,
    pub end: Option<String>,
    pub cron: Cron,
    pub desc: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Run {
    pub id: i32,
    pub status: char,
    pub start: String,
    pub duration: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepRun {
    pub step: String,
    pub status: char,
    pub result: Option<String>,
    pub start: String,
    pub duration: Option<String>,
    pub output: String,
}

/// Démon pgAgent connecté au serveur.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Agent {
    pub pid: String,
    pub station: String,
    pub since: String,
}

#[derive(Debug, Clone, Default)]
pub struct Overview {
    pub jobs: Vec<Job>,
    pub agents: Vec<Agent>,
    pub classes: Vec<(i32, String)>,
}

#[derive(Debug, Clone, Default)]
pub struct JobDetail {
    pub steps: Vec<Step>,
    pub schedules: Vec<Schedule>,
    pub runs: Vec<Run>,
}

/// Libellé d'un statut d'exécution.
pub fn status_label(c: char) -> &'static str {
    match c {
        'r' => "en cours",
        's' => "succès",
        'f' => "échec",
        'i' => "erreur interne",
        'd' => "abandonnée",
        _ => "?",
    }
}

/// Libellé d'un statut d'étape (`i` = ignorée, pas « erreur interne »).
pub fn step_status_label(c: char) -> &'static str {
    match c {
        'i' => "ignorée",
        c => status_label(c),
    }
}

pub fn on_error_label(c: char) -> &'static str {
    match c {
        's' => "réussite",
        'i' => "ignorer",
        _ => "échec",
    }
}

type Row = Vec<Option<String>>;

fn txt(r: &Row, i: usize) -> String {
    r.get(i).cloned().flatten().unwrap_or_default()
}
fn opt(r: &Row, i: usize) -> Option<String> {
    r.get(i).cloned().flatten()
}
fn int(r: &Row, i: usize) -> i32 {
    txt(r, i).parse().unwrap_or(0)
}
fn boolean(r: &Row, i: usize) -> bool {
    txt(r, i) == "t"
}
fn ch(r: &Row, i: usize, default: char) -> char {
    txt(r, i).chars().next().unwrap_or(default)
}

/// Le schéma `pgagent` existe-t-il dans la base connectée ?
pub async fn installed(db: &Db) -> Result<bool> {
    Ok(db.scalar("SELECT to_regclass('pgagent.pga_job') IS NOT NULL").await?.as_deref()
        == Some("t"))
}

/// L'extension est-elle installable sur le serveur ?
pub async fn available(db: &Db) -> Result<bool> {
    Ok(db
        .scalar("SELECT count(*) FROM pg_catalog.pg_available_extensions WHERE name = 'pgagent'")
        .await?
        .as_deref()
        == Some("1"))
}

const FMT: &str = "YYYY-MM-DD HH24:MI:SS";

pub async fn fetch_overview(db: &Db) -> Result<Overview> {
    let jobs = db
        .run(&format!(
            "SELECT j.jobid, j.jobname, j.jobenabled, j.jobjclid, coalesce(jc.jclname, ''), j.jobdesc, j.jobhostagent, \
                    to_char(j.jobcreated, '{FMT}'), to_char(j.jobchanged, '{FMT}'), \
                    to_char(j.jobnextrun, '{FMT}'), to_char(j.joblastrun, '{FMT}'), sub.jlgstatus, ag.jagstation \
             FROM pgagent.pga_job j \
             LEFT JOIN pgagent.pga_jobagent ag ON ag.jagpid = j.jobagentid \
             LEFT JOIN (SELECT DISTINCT ON (jlgjobid) jlgstatus, jlgjobid FROM pgagent.pga_joblog \
                        ORDER BY jlgjobid, jlgid DESC) sub ON sub.jlgjobid = j.jobid \
             LEFT JOIN pgagent.pga_jobclass jc ON jc.jclid = j.jobjclid \
             ORDER BY j.jobname, j.jobid"
        ))
        .await?
        .rows
        .iter()
        .map(|r| Job {
            id: int(r, 0),
            name: txt(r, 1),
            enabled: boolean(r, 2),
            class_id: int(r, 3),
            class: txt(r, 4),
            desc: txt(r, 5),
            host_agent: txt(r, 6),
            created: txt(r, 7),
            changed: txt(r, 8),
            next_run: opt(r, 9),
            last_run: opt(r, 10),
            last_status: opt(r, 11).and_then(|s| s.chars().next()),
            running_on: opt(r, 12),
        })
        .collect();
    let agents = db
        .run(&format!(
            "SELECT jagpid, jagstation, to_char(jaglogintime, '{FMT}') FROM pgagent.pga_jobagent ORDER BY jagstation"
        ))
        .await?
        .rows
        .iter()
        .map(|r| Agent { pid: txt(r, 0), station: txt(r, 1), since: txt(r, 2) })
        .collect();
    let classes = db
        .run("SELECT jclid, jclname FROM pgagent.pga_jobclass ORDER BY jclname")
        .await?
        .rows
        .iter()
        .map(|r| (int(r, 0), txt(r, 1)))
        .collect();
    Ok(Overview { jobs, agents, classes })
}

/// Nombre maximal d'exécutions lues dans l'historique.
pub const RUNS_LIMIT: usize = 200;

pub async fn fetch_detail(db: &Db, job: i32) -> Result<JobDetail> {
    let steps = db
        .run(&format!(
            "SELECT jstid, jstname, jstenabled, jstkind, jstcode, jstconnstr, jstdbname, jstonerror, jstdesc \
             FROM pgagent.pga_jobstep WHERE jstjobid = {job} ORDER BY jstname, jstid"
        ))
        .await?
        .rows
        .iter()
        .map(|r| Step {
            id: int(r, 0),
            name: txt(r, 1),
            enabled: boolean(r, 2),
            kind: ch(r, 3, 's'),
            code: txt(r, 4),
            connstr: txt(r, 5),
            dbname: txt(r, 6),
            on_error: ch(r, 7, 'f'),
            desc: txt(r, 8),
        })
        .collect();
    let schedules = db
        .run(&format!(
            "SELECT jscid, jscname, jscenabled, to_char(jscstart, '{FMT}'), to_char(jscend, '{FMT}'), \
                    jscminutes, jschours, jscmonthdays, jscmonths, jscweekdays, jscdesc \
             FROM pgagent.pga_schedule WHERE jscjobid = {job} ORDER BY jscname, jscid"
        ))
        .await?
        .rows
        .iter()
        .map(|r| Schedule {
            id: int(r, 0),
            name: txt(r, 1),
            enabled: boolean(r, 2),
            start: txt(r, 3),
            end: opt(r, 4),
            cron: Cron::from_pg(&txt(r, 5), &txt(r, 6), &txt(r, 7), &txt(r, 8), &txt(r, 9)),
            desc: txt(r, 10),
        })
        .collect();
    let runs = db
        .run(&format!(
            "SELECT jlgid, jlgstatus, to_char(jlgstart, '{FMT}'), date_trunc('second', jlgduration + interval '0.5 second')::text \
             FROM pgagent.pga_joblog WHERE jlgjobid = {job} ORDER BY jlgid DESC LIMIT {RUNS_LIMIT}"
        ))
        .await?
        .rows
        .iter()
        .map(|r| Run { id: int(r, 0), status: ch(r, 1, '?'), start: txt(r, 2), duration: opt(r, 3) })
        .collect();
    Ok(JobDetail { steps, schedules, runs })
}

/// Étapes d'une exécution, avec leur sortie.
pub async fn fetch_step_runs(db: &Db, run: i32) -> Result<Vec<StepRun>> {
    Ok(db
        .run(&format!(
            "SELECT coalesce(s.jstname, '#' || l.jsljstid), l.jslstatus, l.jslresult::text, \
                    to_char(l.jslstart, '{FMT}'), date_trunc('second', l.jslduration + interval '0.5 second')::text, \
                    coalesce(l.jsloutput, '') \
             FROM pgagent.pga_jobsteplog l LEFT JOIN pgagent.pga_jobstep s ON s.jstid = l.jsljstid \
             WHERE l.jsljlgid = {run} ORDER BY l.jslid"
        ))
        .await?
        .rows
        .iter()
        .map(|r| StepRun {
            step: txt(r, 0),
            status: ch(r, 1, '?'),
            result: opt(r, 2),
            start: txt(r, 3),
            duration: opt(r, 4),
            output: txt(r, 5),
        })
        .collect())
}

// ---------- Génération du SQL ----------

pub fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn bool_sql(b: bool) -> &'static str {
    if b { "true" } else { "false" }
}

/// Horodatage saisi : vide = `NULL` (ou `now()` pour un début), sinon littéral.
fn ts_sql(s: &str, empty: &str) -> String {
    if s.trim().is_empty() { empty.to_string() } else { format!("{}::timestamptz", lit(s.trim())) }
}

/// Valeurs saisies pour une tâche.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobDraft {
    pub name: String,
    pub enabled: bool,
    pub class_id: i32,
    pub host_agent: String,
    pub desc: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepDraft {
    pub name: String,
    pub enabled: bool,
    pub kind: char,
    pub dbname: String,
    pub connstr: String,
    pub on_error: char,
    pub code: String,
    pub desc: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduleDraft {
    pub name: String,
    pub enabled: bool,
    pub start: String,
    pub end: String,
    pub cron: Cron,
    pub desc: String,
}

impl JobDraft {
    pub fn from_job(j: &Job) -> Self {
        JobDraft {
            name: j.name.clone(),
            enabled: j.enabled,
            class_id: j.class_id,
            host_agent: j.host_agent.clone(),
            desc: j.desc.clone(),
        }
    }
}

impl StepDraft {
    pub fn from_step(s: &Step) -> Self {
        StepDraft {
            name: s.name.clone(),
            enabled: s.enabled,
            kind: s.kind,
            dbname: s.dbname.clone(),
            connstr: s.connstr.clone(),
            on_error: s.on_error,
            code: s.code.clone(),
            desc: s.desc.clone(),
        }
    }
}

impl ScheduleDraft {
    pub fn from_schedule(s: &Schedule) -> Self {
        ScheduleDraft {
            name: s.name.clone(),
            enabled: s.enabled,
            start: s.start.clone(),
            end: s.end.clone().unwrap_or_default(),
            cron: s.cron.clone(),
            desc: s.desc.clone(),
        }
    }
}

/// Vérifie les champs obligatoires.
pub fn check_step(s: &StepDraft) -> Result<(), String> {
    if s.name.trim().is_empty() {
        return Err("L'étape doit avoir un nom.".into());
    }
    if s.code.trim().is_empty() {
        return Err("L'étape doit avoir un code.".into());
    }
    if s.kind == 's' && s.dbname.trim().is_empty() && s.connstr.trim().is_empty() {
        return Err("Étape SQL : indiquer une base ou une chaîne de connexion.".into());
    }
    if s.kind == 'b' && !(s.dbname.trim().is_empty() && s.connstr.trim().is_empty()) {
        return Err("Étape batch : ni base ni chaîne de connexion.".into());
    }
    Ok(())
}

fn step_values(job: &str, s: &StepDraft) -> String {
    format!(
        "{job}, {}, {}, {}, {}, {}, {}, {}, {}",
        lit(s.name.trim()),
        lit(&s.desc),
        bool_sql(s.enabled),
        lit(&s.kind.to_string()),
        lit(&s.code),
        lit(if s.kind == 'b' { "" } else { s.connstr.trim() }),
        lit(if s.kind == 'b' || !s.connstr.trim().is_empty() { "" } else { s.dbname.trim() }),
        lit(&s.on_error.to_string()),
    )
}

const STEP_COLS: &str =
    "jstjobid, jstname, jstdesc, jstenabled, jstkind, jstcode, jstconnstr, jstdbname, jstonerror";
const SCHED_COLS: &str = "jscjobid, jscname, jscdesc, jscenabled, jscstart, jscend, jscminutes, jschours, jscweekdays, jscmonthdays, jscmonths";

fn schedule_values(job: &str, s: &ScheduleDraft) -> String {
    format!(
        "{job}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}",
        lit(s.name.trim()),
        lit(&s.desc),
        bool_sql(s.enabled),
        ts_sql(&s.start, "now()"),
        ts_sql(&s.end, "NULL"),
        pg_bool_array(&s.cron.minutes),
        pg_bool_array(&s.cron.hours),
        pg_bool_array(&s.cron.weekdays),
        pg_bool_array(&s.cron.monthdays),
        pg_bool_array(&s.cron.months),
    )
}

/// Nouvelle tâche, avec une première étape et une planification facultatives.
/// Une seule instruction (CTE) : tout est créé ou rien ; renvoie `jobid`.
pub fn create_job_sql(
    j: &JobDraft,
    step: Option<&StepDraft>,
    sched: Option<&ScheduleDraft>,
) -> String {
    let mut sql = format!(
        "WITH j AS (\n  INSERT INTO pgagent.pga_job (jobjclid, jobname, jobdesc, jobhostagent, jobenabled)\n  \
         VALUES ({}, {}, {}, {}, {})\n  RETURNING jobid\n)",
        j.class_id,
        lit(j.name.trim()),
        lit(&j.desc),
        lit(j.host_agent.trim()),
        bool_sql(j.enabled),
    );
    if let Some(s) = step {
        sql.push_str(&format!(
            ",\ns AS (\n  INSERT INTO pgagent.pga_jobstep ({STEP_COLS})\n  SELECT {} FROM j\n)",
            step_values("jobid", s)
        ));
    }
    if let Some(s) = sched {
        sql.push_str(&format!(
            ",\nsc AS (\n  INSERT INTO pgagent.pga_schedule ({SCHED_COLS})\n  SELECT {} FROM j\n)",
            schedule_values("jobid", s)
        ));
    }
    sql.push_str("\nSELECT jobid FROM j;");
    sql
}

/// `UPDATE` des seuls champs modifiés, ou `None` sans changement.
pub fn update_job_sql(id: i32, old: &JobDraft, new: &JobDraft) -> Option<String> {
    let mut set = Vec::new();
    if old.name.trim() != new.name.trim() {
        set.push(format!("jobname = {}", lit(new.name.trim())));
    }
    if old.enabled != new.enabled {
        set.push(format!("jobenabled = {}", bool_sql(new.enabled)));
    }
    if old.class_id != new.class_id {
        set.push(format!("jobjclid = {}", new.class_id));
    }
    if old.host_agent.trim() != new.host_agent.trim() {
        set.push(format!("jobhostagent = {}", lit(new.host_agent.trim())));
    }
    if old.desc != new.desc {
        set.push(format!("jobdesc = {}", lit(&new.desc)));
    }
    (!set.is_empty()).then(|| {
        format!(
            "UPDATE pgagent.pga_job SET {}, jobchanged = now()\nWHERE jobid = {id};",
            set.join(", ")
        )
    })
}

pub fn create_step_sql(job: i32, s: &StepDraft) -> String {
    format!(
        "INSERT INTO pgagent.pga_jobstep ({STEP_COLS})\nVALUES ({});",
        step_values(&job.to_string(), s)
    )
}

pub fn update_step_sql(id: i32, old: &StepDraft, new: &StepDraft) -> Option<String> {
    let mut set = Vec::new();
    let mut push = |changed: bool, s: String| {
        if changed {
            set.push(s)
        }
    };
    push(old.name.trim() != new.name.trim(), format!("jstname = {}", lit(new.name.trim())));
    push(old.enabled != new.enabled, format!("jstenabled = {}", bool_sql(new.enabled)));
    push(old.kind != new.kind, format!("jstkind = {}", lit(&new.kind.to_string())));
    let (oc, nc) = (old.connstr.trim(), if new.kind == 'b' { "" } else { new.connstr.trim() });
    push(oc != nc, format!("jstconnstr = {}", lit(nc)));
    let nd = if new.kind == 'b' || !nc.is_empty() { "" } else { new.dbname.trim() };
    push(old.dbname.trim() != nd, format!("jstdbname = {}", lit(nd)));
    push(old.on_error != new.on_error, format!("jstonerror = {}", lit(&new.on_error.to_string())));
    push(old.code != new.code, format!("jstcode = {}", lit(&new.code)));
    push(old.desc != new.desc, format!("jstdesc = {}", lit(&new.desc)));
    (!set.is_empty())
        .then(|| format!("UPDATE pgagent.pga_jobstep SET {}\nWHERE jstid = {id};", set.join(", ")))
}

pub fn create_schedule_sql(job: i32, s: &ScheduleDraft) -> String {
    format!(
        "INSERT INTO pgagent.pga_schedule ({SCHED_COLS})\nVALUES ({});",
        schedule_values(&job.to_string(), s)
    )
}

pub fn update_schedule_sql(id: i32, old: &ScheduleDraft, new: &ScheduleDraft) -> Option<String> {
    let mut set = Vec::new();
    if old.name.trim() != new.name.trim() {
        set.push(format!("jscname = {}", lit(new.name.trim())));
    }
    if old.enabled != new.enabled {
        set.push(format!("jscenabled = {}", bool_sql(new.enabled)));
    }
    if old.start.trim() != new.start.trim() {
        set.push(format!("jscstart = {}", ts_sql(&new.start, "now()")));
    }
    if old.end.trim() != new.end.trim() {
        set.push(format!("jscend = {}", ts_sql(&new.end, "NULL")));
    }
    let arrays = [
        ("jscminutes", &old.cron.minutes, &new.cron.minutes),
        ("jschours", &old.cron.hours, &new.cron.hours),
        ("jscweekdays", &old.cron.weekdays, &new.cron.weekdays),
        ("jscmonthdays", &old.cron.monthdays, &new.cron.monthdays),
        ("jscmonths", &old.cron.months, &new.cron.months),
    ];
    for (col, o, n) in arrays {
        if o != n {
            set.push(format!("{col} = {}", pg_bool_array(n)));
        }
    }
    if old.desc != new.desc {
        set.push(format!("jscdesc = {}", lit(&new.desc)));
    }
    (!set.is_empty())
        .then(|| format!("UPDATE pgagent.pga_schedule SET {}\nWHERE jscid = {id};", set.join(", ")))
}

pub fn run_now_sql(job: i32) -> String {
    format!("UPDATE pgagent.pga_job SET jobnextrun = now() WHERE jobid = {job};")
}

pub fn delete_job_sql(job: i32) -> String {
    format!("DELETE FROM pgagent.pga_job WHERE jobid = {job};")
}
pub fn delete_step_sql(id: i32) -> String {
    format!("DELETE FROM pgagent.pga_jobstep WHERE jstid = {id};")
}
pub fn delete_schedule_sql(id: i32) -> String {
    format!("DELETE FROM pgagent.pga_schedule WHERE jscid = {id};")
}

pub fn toggle_job_sql(job: i32, enabled: bool) -> String {
    format!(
        "UPDATE pgagent.pga_job SET jobenabled = {}, jobchanged = now() WHERE jobid = {job};",
        bool_sql(enabled)
    )
}
pub fn toggle_step_sql(id: i32, enabled: bool) -> String {
    format!("UPDATE pgagent.pga_jobstep SET jstenabled = {} WHERE jstid = {id};", bool_sql(enabled))
}
pub fn toggle_schedule_sql(id: i32, enabled: bool) -> String {
    format!(
        "UPDATE pgagent.pga_schedule SET jscenabled = {} WHERE jscid = {id};",
        bool_sql(enabled)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_aller_retour() {
        for s in
            ["* * * * *", "0 3 * * 1-5", "0,30 8-18 1,15 * *", "5 0 L 1,7 0", "0-2,10 * 1-3,L 12 6"]
        {
            assert_eq!(Cron::parse(s).unwrap().format(), s, "{s}");
        }
        assert_eq!(Cron::parse("*/15 */6 * * 7").unwrap().format(), "*/15 */6 * * 0");
        assert_eq!(Cron::parse("10/20 * * * *").unwrap().format(), "10,30,50 * * * *");
    }

    #[test]
    fn cron_erreurs() {
        assert!(Cron::parse("0 3 * *").is_err());
        assert!(Cron::parse("60 * * * *").is_err());
        assert!(Cron::parse("* 24 * * *").is_err());
        assert!(Cron::parse("* * 0 * *").is_err());
        assert!(Cron::parse("* * 32 * *").is_err());
        assert!(Cron::parse("* * * 13 *").is_err());
        assert!(Cron::parse("5-2 * * * *").is_err());
        assert!(Cron::parse("*/0 * * * *").is_err());
        assert!(Cron::parse("a * * * *").is_err());
    }

    #[test]
    fn cron_depuis_pg() {
        let mut h = vec!["f"; 24];
        h[3] = "t";
        let c =
            Cron::from_pg("{f}", &format!("{{{}}}", h.join(",")), "{}", "{}", "{t,f,f,f,f,f,f}");
        assert_eq!(c.format(), "* 3 * * 0");
        assert_eq!(c.minutes.len(), 60);
    }

    fn step() -> StepDraft {
        StepDraft {
            name: "purge".into(),
            enabled: true,
            kind: 's',
            dbname: "demo".into(),
            connstr: String::new(),
            on_error: 'f',
            code: "DELETE FROM t WHERE d < now() - interval '1 day'".into(),
            desc: String::new(),
        }
    }

    #[test]
    fn creation_tache_complete() {
        let j = JobDraft {
            name: "Nuit".into(),
            enabled: true,
            class_id: 5,
            host_agent: String::new(),
            desc: "d'été".into(),
        };
        let sc = ScheduleDraft {
            name: "3h".into(),
            enabled: true,
            start: String::new(),
            end: String::new(),
            cron: Cron::parse("0 3 * * *").unwrap(),
            desc: String::new(),
        };
        let sql = create_job_sql(&j, Some(&step()), Some(&sc));
        assert!(sql.starts_with("WITH j AS ("));
        assert!(sql.contains("VALUES (5, 'Nuit', 'd''été', '', true)"));
        assert!(sql.contains("SELECT jobid, 'purge', '', true, 's', 'DELETE FROM t WHERE d < now() - interval ''1 day''', '', 'demo', 'f' FROM j"));
        assert!(sql.contains("now(), NULL, ARRAY(SELECT i IN (0) FROM generate_series(0, 59) i), ARRAY(SELECT i IN (3) FROM generate_series(0, 23) i), array_fill(false, ARRAY[7])"), "{sql}");
        assert!(sql.ends_with("SELECT jobid FROM j;"));
        assert!(!create_job_sql(&j, None, None).contains("pga_jobstep"));
    }

    #[test]
    fn mises_a_jour_par_difference() {
        let j = JobDraft { name: "a".into(), enabled: true, class_id: 1, ..Default::default() };
        assert_eq!(update_job_sql(1, &j, &j), None);
        let mut k = j.clone();
        k.enabled = false;
        k.name = "b".into();
        assert_eq!(
            update_job_sql(7, &j, &k).unwrap(),
            "UPDATE pgagent.pga_job SET jobname = 'b', jobenabled = false, jobchanged = now()\nWHERE jobid = 7;"
        );
        let s = step();
        let mut b = s.clone();
        b.kind = 'b';
        let sql = update_step_sql(3, &s, &b).unwrap();
        assert!(sql.contains("jstkind = 'b'") && sql.contains("jstdbname = ''"), "{sql}");
        assert!(!sql.contains("jstconnstr"), "{sql}");
        let sc = ScheduleDraft { cron: Cron::parse("0 3 * * *").unwrap(), ..Default::default() };
        let mut sc2 = sc.clone();
        sc2.cron = Cron::parse("0 4 * * *").unwrap();
        let sql = update_schedule_sql(2, &sc, &sc2).unwrap();
        assert!(sql.starts_with("UPDATE pgagent.pga_schedule SET jschours = ARRAY(SELECT i IN (4) FROM generate_series(0, 23) i)"), "{sql}");
        assert!(!sql.contains("jscminutes"));
    }

    #[test]
    fn verifications_etape() {
        assert!(check_step(&step()).is_ok());
        let mut s = step();
        s.dbname.clear();
        assert!(check_step(&s).is_err());
        s.kind = 'b';
        assert!(check_step(&s).is_ok());
        s.dbname = "x".into();
        assert!(check_step(&s).is_err());
    }

    #[test]
    fn cron_pas_reaffiche() {
        for c in ["*/15 8-18 * * 1-5", "*/5 */2 * * *", "0,30 3 * * *"] {
            assert_eq!(Cron::parse(c).unwrap().format(), c);
        }
    }
}
