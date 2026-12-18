//! Écran pgAgent (touche `J` dans l'arbre) : tâches, étapes, planifications,
//! historique ; création, modification, suppression, activation, lancement immédiat.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use ratatui_textarea::TextArea;

use crate::config::Server;
use crate::db::Db;
use crate::forms::TextInput;
use crate::pgagent::{
    self as pga, Cron, Job, JobDetail, JobDraft, Overview, Run, Schedule, ScheduleDraft, Step,
    StepDraft, StepRun,
};

/// Rafraîchissement automatique de la liste et du détail.
const AUTO_REFRESH: Duration = Duration::from_secs(5);

enum Event {
    Connected(Result<(Arc<Db>, bool, bool), String>),
    Overview(Result<Overview, String>),
    Detail(i32, Result<JobDetail, String>),
    StepRuns(Run, Result<Vec<StepRun>, String>),
    /// Résultat d'une écriture : message de réussite et tâche à sélectionner.
    Executed(Result<(String, Option<i32>), String>),
    Installed(Result<(), String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Steps,
    Schedules,
    History,
    Props,
}

impl Tab {
    const ALL: [Tab; 4] = [Tab::Steps, Tab::Schedules, Tab::History, Tab::Props];
    fn title(self) -> &'static str {
        match self {
            Tab::Steps => "Étapes",
            Tab::Schedules => "Planifications",
            Tab::History => "Historique",
            Tab::Props => "Propriétés",
        }
    }
}

enum Phase {
    Connecting,
    /// Extension absente : `true` si elle est installable.
    Missing(bool),
    Ready,
    Failed,
}

// ---------- Formulaire ----------

enum FieldKind {
    Text(TextInput, &'static str),
    Bool(bool),
    Choice(Vec<(String, String)>, usize),
    Code(Box<TextArea<'static>>),
    /// Intertitre non sélectionnable.
    Section,
}

struct Field {
    key: &'static str,
    label: &'static str,
    kind: FieldKind,
}

impl Field {
    fn text(
        key: &'static str,
        label: &'static str,
        value: &str,
        placeholder: &'static str,
    ) -> Self {
        Field { key, label, kind: FieldKind::Text(TextInput::new(value), placeholder) }
    }
    fn boolean(key: &'static str, label: &'static str, v: bool) -> Self {
        Field { key, label, kind: FieldKind::Bool(v) }
    }
    fn choice(
        key: &'static str,
        label: &'static str,
        opts: Vec<(String, String)>,
        current: &str,
    ) -> Self {
        let idx = opts.iter().position(|(k, _)| k == current).unwrap_or(0);
        Field { key, label, kind: FieldKind::Choice(opts, idx) }
    }
    fn code(key: &'static str, label: &'static str, value: &str) -> Self {
        let mut ta = TextArea::from(value.split('\n').map(str::to_string).collect::<Vec<_>>());
        ta.set_cursor_line_style(Style::default());
        Field { key, label, kind: FieldKind::Code(Box::new(ta)) }
    }
    fn section(label: &'static str) -> Self {
        Field { key: "", label, kind: FieldKind::Section }
    }
    fn selectable(&self) -> bool {
        !matches!(self.kind, FieldKind::Section)
    }
}

enum Target {
    NewJob,
    EditJob(Job),
    NewStep(i32),
    EditStep(Step),
    NewSchedule(i32),
    EditSchedule(Schedule),
}

struct Form {
    target: Target,
    fields: Vec<Field>,
    sel: usize,
}

fn kinds() -> Vec<(String, String)> {
    vec![("s".into(), "SQL".into()), ("b".into(), "Batch (commande système)".into())]
}
fn on_errors() -> Vec<(String, String)> {
    vec![
        ("f".into(), "échec de la tâche".into()),
        ("s".into(), "considérer comme réussie".into()),
        ("i".into(), "ignorer".into()),
    ]
}

fn step_fields(s: &StepDraft, prefix_name: &'static str) -> Vec<Field> {
    vec![
        Field::text("step_name", prefix_name, &s.name, ""),
        Field::boolean("step_enabled", "Activée", s.enabled),
        Field::choice("step_kind", "Type", kinds(), &s.kind.to_string()),
        Field::text("step_db", "Base", &s.dbname, "(SQL : base locale)"),
        Field::text(
            "step_connstr",
            "Connexion distante",
            &s.connstr,
            "(sinon : host=… dbname=… user=…)",
        ),
        Field::choice("step_onerror", "En cas d'erreur", on_errors(), &s.on_error.to_string()),
        Field::text("step_desc", "Description", &s.desc, ""),
        Field::code("step_code", "Code", &s.code),
    ]
}

fn schedule_fields(s: &ScheduleDraft, cron: &str, name_label: &'static str) -> Vec<Field> {
    vec![
        Field::text("sc_name", name_label, &s.name, ""),
        Field::boolean("sc_enabled", "Activée", s.enabled),
        Field::text("sc_cron", "Cron", cron, "min heure jour mois jour-sem. (ex. 0 3 * * 1-5)"),
        Field::text("sc_start", "Début", &s.start, "maintenant"),
        Field::text("sc_end", "Fin", &s.end, "jamais"),
        Field::text("sc_desc", "Description", &s.desc, ""),
    ]
}

impl Form {
    fn new(target: Target, classes: &[(i32, String)], default_db: &str) -> Self {
        let classes: Vec<(String, String)> =
            classes.iter().map(|(id, n)| (id.to_string(), n.clone())).collect();
        let misc = classes
            .iter()
            .find(|(_, n)| n == "Miscellaneous")
            .map(|(k, _)| k.clone())
            .unwrap_or_default();
        let new_step = StepDraft {
            enabled: true,
            kind: 's',
            dbname: default_db.into(),
            on_error: 'f',
            ..Default::default()
        };
        let new_sched = ScheduleDraft { enabled: true, ..Default::default() };
        let job_fields = |j: &JobDraft| {
            vec![
                Field::text("job_name", "Nom", &j.name, ""),
                Field::boolean("job_enabled", "Activée", j.enabled),
                Field::choice("job_class", "Classe", classes.clone(), &j.class_id.to_string()),
                Field::text("job_host", "Agent hôte", &j.host_agent, "(tous les agents)"),
                Field::text("job_desc", "Description", &j.desc, ""),
            ]
        };
        let fields = match &target {
            Target::NewJob => {
                let j = JobDraft {
                    enabled: true,
                    class_id: misc.parse().unwrap_or(0),
                    ..Default::default()
                };
                let mut f = job_fields(&j);
                f.push(Field::section("Première étape (facultative : code vide = aucune)"));
                let mut s = step_fields(&new_step, "Nom de l'étape");
                f.append(&mut s);
                f.push(Field::section("Planification (facultative : cron vide = aucune)"));
                f.append(&mut schedule_fields(&new_sched, "", "Nom de la planif."));
                f
            }
            Target::EditJob(j) => job_fields(&JobDraft::from_job(j)),
            Target::NewStep(_) => step_fields(&new_step, "Nom"),
            Target::EditStep(s) => step_fields(&StepDraft::from_step(s), "Nom"),
            Target::NewSchedule(_) => schedule_fields(&new_sched, "0 3 * * *", "Nom"),
            Target::EditSchedule(s) => {
                schedule_fields(&ScheduleDraft::from_schedule(s), &s.cron.format(), "Nom")
            }
        };
        Form { target, fields, sel: 0 }
    }

    fn title(&self) -> String {
        match &self.target {
            Target::NewJob => "Nouvelle tâche pgAgent".into(),
            Target::EditJob(j) => format!("Modifier la tâche « {} »", j.name),
            Target::NewStep(_) => "Nouvelle étape".into(),
            Target::EditStep(s) => format!("Modifier l'étape « {} »", s.name),
            Target::NewSchedule(_) => "Nouvelle planification".into(),
            Target::EditSchedule(s) => format!("Modifier la planification « {} »", s.name),
        }
    }

    fn field(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.key == key)
    }
    fn text(&self, key: &str) -> String {
        match self.field(key).map(|f| &f.kind) {
            Some(FieldKind::Text(t, _)) => t.value(),
            Some(FieldKind::Code(ta)) => ta.lines().join("\n"),
            _ => String::new(),
        }
    }
    fn boolean(&self, key: &str) -> bool {
        matches!(self.field(key).map(|f| &f.kind), Some(FieldKind::Bool(true)))
    }
    fn choice(&self, key: &str) -> String {
        match self.field(key).map(|f| &f.kind) {
            Some(FieldKind::Choice(o, i)) => o.get(*i).map(|(k, _)| k.clone()).unwrap_or_default(),
            _ => String::new(),
        }
    }
    fn chr(&self, key: &str, default: char) -> char {
        self.choice(key).chars().next().unwrap_or(default)
    }

    fn job_draft(&self) -> JobDraft {
        JobDraft {
            name: self.text("job_name"),
            enabled: self.boolean("job_enabled"),
            class_id: self.choice("job_class").parse().unwrap_or(0),
            host_agent: self.text("job_host"),
            desc: self.text("job_desc"),
        }
    }
    fn step_draft(&self) -> StepDraft {
        StepDraft {
            name: self.text("step_name"),
            enabled: self.boolean("step_enabled"),
            kind: self.chr("step_kind", 's'),
            dbname: self.text("step_db"),
            connstr: self.text("step_connstr"),
            on_error: self.chr("step_onerror", 'f'),
            code: self.text("step_code"),
            desc: self.text("step_desc"),
        }
    }
    fn schedule_draft(&self) -> Result<ScheduleDraft, String> {
        Ok(ScheduleDraft {
            name: self.text("sc_name"),
            enabled: self.boolean("sc_enabled"),
            start: self.text("sc_start"),
            end: self.text("sc_end"),
            cron: Cron::parse(&self.text("sc_cron"))?,
            desc: self.text("sc_desc"),
        })
    }

    /// SQL à exécuter (`None` = aucun changement) ou erreur de saisie.
    fn build(&self) -> Result<Option<String>, String> {
        let need_name = |n: &str, what: &str| {
            if n.trim().is_empty() { Err(format!("{what} doit avoir un nom.")) } else { Ok(()) }
        };
        match &self.target {
            Target::NewJob => {
                let j = self.job_draft();
                need_name(&j.name, "La tâche")?;
                let mut s = self.step_draft();
                let step = if s.code.trim().is_empty() {
                    None
                } else {
                    if s.name.trim().is_empty() {
                        s.name = "étape 1".into();
                    }
                    pga::check_step(&s)?;
                    Some(s)
                };
                let sched = if self.text("sc_cron").trim().is_empty() {
                    None
                } else {
                    let mut sc = self.schedule_draft()?;
                    if sc.name.trim().is_empty() {
                        sc.name = "planification".into();
                    }
                    Some(sc)
                };
                Ok(Some(pga::create_job_sql(&j, step.as_ref(), sched.as_ref())))
            }
            Target::EditJob(old) => {
                let j = self.job_draft();
                need_name(&j.name, "La tâche")?;
                Ok(pga::update_job_sql(old.id, &JobDraft::from_job(old), &j))
            }
            Target::NewStep(job) => {
                let s = self.step_draft();
                pga::check_step(&s)?;
                Ok(Some(pga::create_step_sql(*job, &s)))
            }
            Target::EditStep(old) => {
                let s = self.step_draft();
                pga::check_step(&s)?;
                Ok(pga::update_step_sql(old.id, &StepDraft::from_step(old), &s))
            }
            Target::NewSchedule(job) => {
                let s = self.schedule_draft()?;
                need_name(&s.name, "La planification")?;
                Ok(Some(pga::create_schedule_sql(*job, &s)))
            }
            Target::EditSchedule(old) => {
                let s = self.schedule_draft()?;
                need_name(&s.name, "La planification")?;
                Ok(pga::update_schedule_sql(old.id, &ScheduleDraft::from_schedule(old), &s))
            }
        }
    }

    fn done_message(&self) -> String {
        match &self.target {
            Target::NewJob => format!("Tâche « {} » créée.", self.text("job_name").trim()),
            Target::EditJob(_) => "Tâche modifiée.".into(),
            Target::NewStep(_) => format!("Étape « {} » créée.", self.text("step_name").trim()),
            Target::EditStep(..) => "Étape modifiée.".into(),
            Target::NewSchedule(_) => {
                format!("Planification « {} » créée.", self.text("sc_name").trim())
            }
            Target::EditSchedule(..) => "Planification modifiée.".into(),
        }
    }

    fn move_sel(&mut self, delta: isize) {
        let n = self.fields.len() as isize;
        let mut i = self.sel as isize;
        loop {
            i += delta;
            if i < 0 || i >= n {
                return;
            }
            if self.fields[i as usize].selectable() {
                self.sel = i as usize;
                return;
            }
        }
    }

    fn on_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab => return self.move_sel(1),
            KeyCode::BackTab => return self.move_sel(-1),
            _ => {}
        }
        let in_code = matches!(self.fields[self.sel].kind, FieldKind::Code(_));
        if !in_code {
            match key.code {
                KeyCode::Down => return self.move_sel(1),
                KeyCode::Up => return self.move_sel(-1),
                KeyCode::Enter => return self.move_sel(1),
                _ => {}
            }
        }
        match &mut self.fields[self.sel].kind {
            FieldKind::Text(t, _) => {
                t.handle_key(key);
            }
            FieldKind::Bool(b) => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right) {
                    *b = !*b;
                }
            }
            FieldKind::Choice(opts, i) => match key.code {
                KeyCode::Char(' ') | KeyCode::Right => *i = (*i + 1) % opts.len().max(1),
                KeyCode::Left => *i = (*i + opts.len().max(1) - 1) % opts.len().max(1),
                _ => {}
            },
            FieldKind::Code(ta) => {
                ta.input(key);
            }
            FieldKind::Section => {}
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect) {
        crate::mouse::popup(f, area);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(format!(" {} ", self.title()))
            .border_style(Style::default().fg(Color::Cyan));
        let inner = block.inner(area);
        f.render_widget(block, area);
        let sql = self.build();
        let preview_h = match &sql {
            Ok(Some(s)) => (s.lines().count() as u16 + 1).min(inner.height / 3).max(2),
            _ => 2,
        };
        let code_h = 7u16;
        let simple: Vec<usize> = (0..self.fields.len())
            .filter(|&i| !matches!(self.fields[i].kind, FieldKind::Code(_)))
            .collect();
        let [fields_a, code_a, preview_a, help_a] = Layout::vertical([
            Constraint::Length(simple.len() as u16),
            Constraint::Length(code_h),
            Constraint::Min(preview_h),
            Constraint::Length(1),
        ])
        .areas(inner);
        let lw = 22usize;
        let width = (fields_a.width as usize).saturating_sub(lw + 2);
        let mut lines = Vec::new();
        for &i in &simple {
            let fld = &self.fields[i];
            let sel = i == self.sel;
            if let FieldKind::Section = fld.kind {
                lines.push(Line::styled(
                    format!("── {} ", fld.label),
                    Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD),
                ));
                continue;
            }
            let mut spans = vec![
                Span::raw(if sel { "▸ " } else { "  " }),
                Span::styled(format!("{:<lw$}", fld.label), Style::default().fg(Color::Cyan)),
            ];
            match &fld.kind {
                FieldKind::Text(t, ph) => spans.extend(t.render_line(width, sel, ph).spans),
                FieldKind::Bool(b) => spans.push(Span::styled(
                    if *b { "[x] oui" } else { "[ ] non" },
                    if sel {
                        Style::default().add_modifier(Modifier::REVERSED)
                    } else {
                        Style::default()
                    },
                )),
                FieldKind::Choice(o, idx) => spans.push(Span::styled(
                    format!("‹ {} ›", o.get(*idx).map(|(_, l)| l.as_str()).unwrap_or("")),
                    if sel {
                        Style::default().add_modifier(Modifier::REVERSED)
                    } else {
                        Style::default()
                    },
                )),
                _ => {}
            }
            lines.push(Line::from(spans));
        }
        f.render_widget(Paragraph::new(lines), fields_a);

        // Souris : `Tab` / `Maj+Tab` jusqu'au champ (sans boucle), puis l'action du champ.
        let ord = |i: usize| self.fields[..i].iter().filter(|fl| fl.selectable()).count();
        let here = ord(self.sel);
        for (j, &i) in simple.iter().enumerate() {
            let y = fields_a.y + j as u16;
            if y >= fields_a.bottom() || !self.fields[i].selectable() {
                continue;
            }
            let row = Rect::new(fields_a.x, y, fields_a.width, 1);
            let go = crate::mouse::steps(here, ord(i), KeyCode::BackTab, KeyCode::Tab);
            let vx = fields_a.x + 2 + lw as u16;
            let value = Rect::new(vx, y, fields_a.right().saturating_sub(vx), 1);
            crate::mouse::keys(row, go.clone());
            match self.fields[i].kind {
                FieldKind::Bool(_) => {
                    crate::mouse::keys(value, [go, vec![KeyCode::Char(' ')]].concat())
                }
                FieldKind::Choice(..) => {
                    crate::mouse::keys(value, [go.clone(), vec![KeyCode::Right]].concat());
                    let left = Rect { width: 2.min(value.width), ..value };
                    crate::mouse::keys(left, [go, vec![KeyCode::Left]].concat());
                }
                _ => {}
            }
        }
        if let Some(ci) = self.fields.iter().position(|fl| matches!(fl.kind, FieldKind::Code(_)))
            && ci != self.sel
        {
            let go = crate::mouse::steps(here, ord(ci), KeyCode::BackTab, KeyCode::Tab);
            crate::mouse::keys(code_a, go);
        }

        if let Some(ci) = self.fields.iter().position(|fl| matches!(fl.kind, FieldKind::Code(_))) {
            let sel = ci == self.sel;
            let label = self.fields[ci].label;
            if let FieldKind::Code(ta) = &mut self.fields[ci].kind {
                let b = Block::bordered().title(format!(" {label} ")).border_style(if sel {
                    Style::default().fg(Color::Cyan)
                } else {
                    Style::default().fg(Color::DarkGray)
                });
                if sel {
                    ta.set_cursor_style(Style::default().add_modifier(Modifier::REVERSED));
                    ta.set_block(b);
                    f.render_widget(&**ta, code_a);
                } else {
                    let text = ta.lines().join("\n");
                    f.render_widget(
                        Paragraph::new(crate::highlight::highlight_sql_lines(&text)).block(b),
                        code_a,
                    );
                }
            }
        } else {
            f.render_widget(Paragraph::new(""), code_a);
        }

        let b = Block::bordered().title(" SQL ").border_style(Style::default().fg(Color::DarkGray));
        let p = match &sql {
            Ok(Some(s)) => Paragraph::new(crate::highlight::highlight_sql_lines(s)),
            Ok(None) => {
                Paragraph::new("-- Aucun changement").style(Style::default().fg(Color::DarkGray))
            }
            Err(e) => Paragraph::new(e.as_str()).style(Style::default().fg(Color::Red)),
        };
        f.render_widget(p.block(b).wrap(Wrap { trim: false }), preview_a);
        let help = "Tab/↑↓ champ · Espace/←→ choix · Ctrl+S exécuter · Échap annuler";
        f.render_widget(Paragraph::new(help).style(Style::default().fg(Color::DarkGray)), help_a);
        crate::mouse::help_bar(help_a, help, &[("Échap annuler", KeyCode::Esc)]);
    }
}

// ---------- Écran ----------

/// Écran pgAgent ouvert.
pub struct PgAgentPanel {
    server_name: String,
    dbname: String,
    default_db: String,
    read_only: bool,
    rt: tokio::runtime::Handle,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    db: Option<Arc<Db>>,
    phase: Phase,
    overview: Overview,
    sel_job: usize,
    /// Tâche à sélectionner au prochain chargement de la liste.
    want_job: Option<i32>,
    detail: Option<(i32, JobDetail)>,
    tab: Tab,
    right_focus: bool,
    sel_item: [usize; 4],
    form: Option<Form>,
    confirm: Option<(String, String, String)>,
    runs_view: Option<(Run, Vec<StepRun>, u16)>,
    message: String,
    error: bool,
    in_flight: usize,
    last_refresh: Instant,
}

impl PgAgentPanel {
    /// `server` porte déjà le mot de passe de session et l'adresse du tunnel.
    pub fn open(rt: &tokio::runtime::Handle, server: Server, default_db: String) -> Self {
        let (tx, rx) = channel();
        let dbname = server.dbname.clone();
        let p = PgAgentPanel {
            server_name: server.name.clone(),
            dbname: dbname.clone(),
            default_db,
            read_only: server.read_only,
            rt: rt.clone(),
            tx,
            rx,
            db: None,
            phase: Phase::Connecting,
            overview: Overview::default(),
            sel_job: 0,
            want_job: None,
            detail: None,
            tab: Tab::Steps,
            right_focus: false,
            sel_item: [0; 4],
            form: None,
            confirm: None,
            runs_view: None,
            message: "Connexion…".into(),
            error: false,
            in_flight: 1,
            last_refresh: Instant::now(),
        };
        let tx = p.tx.clone();
        p.rt.spawn(async move {
            let r = async {
                let db = Db::connect_with_password(&server, &dbname, None).await?;
                let inst = pga::installed(&db).await?;
                let avail = inst || pga::available(&db).await?;
                anyhow::Ok((Arc::new(db), inst, avail))
            }
            .await
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Event::Connected(r));
        });
        p
    }

    fn set_msg(&mut self, m: impl Into<String>, error: bool) {
        self.message = m.into();
        self.error = error;
    }

    fn spawn<F, Fut>(&mut self, make: F)
    where
        F: FnOnce(Arc<Db>, Sender<Event>) -> Fut,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let Some(db) = self.db.clone() else { return };
        self.in_flight += 1;
        let fut = make(db, self.tx.clone());
        self.rt.spawn(fut);
    }

    fn refresh(&mut self) {
        self.last_refresh = Instant::now();
        self.spawn(|db, tx| async move {
            let _ = tx.send(Event::Overview(
                pga::fetch_overview(&db).await.map_err(|e| format!("{e:#}")),
            ));
        });
        if let Some(id) = self.current_job().map(|j| j.id) {
            self.load_detail(id);
        }
    }

    fn load_detail(&mut self, id: i32) {
        self.spawn(move |db, tx| async move {
            let _ = tx.send(Event::Detail(
                id,
                pga::fetch_detail(&db, id).await.map_err(|e| format!("{e:#}")),
            ));
        });
    }

    fn current_job(&self) -> Option<&Job> {
        self.overview.jobs.get(self.sel_job)
    }

    fn current_detail(&self) -> Option<&JobDetail> {
        let id = self.current_job()?.id;
        self.detail.as_ref().filter(|(d, _)| *d == id).map(|(_, d)| d)
    }

    fn tab_idx(&self) -> usize {
        Tab::ALL.iter().position(|t| *t == self.tab).unwrap_or(0)
    }

    fn item_count(&self) -> usize {
        match (self.tab, self.current_detail()) {
            (Tab::Steps, Some(d)) => d.steps.len(),
            (Tab::Schedules, Some(d)) => d.schedules.len(),
            (Tab::History, Some(d)) => d.runs.len(),
            _ => 0,
        }
    }

    /// Traite les messages des tâches de fond.
    pub fn tick(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            self.in_flight = self.in_flight.saturating_sub(1);
            match ev {
                Event::Connected(Ok((db, inst, avail))) => {
                    self.db = Some(db);
                    if inst {
                        self.phase = Phase::Ready;
                        self.set_msg("", false);
                        self.refresh();
                    } else {
                        self.phase = Phase::Missing(avail);
                        self.set_msg("", false);
                    }
                }
                Event::Connected(Err(e)) => {
                    self.phase = Phase::Failed;
                    self.set_msg(e, true);
                }
                Event::Overview(Ok(o)) => {
                    let keep = self.want_job.take().or_else(|| self.current_job().map(|j| j.id));
                    self.overview = o;
                    self.sel_job = keep
                        .and_then(|id| self.overview.jobs.iter().position(|j| j.id == id))
                        .unwrap_or(self.sel_job.min(self.overview.jobs.len().saturating_sub(1)));
                    if let Some(id) = self.current_job().map(|j| j.id)
                        && self.detail.as_ref().map(|(d, _)| *d) != Some(id)
                    {
                        self.load_detail(id);
                    }
                }
                Event::Detail(id, Ok(d)) => {
                    self.detail = Some((id, d));
                    let n = self.item_count();
                    let i = self.tab_idx();
                    self.sel_item[i] = self.sel_item[i].min(n.saturating_sub(1));
                }
                Event::StepRuns(run, Ok(steps)) => self.runs_view = Some((run, steps, 0)),
                Event::Executed(Ok((msg, job))) => {
                    self.set_msg(msg, false);
                    if job.is_some() {
                        self.want_job = job;
                    }
                    self.refresh();
                }
                Event::Installed(Ok(())) => {
                    self.phase = Phase::Ready;
                    self.set_msg("Extension pgagent créée.", false);
                    self.refresh();
                }
                Event::Overview(Err(e))
                | Event::Detail(_, Err(e))
                | Event::StepRuns(_, Err(e))
                | Event::Executed(Err(e))
                | Event::Installed(Err(e)) => self.set_msg(e, true),
            }
        }
        if matches!(self.phase, Phase::Ready)
            && self.form.is_none()
            && self.in_flight == 0
            && self.last_refresh.elapsed() >= AUTO_REFRESH
        {
            self.refresh();
        }
    }

    /// Exécute une écriture puis rafraîchit.
    fn execute(&mut self, sql: String, done: String, select_new: bool) {
        if self.read_only {
            self.set_msg("Serveur en lecture seule : modification refusée.", true);
            return;
        }
        self.set_msg("Exécution…", false);
        self.spawn(move |db, tx| async move {
            let r = db
                .run(&sql)
                .await
                .map(|res| {
                    let id = select_new
                        .then(|| res.rows.first().and_then(|r| r.first().cloned().flatten()))
                        .flatten()
                        .and_then(|s| s.parse().ok());
                    (done, id)
                })
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Event::Executed(r));
        });
    }

    fn open_form(&mut self, target: Target) {
        if self.read_only {
            self.set_msg("Serveur en lecture seule : modification refusée.", true);
            return;
        }
        self.form = Some(Form::new(target, &self.overview.classes, &self.default_db));
    }

    /// Gère une touche ; renvoie `true` pour fermer l'écran.
    pub fn on_key(&mut self, key: KeyEvent) -> bool {
        if let Some(form) = &mut self.form {
            match key.code {
                KeyCode::Esc => self.form = None,
                KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    match form.build() {
                        Ok(Some(sql)) => {
                            let done = form.done_message();
                            let new_job = matches!(form.target, Target::NewJob);
                            self.form = None;
                            self.execute(sql, done, new_job);
                        }
                        Ok(None) => self.set_msg("Aucun changement.", false),
                        Err(e) => self.set_msg(e, true),
                    }
                }
                _ => form.on_key(key),
            }
            return false;
        }
        if let Some((_, sql, done)) = &self.confirm {
            if matches!(key.code, KeyCode::Char('o') | KeyCode::Char('O') | KeyCode::Char('y')) {
                let (sql, done) = (sql.clone(), done.clone());
                self.confirm = None;
                self.execute(sql, done, false);
            } else {
                self.confirm = None;
                self.set_msg("Suppression annulée.", false);
            }
            return false;
        }
        if let Some((_, _, scroll)) = &mut self.runs_view {
            match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.runs_view = None,
                KeyCode::Down | KeyCode::Char('j') => *scroll = scroll.saturating_add(1),
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::PageDown => *scroll = scroll.saturating_add(10),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                _ => {}
            }
            return false;
        }
        match self.phase {
            Phase::Ready => {}
            Phase::Missing(true) if key.code == KeyCode::Char('i') => {
                if self.read_only {
                    self.set_msg("Serveur en lecture seule : installation refusée.", true);
                    return false;
                }
                self.set_msg("Création de l'extension…", false);
                self.spawn(|db, tx| async move {
                    let r = db
                        .run("CREATE EXTENSION pgagent")
                        .await
                        .map(|_| ())
                        .map_err(|e| format!("{e:#}"));
                    let _ = tx.send(Event::Installed(r));
                });
                return false;
            }
            _ => return matches!(key.code, KeyCode::Esc | KeyCode::Char('q')),
        }

        let nitems = self.item_count();
        let ti = self.tab_idx();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                if self.right_focus {
                    self.right_focus = false;
                } else {
                    return true;
                }
            }
            KeyCode::Char(c @ '1'..='4') => {
                self.tab = Tab::ALL[(c as u8 - b'1') as usize];
            }
            KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') if !self.right_focus => {
                self.right_focus = true
            }
            KeyCode::Tab | KeyCode::Left | KeyCode::Char('h') if self.right_focus => {
                self.right_focus = false
            }
            KeyCode::Up | KeyCode::Char('k') | KeyCode::Down | KeyCode::Char('j') => {
                let down = matches!(key.code, KeyCode::Down | KeyCode::Char('j'));
                if self.right_focus {
                    let s = &mut self.sel_item[ti];
                    *s = if down {
                        (*s + 1).min(nitems.saturating_sub(1))
                    } else {
                        s.saturating_sub(1)
                    };
                } else {
                    let n = self.overview.jobs.len();
                    let old = self.sel_job;
                    self.sel_job = if down {
                        (old + 1).min(n.saturating_sub(1))
                    } else {
                        old.saturating_sub(1)
                    };
                    if old != self.sel_job {
                        self.sel_item = [0; 4];
                        if let Some(id) = self.current_job().map(|j| j.id) {
                            self.load_detail(id);
                        }
                    }
                }
            }
            KeyCode::F(5) => {
                self.set_msg("", false);
                self.refresh();
            }
            KeyCode::Enter => {
                if !self.right_focus {
                    self.right_focus = true;
                } else if self.tab == Tab::History
                    && let Some(run) =
                        self.current_detail().and_then(|d| d.runs.get(self.sel_item[ti])).cloned()
                {
                    self.spawn(move |db, tx| async move {
                        let r =
                            pga::fetch_step_runs(&db, run.id).await.map_err(|e| format!("{e:#}"));
                        let _ = tx.send(Event::StepRuns(run, r));
                    });
                } else if matches!(self.tab, Tab::Steps | Tab::Schedules) {
                    self.edit_focused();
                }
            }
            KeyCode::Char('r') => {
                if let Some(j) = self.current_job() {
                    let msg = if self.overview.agents.is_empty() {
                        format!(
                            "Tâche « {} » programmée maintenant, mais aucun agent n'est connecté.",
                            j.name
                        )
                    } else {
                        format!("Tâche « {} » programmée maintenant.", j.name)
                    };
                    let sql = pga::run_now_sql(j.id);
                    self.execute(sql, msg, false);
                }
            }
            KeyCode::Char(' ') => self.toggle_focused(),
            KeyCode::Char('n') => {
                let job = self.current_job().map(|j| j.id);
                match (self.right_focus, self.tab, job) {
                    (true, Tab::Steps, Some(id)) => self.open_form(Target::NewStep(id)),
                    (true, Tab::Schedules, Some(id)) => self.open_form(Target::NewSchedule(id)),
                    _ => self.open_form(Target::NewJob),
                }
            }
            KeyCode::F(4) | KeyCode::Char('e') => self.edit_focused(),
            KeyCode::Delete => self.delete_focused(),
            _ => {}
        }
        false
    }

    fn focused_step(&self) -> Option<&Step> {
        self.current_detail()?.steps.get(self.sel_item[0])
    }
    fn focused_schedule(&self) -> Option<&Schedule> {
        self.current_detail()?.schedules.get(self.sel_item[1])
    }

    fn edit_focused(&mut self) {
        let Some(job) = self.current_job().cloned() else { return };
        let target = match (self.right_focus, self.tab) {
            (true, Tab::Steps) => match self.focused_step() {
                Some(s) => Target::EditStep(s.clone()),
                None => return,
            },
            (true, Tab::Schedules) => match self.focused_schedule() {
                Some(s) => Target::EditSchedule(s.clone()),
                None => return,
            },
            _ => Target::EditJob(job),
        };
        self.open_form(target);
    }

    fn toggle_focused(&mut self) {
        let Some(job) = self.current_job().cloned() else { return };
        let (sql, msg) = match (self.right_focus, self.tab) {
            (true, Tab::Steps) => match self.focused_step() {
                Some(s) => (
                    pga::toggle_step_sql(s.id, !s.enabled),
                    format!("Étape « {} » {}.", s.name, onoff(!s.enabled)),
                ),
                None => return,
            },
            (true, Tab::Schedules) => match self.focused_schedule() {
                Some(s) => (
                    pga::toggle_schedule_sql(s.id, !s.enabled),
                    format!("Planification « {} » {}.", s.name, onoff(!s.enabled)),
                ),
                None => return,
            },
            (true, _) => return,
            (false, _) => (
                pga::toggle_job_sql(job.id, !job.enabled),
                format!("Tâche « {} » {}.", job.name, onoff(!job.enabled)),
            ),
        };
        self.execute(sql, msg, false);
    }

    fn delete_focused(&mut self) {
        if self.read_only {
            self.set_msg("Serveur en lecture seule : suppression refusée.", true);
            return;
        }
        let Some(job) = self.current_job().cloned() else { return };
        self.confirm = match (self.right_focus, self.tab) {
            (true, Tab::Steps) => self.focused_step().map(|s| {
                (
                    format!("Supprimer l'étape « {} » ?", s.name),
                    pga::delete_step_sql(s.id),
                    "Étape supprimée.".into(),
                )
            }),
            (true, Tab::Schedules) => self.focused_schedule().map(|s| {
                (
                    format!("Supprimer la planification « {} » ?", s.name),
                    pga::delete_schedule_sql(s.id),
                    "Planification supprimée.".into(),
                )
            }),
            (true, _) => None,
            (false, _) => Some((
                format!(
                    "Supprimer la tâche « {} » avec ses étapes, planifications et historique ?",
                    job.name
                ),
                pga::delete_job_sql(job.id),
                format!("Tâche « {} » supprimée.", job.name),
            )),
        };
    }

    // ---------- Affichage ----------

    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        crate::mouse::popup(f, area);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(format!(" pgAgent · {} · base {} ", self.server_name, self.dbname))
            .border_style(Style::default().fg(Color::Magenta));
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [head, body, status, help] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(inner);

        match self.phase {
            Phase::Connecting => {}
            Phase::Failed => {}
            Phase::Missing(avail) => {
                let text = if avail {
                    vec![
                        Line::raw(format!(
                            "L'extension pgagent n'est pas installée dans la base « {} ».",
                            self.dbname
                        )),
                        Line::raw(""),
                        Line::styled(
                            "i : créer l'extension (CREATE EXTENSION pgagent)",
                            Style::default().fg(Color::Yellow),
                        ),
                        Line::raw(""),
                        Line::styled(
                            "Le démon pgagent doit aussi tourner sur une machine pour exécuter les tâches.",
                            Style::default().fg(Color::DarkGray),
                        ),
                    ]
                } else {
                    vec![
                        Line::raw("pgAgent n'est pas disponible sur ce serveur."),
                        Line::styled(
                            "Installer le paquet pgagent (ex. postgresql-17-pgagent / pgagent) puis rouvrir cet écran.",
                            Style::default().fg(Color::DarkGray),
                        ),
                    ]
                };
                f.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), body);
            }
            Phase::Ready => {
                let agents = &self.overview.agents;
                let line = if agents.is_empty() {
                    Line::styled(
                        "⚠ Aucun agent pgAgent connecté : les tâches ne s'exécuteront pas.",
                        Style::default().fg(Color::Yellow),
                    )
                } else {
                    Line::from(vec![
                        Span::styled("Agents : ", Style::default().fg(Color::DarkGray)),
                        Span::styled(
                            agents
                                .iter()
                                .map(|a| {
                                    format!("{} (pid {}, depuis {})", a.station, a.pid, a.since)
                                })
                                .collect::<Vec<_>>()
                                .join(" · "),
                            Style::default().fg(Color::Green),
                        ),
                    ])
                };
                f.render_widget(Paragraph::new(line), head);
                let mouse =
                    self.form.is_none() && self.confirm.is_none() && self.runs_view.is_none();
                self.draw_main(f, body, mouse);
            }
        }
        let style = if self.error {
            Style::default().fg(Color::Red)
        } else {
            Style::default().fg(Color::Yellow)
        };
        let msg = match &self.confirm {
            Some((q, _, _)) => format!("{q} (o / n)"),
            None => self.message.clone(),
        };
        f.render_widget(Paragraph::new(msg.as_str()).style(style), status);
        let keys = match self.phase {
            Phase::Ready if self.right_focus => match self.tab {
                Tab::Steps | Tab::Schedules => {
                    "↑↓ · n nouveau · Entrée/F4 modifier · Espace activer · Suppr supprimer · r lancer · 1-4 onglet · ← tâches · Échap"
                }
                Tab::History => {
                    "↑↓ · Entrée détail des étapes · r lancer · F5 rafraîchir · 1-4 onglet · ← tâches · Échap"
                }
                Tab::Props => "1-4 onglet · ← tâches · Échap",
            },
            Phase::Ready => {
                "↑↓ tâche · n nouvelle · F4 modifier · Espace activer · r lancer maintenant · Suppr supprimer · → détail · 1-4 onglet · F5 · Échap"
            }
            Phase::Missing(true) => "i installer · Échap fermer",
            _ => "Échap fermer",
        };
        f.render_widget(Paragraph::new(keys).style(Style::default().fg(Color::DarkGray)), help);
        if self.confirm.is_some() {
            if let Some(i) = msg.rfind("(o / n)") {
                let x = status.x + Span::raw(&msg[..i]).width() as u16;
                crate::mouse::keys(Rect::new(x + 1, status.y, 1, 1), vec![KeyCode::Char('o')]);
                crate::mouse::keys(Rect::new(x + 5, status.y, 1, 1), vec![KeyCode::Char('n')]);
            }
        } else if self.form.is_none() && self.runs_view.is_none() {
            crate::mouse::help_bar(
                help,
                keys,
                &[
                    ("n nouveau", KeyCode::Char('n')),
                    ("n nouvelle", KeyCode::Char('n')),
                    ("Entrée/F4 modifier", KeyCode::F(4)),
                    ("F4 modifier", KeyCode::F(4)),
                    ("Entrée détail des étapes", KeyCode::Enter),
                    ("Espace activer", KeyCode::Char(' ')),
                    ("Suppr supprimer", KeyCode::Delete),
                    ("r lancer", KeyCode::Char('r')),
                    ("F5 rafraîchir", KeyCode::F(5)),
                    ("← tâches", KeyCode::Left),
                    ("→ détail", KeyCode::Right),
                    ("i installer", KeyCode::Char('i')),
                    ("Échap", KeyCode::Esc),
                ],
            );
        }

        if let Some(form) = &mut self.form {
            let w = area.width.saturating_sub(6).min(110);
            let h = area.height.saturating_sub(2);
            let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + 1, width: w, height: h };
            form.draw(f, r);
        }
        if let Some((run, steps, scroll)) = &self.runs_view {
            let w = area.width.saturating_sub(8);
            let h = area.height.saturating_sub(4);
            let r = Rect { x: area.x + 4, y: area.y + 2, width: w, height: h };
            draw_runs(f, r, run, steps, *scroll);
        }
    }

    fn draw_main(&self, f: &mut Frame, area: Rect, mouse: bool) {
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)])
                .areas(area);
        let focus_style = |on: bool| {
            if on { Style::default().fg(Color::Cyan) } else { Style::default().fg(Color::DarkGray) }
        };

        // Tâches.
        let b = Block::bordered()
            .title(format!(" Tâches ({}) ", self.overview.jobs.len()))
            .border_style(focus_style(!self.right_focus));
        let inner = b.inner(left);
        f.render_widget(b, left);
        if self.overview.jobs.is_empty() {
            f.render_widget(
                Paragraph::new("Aucune tâche. n : nouvelle tâche")
                    .style(Style::default().fg(Color::DarkGray)),
                inner,
            );
        } else {
            let h = inner.height as usize;
            let top = self.sel_job.saturating_sub(h.saturating_sub(1));
            let lines: Vec<Line> = self
                .overview
                .jobs
                .iter()
                .enumerate()
                .skip(top)
                .take(h)
                .map(|(i, j)| {
                    let (st, color) = match (&j.running_on, j.last_status) {
                        (Some(_), _) => ("en cours", Color::Yellow),
                        (None, Some(c)) => (pga::status_label(c), status_color(c)),
                        (None, None) => ("jamais lancée", Color::DarkGray),
                    };
                    let mut line = Line::from(vec![
                        enabled_span(j.enabled),
                        Span::styled(
                            format!("{:<24} ", trunc(&j.name, 24)),
                            if j.enabled {
                                Style::default()
                            } else {
                                Style::default().fg(Color::DarkGray)
                            },
                        ),
                        Span::styled(format!("{st:<14}"), Style::default().fg(color)),
                        Span::styled(
                            j.next_run
                                .as_deref()
                                .map(|n| format!("→ {}", n.get(5..16).unwrap_or(n)))
                                .unwrap_or_default(),
                            Style::default().fg(Color::DarkGray),
                        ),
                    ]);
                    if i == self.sel_job {
                        line = line.style(if self.right_focus {
                            Style::default().add_modifier(Modifier::BOLD).bg(Color::Rgb(40, 40, 60))
                        } else {
                            Style::default().add_modifier(Modifier::REVERSED)
                        });
                    }
                    line
                })
                .collect();
            f.render_widget(Paragraph::new(lines), inner);
            if mouse {
                let pre = if self.right_focus { vec![KeyCode::Left] } else { vec![] };
                crate::mouse::wheel(inner, pre.clone());
                let n = self.overview.jobs.len();
                for i in top..n.min(top + h) {
                    let row = Rect::new(inner.x, inner.y + (i - top) as u16, inner.width, 1);
                    let mut keys = pre.clone();
                    keys.extend(crate::mouse::steps(self.sel_job, i, KeyCode::Up, KeyCode::Down));
                    crate::mouse::keys_double(row, keys, vec![KeyCode::Enter]);
                }
            }
        }

        // Détail.
        let tabs: Vec<Span> = Tab::ALL
            .iter()
            .enumerate()
            .flat_map(|(i, t)| {
                let st = if *t == self.tab {
                    Style::default().fg(Color::Black).bg(Color::Cyan)
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                [Span::styled(format!(" {} {} ", i + 1, t.title()), st), Span::raw(" ")]
            })
            .collect();
        let b =
            Block::bordered().title(Line::from(tabs)).border_style(focus_style(self.right_focus));
        let inner = b.inner(right);
        f.render_widget(b, right);
        if mouse {
            // Onglets du titre : « ─ 1 Étapes  2 … » à partir de right.x + 1.
            let mut x = right.x + 1;
            for (i, t) in Tab::ALL.iter().enumerate() {
                let w = Span::raw(format!(" {} {} ", i + 1, t.title())).width() as u16;
                let key = KeyCode::Char((b'1' + i as u8) as char);
                crate::mouse::keys(Rect::new(x, right.y, w, 1).intersection(right), vec![key]);
                x += w + 1;
            }
        }
        let Some(job) = self.current_job() else { return };
        let Some(d) = self.current_detail() else {
            f.render_widget(
                Paragraph::new("Chargement…").style(Style::default().fg(Color::DarkGray)),
                inner,
            );
            return;
        };
        let sel = self.sel_item[self.tab_idx()];
        // Lignes cliquables du détail : activer le panneau, aller à la ligne ; double-clic = Entrée.
        let rows = |area: Rect, top: usize, len: usize| {
            if !mouse {
                return;
            }
            let pre = if self.right_focus { vec![] } else { vec![KeyCode::Right] };
            crate::mouse::wheel(area, pre.clone());
            for i in top..len.min(top + area.height as usize) {
                let row = Rect::new(area.x, area.y + (i - top) as u16, area.width, 1);
                let mut keys = pre.clone();
                keys.extend(crate::mouse::steps(sel, i, KeyCode::Up, KeyCode::Down));
                crate::mouse::keys_double(row, keys, vec![KeyCode::Enter]);
            }
        };
        let mark = |i: usize, line: Line<'static>| {
            if i == sel && self.right_focus {
                line.style(Style::default().add_modifier(Modifier::REVERSED))
            } else {
                line
            }
        };
        match self.tab {
            Tab::Steps => {
                let [list, code] =
                    Layout::vertical([Constraint::Percentage(45), Constraint::Percentage(55)])
                        .areas(inner);
                if d.steps.is_empty() {
                    f.render_widget(
                        Paragraph::new(
                            "Aucune étape : la tâche ne fait rien. → puis n : nouvelle étape",
                        )
                        .style(Style::default().fg(Color::DarkGray)),
                        list,
                    );
                }
                let lines: Vec<Line> = d
                    .steps
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let target = if s.kind == 'b' {
                            "batch".to_string()
                        } else if !s.connstr.is_empty() {
                            "SQL distant".to_string()
                        } else {
                            format!("SQL · {}", s.dbname)
                        };
                        mark(
                            i,
                            Line::from(vec![
                                enabled_span(s.enabled),
                                Span::styled(
                                    format!("{:<22} ", trunc(&s.name, 22)),
                                    Style::default(),
                                ),
                                Span::styled(
                                    format!("{:<18} ", trunc(&target, 18)),
                                    Style::default().fg(Color::Cyan),
                                ),
                                Span::styled(
                                    format!("erreur → {}", pga::on_error_label(s.on_error)),
                                    Style::default().fg(Color::DarkGray),
                                ),
                            ]),
                        )
                    })
                    .collect();
                f.render_widget(Paragraph::new(lines), list);
                rows(list, 0, d.steps.len());
                if let Some(s) = d.steps.get(sel) {
                    let b = Block::bordered()
                        .title(" Code ")
                        .border_style(Style::default().fg(Color::DarkGray));
                    let p = if s.kind == 's' {
                        Paragraph::new(crate::highlight::highlight_sql_lines(&s.code))
                    } else {
                        Paragraph::new(s.code.clone())
                    };
                    f.render_widget(p.block(b).wrap(Wrap { trim: false }), code);
                }
            }
            Tab::Schedules => {
                if d.schedules.is_empty() {
                    f.render_widget(
                        Paragraph::new("Aucune planification : lancement manuel seulement (r). → puis n : nouvelle")
                            .style(Style::default().fg(Color::DarkGray)),
                        inner,
                    );
                    return;
                }
                let lines: Vec<Line> = d
                    .schedules
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        mark(
                            i,
                            Line::from(vec![
                                enabled_span(s.enabled),
                                Span::styled(
                                    format!("{:<20} ", trunc(&s.name, 20)),
                                    Style::default(),
                                ),
                                Span::styled(
                                    format!("{:<18} ", s.cron.format()),
                                    Style::default().fg(Color::Cyan),
                                ),
                                Span::styled(
                                    format!(
                                        "du {} au {}",
                                        s.start,
                                        s.end.as_deref().unwrap_or("—")
                                    ),
                                    Style::default().fg(Color::DarkGray),
                                ),
                            ]),
                        )
                    })
                    .collect();
                f.render_widget(Paragraph::new(lines), inner);
                rows(inner, 0, d.schedules.len());
            }
            Tab::History => {
                if d.runs.is_empty() {
                    f.render_widget(
                        Paragraph::new("Aucune exécution.")
                            .style(Style::default().fg(Color::DarkGray)),
                        inner,
                    );
                    return;
                }
                let h = inner.height as usize;
                let top = sel.saturating_sub(h.saturating_sub(1));
                let lines: Vec<Line> = d
                    .runs
                    .iter()
                    .enumerate()
                    .skip(top)
                    .take(h)
                    .map(|(i, r)| {
                        mark(
                            i,
                            Line::from(vec![
                                Span::styled(
                                    format!("#{:<6}", r.id),
                                    Style::default().fg(Color::DarkGray),
                                ),
                                Span::styled(
                                    format!("{:<15}", pga::status_label(r.status)),
                                    Style::default().fg(status_color(r.status)),
                                ),
                                Span::raw(format!("{}  ", r.start)),
                                Span::styled(
                                    r.duration.clone().unwrap_or_default(),
                                    Style::default().fg(Color::DarkGray),
                                ),
                            ]),
                        )
                    })
                    .collect();
                f.render_widget(Paragraph::new(lines), inner);
                rows(inner, top, d.runs.len());
            }
            Tab::Props => {
                let rows: Vec<(&str, String)> = vec![
                    ("Identifiant", job.id.to_string()),
                    ("Nom", job.name.clone()),
                    ("Activée", if job.enabled { "oui" } else { "non" }.into()),
                    ("Classe", job.class.clone()),
                    (
                        "Agent hôte",
                        if job.host_agent.is_empty() {
                            "(tous)".into()
                        } else {
                            job.host_agent.clone()
                        },
                    ),
                    ("Créée", job.created.clone()),
                    ("Modifiée", job.changed.clone()),
                    ("Prochaine exécution", job.next_run.clone().unwrap_or_else(|| "—".into())),
                    ("Dernière exécution", job.last_run.clone().unwrap_or_else(|| "—".into())),
                    (
                        "Dernier statut",
                        job.last_status.map(pga::status_label).unwrap_or("—").to_string(),
                    ),
                    ("En cours sur", job.running_on.clone().unwrap_or_else(|| "—".into())),
                    ("Étapes", d.steps.len().to_string()),
                    ("Planifications", d.schedules.len().to_string()),
                    ("Description", job.desc.clone()),
                ];
                let lines: Vec<Line> = rows
                    .into_iter()
                    .map(|(k, v)| {
                        Line::from(vec![
                            Span::styled(format!("{k:<22}"), Style::default().fg(Color::Cyan)),
                            Span::raw(v),
                        ])
                    })
                    .collect();
                f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
            }
        }
    }
}

fn onoff(enabled: bool) -> &'static str {
    if enabled { "activée" } else { "désactivée" }
}

fn enabled_span(on: bool) -> Span<'static> {
    if on {
        Span::styled("● ", Style::default().fg(Color::Green))
    } else {
        Span::styled("○ ", Style::default().fg(Color::DarkGray))
    }
}

fn status_color(c: char) -> Color {
    match c {
        's' => Color::Green,
        'r' => Color::Yellow,
        'f' | 'i' => Color::Red,
        _ => Color::DarkGray,
    }
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

fn draw_runs(f: &mut Frame, area: Rect, run: &Run, steps: &[StepRun], scroll: u16) {
    crate::mouse::popup(f, area);
    let b = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(format!(
            " Exécution #{} · {} · {} · {} ",
            run.id,
            pga::status_label(run.status),
            run.start,
            run.duration.clone().unwrap_or_default()
        ))
        .title_bottom(" ↑↓ défiler · Échap fermer ")
        .border_style(Style::default().fg(status_color(run.status)));
    let mut lines = Vec::new();
    if steps.is_empty() {
        lines.push(Line::styled("Aucune étape journalisée.", Style::default().fg(Color::DarkGray)));
    }
    for s in steps {
        lines.push(Line::from(vec![
            Span::styled(format!("{} ", s.step), Style::default().add_modifier(Modifier::BOLD)),
            Span::styled(
                format!("{} ", pga::step_status_label(s.status)),
                Style::default().fg(status_color(s.status)),
            ),
            Span::styled(
                format!(
                    "· code {} · {} · {}",
                    s.result.as_deref().unwrap_or("—"),
                    s.start,
                    s.duration.as_deref().unwrap_or("")
                ),
                Style::default().fg(Color::DarkGray),
            ),
        ]));
        for l in s.output.lines() {
            lines.push(Line::raw(format!("    {l}")));
        }
        lines.push(Line::raw(""));
    }
    f.render_widget(
        Paragraph::new(lines).block(b).wrap(Wrap { trim: false }).scroll((scroll, 0)),
        area,
    );
    crate::mouse::wheel(area, Vec::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classes() -> Vec<(i32, String)> {
        vec![(1, "Routine Maintenance".into()), (5, "Miscellaneous".into())]
    }

    fn type_text(form: &mut Form, key: &str, text: &str) {
        form.sel = form.fields.iter().position(|f| f.key == key).unwrap();
        for c in text.chars() {
            form.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
    }

    #[test]
    fn formulaire_nouvelle_tache() {
        let mut form = Form::new(Target::NewJob, &classes(), "demo");
        assert_eq!(form.build().unwrap_err(), "La tâche doit avoir un nom.");
        type_text(&mut form, "job_name", "Purge");
        let sql = form.build().unwrap().unwrap();
        assert!(sql.contains("VALUES (5, 'Purge'"), "{sql}");
        assert!(!sql.contains("pga_jobstep") && !sql.contains("pga_schedule"), "{sql}");
        type_text(&mut form, "step_code", "SELECT 1");
        type_text(&mut form, "sc_cron", "0 3 * * *");
        let sql = form.build().unwrap().unwrap();
        assert!(
            sql.contains("'étape 1'") && sql.contains("'demo'") && sql.contains("'planification'"),
            "{sql}"
        );
        type_text(&mut form, "sc_cron", " x");
        assert!(form.build().is_err());
    }

    #[test]
    fn formulaire_navigation_saute_les_intertitres() {
        let mut form = Form::new(Target::NewJob, &classes(), "demo");
        let section = form.fields.iter().position(|f| !f.selectable()).unwrap();
        form.sel = section - 1;
        form.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(form.sel, section + 1);
        form.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(form.sel, section - 1);
    }

    #[test]
    fn formulaire_modification_sans_changement() {
        let s = Schedule {
            id: 4,
            name: "nuit".into(),
            enabled: true,
            start: "2026-01-01 00:00:00".into(),
            end: None,
            cron: Cron::parse("0 3 * * *").unwrap(),
            desc: String::new(),
        };
        let mut form = Form::new(Target::EditSchedule(s), &classes(), "demo");
        assert_eq!(form.build().unwrap(), None);
        form.sel = form.fields.iter().position(|f| f.key == "sc_enabled").unwrap();
        form.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(
            form.build().unwrap().unwrap(),
            "UPDATE pgagent.pga_schedule SET jscenabled = false\nWHERE jscid = 4;"
        );
    }
}
