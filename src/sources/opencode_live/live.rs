//! `Live`: which sessions belong to which watched root, what each is waiting on, and its status,
//! from the event stream and reads. No IO, so the rules are tested directly.

use std::collections::{HashMap, HashSet};

use opencode_kit::model::{JobInfo, ModelRef, Pending, SessionInfo, is_job_event, parse_form, parse_job_updated, parse_permission, parse_session};
use serde_json::Value;

use super::LiveSession;
use crate::model::SessionState;

/// The family bookkeeping and status rules, without any IO.
#[derive(Default)]
pub struct Live {
    pub(super) roots: Vec<String>,
    /// Every known family member (roots included) to its root.
    pub(super) root_of: HashMap<String, String>,
    pub(super) running: HashSet<String>,
    /// Running background jobs (shells, subagents, scripts) to the family member that owns
    /// each: a run that left one going isn't over (`experimental.job.*`).
    pub(super) jobs: HashMap<String, String>,
    pub(super) pending: Vec<Pending>,
    /// What's known of each family member: a root's from its read, a subagent's from its
    /// parent's children read and `session.created` (the chat's subagent pages, `subagents.rs`).
    pub(super) info: HashMap<String, SessionInfo>,
}

impl Live {
    pub fn watch(&mut self, roots: Vec<String>) {
        self.root_of.retain(|_, r| roots.contains(r));
        for r in &roots {
            self.root_of.insert(r.clone(), r.clone());
        }
        self.running.retain(|s| self.root_of.contains_key(s));
        self.jobs.retain(|_, s| self.root_of.contains_key(s));
        let known = &self.root_of;
        self.pending.retain(|p| known.contains_key(p.session()));
        self.info.retain(|id, _| known.contains_key(id));
        self.roots = roots;
    }

    pub(super) fn root(&self, session: &str) -> Option<&str> {
        self.root_of.get(session).map(String::as_str)
    }

    /// Whether `session` is a watched root or one of their subagents.
    fn known(&self, session: &str) -> bool {
        self.root_of.contains_key(session)
    }

    /// Every watched family member (roots and their subagents) with what's known of it, and the
    /// ones running now: what the chat's subagent pages and running list read
    /// (`LiveEvent::Family`).
    pub fn family_snapshot(&self) -> super::Family {
        let mut sessions: Vec<SessionInfo> = self
            .info
            .iter()
            .filter(|(id, _)| self.known(id))
            .map(|(id, i)| SessionInfo { id: id.as_str().into(), ..i.clone() })
            .collect();
        sessions.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
        let mut running: Vec<String> = self.running.iter().cloned().collect();
        running.sort();
        super::Family { sessions, running }
    }

    /// Applies one stream event. Returns whether anything changed, and the root to read again
    /// when a run ended (its outcome, and requests the run dropped).
    pub fn apply(&mut self, ty: &str, d: &Value) -> (bool, Option<String>) {
        let sid = d["sessionID"].as_str().unwrap_or("");
        match ty {
            "session.created" => {
                let parent = d["parentID"].as_str().or(d["info"]["parentID"].as_str()).unwrap_or("");
                let child = if sid.is_empty() { d["info"]["id"].as_str().unwrap_or("") } else { sid };
                match self.root(parent).map(str::to_owned) {
                    Some(root) if !child.is_empty() => {
                        self.root_of.insert(child.to_owned(), root);
                        let mut info = created_info(d);
                        info.parent = parent.into();
                        self.info.entry(child.to_owned()).or_insert(info);
                        (true, None)
                    }
                    _ => (false, None),
                }
            }
            "session.execution.started" if self.root(sid).is_some() => {
                // A subagent's run since its last ended counts from now (its status line's time).
                if let Some(info) = self.info.get_mut(sid).filter(|i| i.parent.is_some()) {
                    info.set_outcome(None);
                }
                // A root's run time counts from here (`time.busy`, as a read brings it).
                let started = !self.running.contains(sid);
                if started && self.roots.iter().any(|r| r == sid) {
                    let at = d["eventCreated"].as_i64().filter(|t| *t > 0).unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
                    self.info.entry(sid.to_owned()).or_default().busy = opencode_kit::model::OptTimestamp::some(at);
                }
                (self.running.insert(sid.to_owned()), None)
            }
            // A run interrupted by the server shutting down resumes later: still running.
            "session.execution.interrupted" if d["reason"].as_str() == Some("shutdown") => (false, None),
            "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted" => match self.root(sid).map(str::to_owned) {
                Some(root) => {
                    self.running.remove(sid);
                    let outcome = ty.trim_start_matches("session.execution.").to_owned();
                    // A subagent the family read hasn't brought in yet comes with the root's read.
                    let info = if sid == root { Some(self.info.entry(root.clone()).or_default()) } else { self.info.get_mut(sid) };
                    if let Some(info) = info {
                        info.set_outcome(Some(&outcome));
                    }
                    (true, Some(root))
                }
                None => (false, None),
            },
            "session.revert.staged" | "session.revert.cleared" | "session.revert.committed" if self.roots.iter().any(|r| r == sid) => {
                let revert = opencode_feature_history::rewind::reported(ty, d).flatten();
                let info = self.info.entry(sid.to_owned()).or_default();
                let changed = info.revert() != revert.as_deref();
                info.set_revert(revert);
                (changed, None)
            }
            // A prompt switched the session's model or agent (the chat's picker sends them with it).
            "session.model.selected" if self.known(sid) => {
                let m = &d["model"];
                let s = |v: &Value| v.as_str().unwrap_or("").to_owned();
                let model = ModelRef { id: s(&m["id"]), provider: s(&m["providerID"]), variant: s(&m["variant"]) };
                let info = self.info.entry(sid.to_owned()).or_default();
                let model = opencode_kit::model::intern_model_opt(model);
                let changed = info.model != model;
                info.model = model;
                (changed, None)
            }
            // OpenCode named it from its first prompt, or someone renamed it.
            "session.renamed" if self.known(sid) => {
                let title = d["title"].as_str().unwrap_or("").to_owned();
                let info = self.info.entry(sid.to_owned()).or_default();
                let changed = *info.title != *title;
                info.title = title.into();
                (changed, None)
            }
            // It works in another folder now (OpenCode's `session.moved`).
            "session.moved" if self.known(sid) => match d["location"]["directory"].as_str().filter(|d| !d.is_empty()) {
                Some(dir) => {
                    let info = self.info.entry(sid.to_owned()).or_default();
                    let changed = info.directory.as_str() != dir;
                    info.directory = opencode_kit::model::intern_directory(dir);
                    (changed, None)
                }
                None => (false, None),
            },
            "session.agent.selected" if self.known(sid) => {
                let agent = d["agent"].as_str().unwrap_or("").to_owned();
                let info = self.info.entry(sid.to_owned()).or_default();
                let changed = info.agent.as_str() != agent;
                info.agent = opencode_kit::model::intern_agent_opt(&agent);
                (changed, None)
            }
            _ if is_job_event(ty) => match parse_job_updated(d) {
                Some(job) => (self.job(job), None),
                None => (false, None),
            },
            "permission.asked" => self.add_pending(parse_permission(d)),
            "form.created" => self.add_pending(parse_form(d)),
            "permission.replied" => self.remove_pending(d["requestID"].as_str().unwrap_or("")),
            "form.replied" | "form.cancelled" => self.remove_pending(d["id"].as_str().unwrap_or("")),
            _ => (false, None),
        }
    }

    /// For an event a notification may be posted for: the session it's about, its watched root,
    /// and whether a subagent of the root is still running. Run endings count for roots only;
    /// requests for anyone in a watched family.
    pub fn notice(&self, ty: &str, d: &Value) -> Option<(String, String, bool)> {
        let form = if d["form"].is_object() { &d["form"] } else { d };
        let sid = match ty {
            "session.execution.succeeded" | "session.execution.failed" => d["sessionID"].as_str()?,
            "permission.asked" | "form.created" => form["sessionID"].as_str().or(d["sessionID"].as_str())?,
            _ => return None,
        };
        let root = self.root(sid)?;
        if ty.starts_with("session.") && sid != root {
            return None;
        }
        let running_child = self.running.iter().any(|s| s != root && self.root(s) == Some(root)) || self.has_job(root);
        Some((sid.to_owned(), root.to_owned(), running_child))
    }

    /// One job's update: kept while it runs, under the family member that owns it (a subagent
    /// job's child may not be known yet, so its starter counts too).
    fn job(&mut self, job: JobInfo) -> bool {
        let owner = [job.owner(), job.session_id.as_str()].into_iter().find(|s| self.root_of.contains_key(*s)).map(str::to_owned);
        match owner {
            Some(owner) if job.is_running() => self.jobs.insert(job.id, owner.clone()).as_ref() != Some(&owner),
            _ => self.jobs.remove(&job.id).is_some(),
        }
    }

    /// The running jobs as `/api/experimental/job` lists them.
    pub fn set_jobs(&mut self, jobs: Vec<JobInfo>) {
        self.jobs.clear();
        for job in jobs {
            self.job(job);
        }
    }

    fn has_job(&self, root: &str) -> bool {
        self.jobs.values().any(|s| self.root(s) == Some(root))
    }

    /// The running jobs of `root`'s family, for Stop to cancel.
    pub fn jobs_of(&self, root: &str) -> Vec<String> {
        self.jobs.iter().filter(|(_, s)| self.root(s) == Some(root)).map(|(id, _)| id.clone()).collect()
    }

    fn add_pending(&mut self, p: Option<Pending>) -> (bool, Option<String>) {
        match p {
            Some(p) if self.root(p.session()).is_some() && !self.pending.iter().any(|x| x.id() == p.id()) => {
                self.pending.push(p);
                (true, None)
            }
            _ => (false, None),
        }
    }

    fn remove_pending(&mut self, id: &str) -> (bool, Option<String>) {
        let before = self.pending.len();
        self.pending.retain(|p| p.id() != id);
        (self.pending.len() != before, None)
    }

    /// What a read of one root found: its info, subagents and the family's requests (per
    /// session; a session whose read failed keeps what it had). `complete`: every read worked,
    /// so a family member's request from a session not read is gone too.
    pub fn refreshed(&mut self, root: &str, info: Option<SessionInfo>, children: Vec<SessionInfo>, pending: Vec<(String, Vec<Pending>)>, complete: bool) {
        if !self.roots.iter().any(|r| r == root) {
            return;
        }
        if let Some(info) = info {
            self.info.insert(root.to_owned(), info);
        }
        for c in children {
            self.root_of.insert(c.id.to_string(), root.to_owned());
            self.info.insert(c.id.to_string(), c);
        }
        if complete {
            let (root_of, read) = (&self.root_of, &pending);
            self.pending.retain(|p| root_of.get(p.session()).is_none_or(|r| r != root) || read.iter().any(|(s, _)| s == p.session()));
        }
        for (session, list) in pending {
            self.pending.retain(|p| p.session() != session);
            self.pending.extend(list);
        }
    }

    /// The running sessions as `/api/session/active` lists them.
    pub fn set_running(&mut self, active: Vec<String>) {
        self.running = active.into_iter().filter(|s| self.root_of.contains_key(s)).collect();
    }

    fn family(&self, root: &str) -> Vec<&str> {
        self.root_of.iter().filter(|(_, r)| *r == root).map(|(s, _)| s.as_str()).collect()
    }

    pub fn state(&self, root: &str) -> SessionState {
        let family = self.family(root);
        let waiting = |permission: bool| self.pending.iter().any(|p| family.contains(&p.session()) && matches!(p, Pending::Permission { .. }) == permission);
        if waiting(true) {
            return SessionState::WaitingApproval;
        }
        if waiting(false) {
            return SessionState::WaitingInput;
        }
        if family.iter().any(|s| self.running.contains(*s)) || self.has_job(root) {
            return SessionState::Running;
        }
        let Some(info) = self.info.get(root) else { return SessionState::Idle };
        match info.outcome_str() {
            Some("failed") if info.unread() => SessionState::Failed,
            Some("succeeded") if info.unread() => SessionState::Finished,
            _ => SessionState::Idle,
        }
    }

    pub fn snapshot(&self) -> Vec<LiveSession> {
        self.roots
            .iter()
            .map(|root| {
                let family = self.family(root);
                let info = self.info.get(root);
                LiveSession {
                    id: root.clone(),
                    title: info.map(|i| own_title(&i.title)).unwrap_or_default().to_owned(),
                    directory: info.map(|i| i.directory.to_string()).unwrap_or_default(),
                    state: self.state(root),
                    pending: self.pending.iter().filter(|p| family.contains(&p.session())).cloned().collect(),
                    model: info.and_then(|i| i.model_ref()).filter(|m| !m.id.is_empty()).cloned(),
                    agent: info.map(|i| i.agent.to_string()).unwrap_or_default(),
                    updated: info.map(|i| i.updated).unwrap_or(0),
                    idle: info.and_then(|i| i.idle.get()),
                    busy: info.and_then(|i| i.busy.get()),
                    revert: info.and_then(|i| i.revert()).map(str::to_owned),
                }
            })
            .collect()
    }
}

/// A new session's info from its `session.created` event, as OpenCode Desktop's `apply_created`
/// reads it: V2 sends the session's fields flat with no `time`, so its creation is the event's
/// (`eventCreated`), else now. A run time counted from 0 reads as the years since 1970.
fn created_info(d: &Value) -> SessionInfo {
    let mut info = parse_session(if d["info"].is_object() { &d["info"] } else { d });
    if info.id.is_empty() {
        info.id = d["sessionID"].as_str().unwrap_or("").into();
    }
    if info.created <= 0 {
        info.created = d["eventCreated"].as_i64().filter(|t| *t > 0).unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
    }
    if info.updated <= 0 {
        info.updated = info.created;
    }
    info
}

/// A session's title, unless it's the default OpenCode gives one until it's named
/// ("New session - <created>", "Child session - <created>"), or none.
pub fn own_title(title: &str) -> &str {
    let title = title.trim();
    if title.starts_with("New session - ") || title.starts_with("Child session - ") { "" } else { title }
}

