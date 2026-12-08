//! OpenCode, through its V2 server. `opencode-kit` (opencode-rune's client) finds the local
//! service where OpenCode's own clients look: the registration `opencode serve --service` writes
//! (`~/.local/state/opencode/service.json`: URL and password), else `OPENCODE_SERVER_URL`, else
//! `http://127.0.0.1:4096`. Junction connects to a service that's already running; it doesn't
//! start one.

use std::time::Duration;

use opencode_kit::client::{Prompt, Server, default_server, message_id, session_id};
use opencode_kit::local_service::read_local_service;
use opencode_kit::servers::probe::{self, HttpBase, RequestError};

use opencode_kit::model::{ModelRef, SessionInfo, parse_sessions};
use serde_json::Value;

use crate::model::{AgentSession, Ticket};
use crate::settings::{Checkout, ModelChoice};
use crate::store::FirstPrompt;

/// One probe's budget. The service is local: anything slower is as good as down.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Junction's `junction-ticket` skill, what a ticket's first prompt (`@junction-ticket <url>`)
/// runs. Named apart from a `ticket` skill of the user's own, so both work. Installed in
/// OpenCode's skills folder when the service doesn't list it (`ensure_ticket_skill`).
const TICKET_SKILL: &str = include_str!("../../skills/junction-ticket/SKILL.md");
const TICKET_SKILL_NAME: &str = "junction-ticket";
/// Every `junction-ticket` skill an older Junction shipped, to bring a copy it wrote up to date
/// (`upgrade_ticket_skill`). Add the shipped one to `skills/junction-ticket/past/` and here
/// before changing `skills/junction-ticket/SKILL.md`.
const PAST_TICKET_SKILLS: &[&str] = &[];
/// The skill as older Junctions shipped it, named `ticket`: a copy one wrote, word for word, is
/// removed (`remove_legacy_ticket_skill`), leaving the name to the user's own.
const LEGACY_TICKET_SKILL_NAME: &str = "ticket";
const LEGACY_TICKET_SKILLS: &[&str] = &[include_str!("../../skills/junction-ticket/legacy/1.md"), include_str!("../../skills/junction-ticket/legacy/2.md")];

/// What the last `/api/info` probe found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Connected { version: String, url: String },
    /// The service answered 401: the registration's password (or `OPENCODE_SERVER_PASSWORD`) is wrong.
    Unauthorized { url: String },
    /// Nothing answered as OpenCode there.
    NotRunning { url: String, registered: bool, reason: String },
    /// Junction is starting the service (`opencode_service`).
    Starting,
}

/// The service to talk to: the registered one, else the default address with the environment's
/// password. An explicit `OPENCODE_SERVER_URL` wins over the registration, as in OpenCode's clients.
pub fn endpoint() -> (HttpBase, bool) {
    let explicit = std::env::var("OPENCODE_SERVER_URL").is_ok_and(|v| !v.trim().is_empty());
    if !explicit && let Some(svc) = read_local_service() {
        let http = HttpBase { url: svc.base, password: svc.password };
        return (http, true);
    }
    let password = std::env::var("OPENCODE_SERVER_PASSWORD").ok().filter(|p| !p.trim().is_empty());
    (HttpBase { url: default_server(), password }, false)
}

/// Finds the service and asks it `/api/info`. Blocking: run it off the UI thread.
pub fn check() -> Status {
    let (http, registered) = endpoint();
    status(&http.url, registered, probe::info(&http, PROBE_TIMEOUT))
}

fn status(url: &str, registered: bool, info: Result<probe::ServerInfo, RequestError>) -> Status {
    let url = url.to_owned();
    match info {
        Ok(info) => Status::Connected { version: info.version, url },
        Err(RequestError::Status(401)) => Status::Unauthorized { url },
        Err(e) => {
            let reason = match e {
                RequestError::Transport(_) => "nothing is listening".into(),
                RequestError::Timeout => "it didn't answer in time".into(),
                RequestError::Status(code) => format!("it answered {code}"),
                RequestError::Body(_) => "it doesn't answer as OpenCode".into(),
            };
            Status::NotRunning { url, registered, reason }
        }
    }
}

/// What "Start agent" asks for.
#[derive(Clone, Debug)]
pub struct StartRequest {
    /// None: a standalone session, on no ticket.
    pub ticket: Option<Ticket>,
    pub checkout: Checkout,
    /// Work in a new worktree made from the checkout instead of the checkout itself.
    pub worktree: bool,
    /// The user's own notes for the agent, possibly empty. A standalone session's first prompt,
    /// as typed: empty, the session starts with none.
    pub instructions: String,
    /// None: the service's default.
    pub model: Option<ModelChoice>,
    /// Files attached in the dialog: inline (images, PDFs) and by path.
    pub files: Vec<opencode_kit::model::Attachment>,
    pub paths: Vec<opencode_kit::client::PathAttachment>,
}

/// A model the service offers.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelOption {
    pub choice: ModelChoice,
    pub name: String,
    /// Its provider's name (`/api/provider`), else the provider's id.
    pub group: String,
    /// Shown unless Settings › Models says otherwise: OpenCode Desktop's default list, each
    /// provider's newest models, OpenCode's free ones and ones with no release date.
    pub shown_by_default: bool,
}

impl ModelOption {
    /// Its key in `Settings::model_visibility`: `provider/id`.
    pub fn key(&self) -> String {
        format!("{}/{}", self.choice.provider, self.choice.id)
    }

    /// Whether the Start agent dialog offers it: as Settings › Models switched it, else by default.
    pub fn shown(&self, visibility: &std::collections::BTreeMap<String, bool>) -> bool {
        visibility.get(&self.key()).copied().unwrap_or(self.shown_by_default)
    }
}

/// The service's chat models, and the one last used in OpenCode's own apps.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Models {
    pub list: Vec<ModelOption>,
    pub recent: Option<ModelChoice>,
    /// What the chat's model picker loads (`chat::load_catalog`).
    pub catalog: Catalog,
}

/// The service's lists as it sent them, for session-view's model picker: `/api/model` (chat
/// models only), `/api/provider`, `/api/agent`, `/api/config`, and OpenCode's own apps' model
/// prefs (`model.json`: favourites, recent picks, efforts).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Catalog {
    pub models: Value,
    pub providers: Value,
    pub agents: Value,
    pub config: Value,
    pub prefs: Value,
}

impl Models {
    pub fn has(&self, m: &ModelChoice) -> bool {
        self.list.iter().any(|o| o.choice == *m)
    }

    /// Only the models Settings › Models shows.
    pub fn shown(&self, visibility: &std::collections::BTreeMap<String, bool>) -> Models {
        Models { list: self.list.iter().filter(|m| m.shown(visibility)).cloned().collect(), recent: self.recent.clone(), catalog: Catalog::default() }
    }

    /// What a new start preselects: the model Junction last started with, else the one
    /// OpenCode last used, when the service still offers it.
    pub fn default_for(&self, remembered: Option<&ModelChoice>) -> Option<ModelChoice> {
        remembered.into_iter().chain(self.recent.as_ref()).find(|m| self.has(m)).cloned()
    }
}

/// `GET /api/model`, enabled ones only, plus OpenCode's recent model. Blocking.
///
/// A service that has sat idle can answer its first listing with no models while it reloads its
/// catalogue (seen on 2.4.3); an empty list is asked for again for a few seconds before it's
/// believed.
pub fn models() -> Result<Models, String> {
    let (server, _) = connect()?;
    let mut list = Vec::new();
    let mut catalog = Catalog::default();
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(750));
        }
        let v = server.get("/api/model").map_err(|e| format!("listing models: {e}"))?;
        // Only for the providers' names: without them the groups go by id.
        let providers = server.get("/api/provider").unwrap_or_default();
        list = parse_models(&v, &providers);
        catalog.models = Value::Array(chat_models(&v));
        catalog.providers = data(providers);
        if !list.is_empty() {
            break;
        }
    }
    // The chat's picker only: without them it goes by the session's model and Desktop's order.
    catalog.agents = server.get("/api/agent").map(data).unwrap_or_default();
    catalog.config = server.get("/api/config").unwrap_or_default();
    let prefs = std::fs::read_to_string(state_dir().join("opencode/model.json")).ok();
    let recent = prefs.as_deref().and_then(recent_model);
    catalog.prefs = prefs.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    Ok(Models { list, recent, catalog })
}

/// A list response's items: its `data`, or the whole of it.
fn data(v: Value) -> Value {
    match v {
        Value::Object(mut o) if o.contains_key("data") => o.remove("data").unwrap_or_default(),
        v => v,
    }
}

/// `/api/model`'s chat models (an image or embedding model can't run a session).
fn chat_models(v: &Value) -> Vec<Value> {
    let items = v.get("data").unwrap_or(v).as_array().cloned().unwrap_or_default();
    items.into_iter().filter(|m| m["type"].as_str().is_none_or(|t| t == "chat")).collect()
}

/// The enabled chat models, by provider in the service's order (so the menu's groups don't
/// repeat), the service's order (newest first) within one. Read through session-view's model
/// picker, as OpenCode Desktop's: its names, its provider names, and which it lists by default;
/// deprecated models are left out.
fn parse_models(v: &Value, providers: &Value) -> Vec<ModelOption> {
    let chat = chat_models(v);
    let mut picker = session_view::pickers::Pickers::default();
    picker.load_providers(providers.get("data").unwrap_or(providers));
    picker.load_models(&Value::Array(chat));
    let order = |provider: &str| picker.provider_order.iter().position(|p| p == provider).unwrap_or(usize::MAX);
    let mut list: Vec<ModelOption> = picker
        .models
        .iter()
        .map(|m| ModelOption {
            choice: ModelChoice { provider: m.provider.clone(), id: m.id.clone() },
            name: m.name.clone(),
            group: m.group.clone(),
            shown_by_default: !m.hidden,
        })
        .collect();
    list.sort_by(|a, b| order(&a.choice.provider).cmp(&order(&b.choice.provider)).then_with(|| a.choice.provider.cmp(&b.choice.provider)));
    list
}

/// The first of `model.json`'s `recent`, where OpenCode's apps keep the models last picked.
fn recent_model(text: &str) -> Option<ModelChoice> {
    let v: Value = serde_json::from_str(text).ok()?;
    let m = v["recent"].as_array()?.first()?;
    Some(ModelChoice { provider: m["providerID"].as_str()?.to_owned(), id: m["modelID"].as_str()?.to_owned() })
}

/// OpenCode's state folder's parent: `XDG_STATE_HOME`, else `~/.local/state`.
fn state_dir() -> std::path::PathBuf {
    match std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => dir.into(),
        None => std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default().join(".local/state"),
    }
}

/// A session that exists on the service, its first prompt not sent yet.
pub struct Created {
    pub server: Server,
    pub session: AgentSession,
    pub prompt: FirstPrompt,
    /// The worktree made for it, as (project id, directory): removed if the start goes no further.
    pub worktree: Option<(String, String)>,
}

impl Created {
    /// Undoes the start: the session goes, and the worktree made for it.
    pub fn discard(&self) {
        if let Err(e) = self.server.delete_session(&self.session.id) {
            crate::log::error(format_args!("removing unrecorded session {}: {e}", self.session.id));
        }
        if let Some((project, dir)) = &self.worktree {
            remove_worktree(&self.server, project, dir);
        }
    }
}

fn remove_worktree(server: &Server, project: &str, dir: &str) {
    if let Err(e) = server.remove_worktree(project, dir) {
        crate::log::error(format_args!("removing the worktree {dir}: {e}"));
    }
}

/// The longest worktree name `worktree_name` makes, so the folder reads at a glance.
const WORKTREE_NAME_MAX: usize = 40;

/// A worktree's name for the work it's made for, as OpenCode's TUI slugs a typed one: the ticket's
/// key and summary ("lum-268-tag-catalog-hide-archived-tags"), else the prompt's first line. Whole
/// words up to `WORKTREE_NAME_MAX`. None when there's nothing to name it by: OpenCode picks one.
pub(crate) fn worktree_name(ticket: Option<&Ticket>, instructions: &str) -> Option<String> {
    let source = match ticket {
        Some(t) => format!("{} {}", t.key, t.summary),
        None => instructions.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().to_owned(),
    };
    let words = source.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let mut name = String::new();
    for w in words {
        let next = if name.is_empty() { w } else { format!("{name}-{w}") };
        if next.len() > WORKTREE_NAME_MAX {
            if name.is_empty() {
                name = next[..WORKTREE_NAME_MAX].to_owned();
            }
            break;
        }
        name = next;
    }
    Some(name).filter(|n| !n.is_empty())
}

/// `POST /api/worktree` with a name, which opencode-kit's `Server::create_worktree` doesn't send:
/// a new worktree of `project` from the checkout `from`, in a folder named `name` (OpenCode adds
/// "-2" and on when it's taken; None, OpenCode picks a random one). Waits up to ten minutes, as
/// the server runs the project's setup script before it answers. Returns its directory.
fn create_worktree(project: &str, from: &str, name: Option<&str>) -> Result<String, String> {
    let (http, _) = endpoint();
    let mut body = serde_json::json!({ "projectID": project, "from": from });
    if let Some(n) = name {
        body["name"] = n.into();
    }
    let client = reqwest::Client::builder().connect_timeout(PROBE_TIMEOUT).timeout(Duration::from_secs(600)).build().map_err(|e| e.to_string())?;
    let mut request = client.post(format!("{}/api/worktree", http.url.trim_end_matches('/'))).json(&body);
    if let Some(p) = &http.password {
        request = request.basic_auth("opencode", Some(p.trim()));
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    let v: Value = rt.block_on(async {
        let answer = request.send().await.map_err(|e| e.to_string())?;
        let status = answer.status();
        let text = answer.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("OpenCode answered {status}: {}", text.trim()));
        }
        serde_json::from_str(&text).map_err(|_| format!("OpenCode answered {status} without JSON"))
    })?;
    v.get("data").unwrap_or(&v)["directory"].as_str().map(str::to_owned).ok_or_else(|| "no directory in OpenCode's reply".to_owned())
}

/// The service as a client, and its host (the session's service identity).
pub(crate) fn connect() -> Result<(Server, String), String> {
    let (http, _) = endpoint();
    let info = probe::info(&http, PROBE_TIMEOUT).map_err(|e| match e {
        RequestError::Status(401) => "OpenCode refused the password in its registration".to_owned(),
        _ => format!("OpenCode isn't answering at {}", http.url),
    })?;
    Ok((server(&http), info.hostname.unwrap_or_else(|| "local".into())))
}

/// A client for the service at `http`, with its password when it has one.
pub fn server(http: &HttpBase) -> Server {
    let server = Server::anonymous(&http.url);
    match http.password.as_deref() {
        Some(p) => server.with_password(p),
        None => server,
    }
}

/// Makes the worktree (when asked) and the session, titled after the ticket. Blocking; a
/// worktree waits for the project's setup script, up to ten minutes.
pub fn create(req: &StartRequest, now: i64) -> Result<Created, String> {
    let (server, service) = connect()?;
    let worktree = if req.worktree {
        let location = server.resolve_location(&req.checkout.path).map_err(|e| format!("opening {}: {e}", req.checkout.path))?;
        let name = worktree_name(req.ticket.as_ref(), &req.instructions);
        let dir = create_worktree(&location.project_id, &location.directory, name.as_deref()).map_err(|e| format!("making a worktree: {e}"))?;
        Some((location.project_id, dir))
    } else {
        None
    };
    let directory = worktree.as_ref().map_or_else(|| req.checkout.path.clone(), |(_, dir)| dir.clone());
    let id = session_id();
    let model = req.model.as_ref().map(|m| ModelRef { id: m.id.clone(), provider: m.provider.clone(), variant: String::new() });
    if let Err(e) = server.create_session_as(&id, &directory, None, model.as_ref()) {
        // A worktree no session works in would be left behind.
        if let Some((project, dir)) = &worktree {
            remove_worktree(&server, project, dir);
        }
        return Err(format!("creating the session: {e}"));
    }
    // A ticket's session is titled after the ticket, for finding it in OpenCode's own lists (a
    // session without one still works). A standalone one keeps OpenCode's default title, so the
    // service names it from the first prompt as it runs (OpenCode titles only sessions with the
    // default one); Junction records the prompt's first line until then (`LiveSession::title`).
    let title = match &req.ticket {
        Some(t) => {
            let title = format!("{}: {}", t.key, t.summary);
            if let Err(e) = server.rename_session(&id, &title) {
                crate::log::error(format_args!("naming session {id}: {e}"));
            }
            title
        }
        None => standalone_title(&req.instructions, &req.checkout),
    };
    let session = AgentSession {
        id,
        ticket_key: req.ticket.as_ref().map(|t| t.key.clone()).unwrap_or_default(),
        service,
        checkout: req.checkout.name.clone(),
        directory: directory.clone(),
        worktree: req.worktree,
        title,
        created_at: now,
        sent: false,
        error: None,
        role: Default::default(),
    };
    let text = match &req.ticket {
        Some(t) => {
            ensure_ticket_skill(&server, &directory);
            ticket_prompt(t, &req.instructions)
        }
        None => req.instructions.trim().to_owned(),
    };
    let prompt = FirstPrompt { text, message_id: message_id(), files: req.files.clone(), paths: req.paths.clone() };
    Ok(Created { server, session, prompt, worktree })
}

/// The service's sessions someone could connect to a ticket: top-level and not archived, most
/// recently updated first. Blocking.
pub fn sessions() -> Result<Vec<SessionInfo>, String> {
    let (server, _) = connect()?;
    let v = server.get("/api/session?limit=200&order=desc").map_err(|e| format!("listing sessions: {e}"))?;
    let mut list: Vec<SessionInfo> = parse_sessions(&v).into_iter().filter(|s| s.parent.is_none() && s.archived.is_none()).collect();
    list.sort_by_key(|s| std::cmp::Reverse(s.updated));
    Ok(list)
}

/// What "Connect existing session" asks for.
#[derive(Clone, Debug)]
pub struct ConnectRequest {
    /// Empty: recorded standalone, on no ticket.
    pub ticket_key: String,
    pub session: SessionInfo,
    /// Settings' checkouts, to name the one the session works in.
    pub checkouts: Vec<Checkout>,
}

/// A session made elsewhere, as Junction records it under a ticket: on this service, in the
/// checkout (or a worktree of it) its folder belongs to. Blocking.
pub fn existing(req: &ConnectRequest, now: i64) -> Result<AgentSession, String> {
    let (_, service) = connect()?;
    let s = &req.session;
    let (checkout, worktree) = checkout_of(&s.directory, &req.checkouts);
    let title = match (s.title.trim().is_empty(), req.ticket_key.is_empty()) {
        (false, _) => s.title.clone(),
        (true, false) => format!("{}: session {}", req.ticket_key, s.id),
        (true, true) => format!("Session {}", s.id),
    };
    Ok(AgentSession {
        id: s.id.clone(),
        ticket_key: req.ticket_key.clone(),
        service,
        checkout,
        directory: s.directory.clone(),
        worktree,
        title,
        created_at: now,
        sent: true,
        error: None,
        role: Default::default(),
    })
}

/// The checkout a folder is, is in, or is a worktree of (a worktree's `.git` is a file naming
/// its main repository's `.git/worktrees/<name>`), and whether it's a worktree. A folder no
/// checkout claims goes by its own name.
pub(crate) fn checkout_of(directory: &str, checkouts: &[Checkout]) -> (String, bool) {
    use std::path::Path;
    let gitdir = std::fs::read_to_string(Path::new(directory).join(".git")).ok();
    let main = gitdir.as_deref().and_then(|t| t.trim().strip_prefix("gitdir:")).and_then(|g| g.trim().split("/.git/worktrees/").next()).map(str::to_owned);
    let worktree = main.is_some();
    let root = main.unwrap_or_else(|| directory.to_owned());
    let root = Path::new(&root);
    let found = checkouts.iter().find(|c| Path::new(&c.path) == root).or_else(|| checkouts.iter().find(|c| root.starts_with(&c.path)));
    let name = found.map(|c| c.name.clone()).unwrap_or_else(|| root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| directory.to_owned()));
    (name, worktree)
}

/// Sends a session's first prompt, after Junction's briefing (`commit_tool::send_briefing`, for
/// the session's folder `dir`), which the chat doesn't show. Sending it again uses the same
/// message ids. Its files go as the chat's do: inline ones in the prompt, by-path ones as
/// `Attached file:` lines the server reads.
pub fn send_first(server: &Server, session: &str, dir: &str, prompt: &FirstPrompt) -> Result<(), String> {
    super::commit_tool::send_briefing(server, session, &prompt.message_id, std::path::Path::new(dir))?;
    let p = Prompt {
        id: Some(prompt.message_id.clone()),
        text: opencode_kit::prompt::path_lines(&prompt.text, &prompt.paths),
        display_text: Some(prompt.text.clone()),
        files: opencode_kit::prompt::attachment_inputs(&prompt.files),
        attachments: prompt.paths.clone(),
        skills: ticket_skill_input(server, &prompt.text).into_iter().collect(),
        ..Prompt::default()
    };
    server.send(session, &p).map(|_| ()).map_err(|e| e.to_string())
}

/// `send_first` to a recorded session, connecting first.
pub fn resend_first(session: &str, dir: &str, prompt: &FirstPrompt) -> Result<(), String> {
    let (server, _) = connect()?;
    send_first(&server, session, dir, prompt)
}

/// Renames a session on the service, connecting first. Blocking.
pub fn rename(session: &str, title: &str) -> Result<(), String> {
    let (server, _) = connect()?;
    server.rename_session(session, title).map_err(|e| e.to_string())
}

/// Deletes a session on the service, with its messages. One the service no longer has counts as
/// deleted. Its worktree, if it had one, stays. Only the live tests clean up with it: Junction
/// itself only disconnects sessions.
#[cfg(test)]
pub fn delete_session(session: &str) -> Result<(), String> {
    let (server, _) = connect()?;
    match server.delete_session(session) {
        Ok(()) => Ok(()),
        Err(e) if matches!(e.kind, opencode_kit::wire_error::WireKind::Status { status: 404, .. }) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// A standalone session's title until OpenCode names it: its prompt's first line (cut at
/// `TITLE_CHARS`), else the checkout's name.
pub fn standalone_title(prompt: &str, checkout: &Checkout) -> String {
    match prompt.lines().map(str::trim).find(|l| !l.is_empty()) {
        Some(line) if line.chars().count() > TITLE_CHARS => format!("{}…", line.chars().take(TITLE_CHARS - 1).collect::<String>().trim_end()),
        Some(line) => line.to_owned(),
        None => format!("{} session", checkout.name),
    }
}

/// A standalone session's title at most.
const TITLE_CHARS: usize = 60;

/// A ticket's first prompt: `@junction-ticket <url>` (the key when the ticket has no URL), then
/// the user's notes, which the skill takes as their own understanding. `@` mentions a skill in
/// OpenCode; `/` would name a command, which `junction-ticket` isn't.
pub fn ticket_prompt(ticket: &Ticket, instructions: &str) -> String {
    let target = if ticket.url.is_empty() { &ticket.key } else { &ticket.url };
    let mut text = format!("@{TICKET_SKILL_NAME} {target}");
    let notes = instructions.trim();
    if !notes.is_empty() {
        text.push_str("\n\n");
        text.push_str(notes);
    }
    text
}

/// The `junction-ticket` skill the service has for `directory`, if any.
fn ticket_skill(server: &Server, directory: Option<&str>) -> Option<opencode_kit::model::SkillInfo> {
    match server.list_skills(directory) {
        Ok(opencode_kit::client::PluginEndpoint::Supported(list)) => list.into_iter().find(|s| s.name == TICKET_SKILL_NAME),
        _ => None,
    }
}

/// Makes sure the service has the `junction-ticket` skill for `directory`, written to OpenCode's
/// skills folder (never over a file there). The service watches that folder; this waits a few
/// seconds for it to list the skill.
fn ensure_ticket_skill(server: &Server, directory: &str) {
    let skills = config_dir().join("skills");
    remove_legacy_ticket_skill(&skills.join(LEGACY_TICKET_SKILL_NAME));
    let path = skills.join(TICKET_SKILL_NAME).join("SKILL.md");
    upgrade_ticket_skill(&path, PAST_TICKET_SKILLS);
    if ticket_skill(server, Some(directory)).is_some() {
        return;
    }
    if !path.exists() {
        let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, TICKET_SKILL));
        if let Err(e) = written {
            return crate::log::error(format_args!("installing the ticket skill at {}: {e}", path.display()));
        }
    }
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(500));
        if ticket_skill(server, Some(directory)).is_some() {
            return;
        }
    }
    crate::log::error(format_args!("OpenCode doesn't list the ticket skill at {}", path.display()));
}

/// Brings the `junction-ticket` skill at `path` up to Junction's when it's one an older Junction
/// wrote, word for word (`past`: `PAST_TICKET_SKILLS`). One the user edited stays as it is.
fn upgrade_ticket_skill(path: &std::path::Path, past: &[&str]) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    if text != TICKET_SKILL && past.contains(&text.as_str())
        && let Err(e) = std::fs::write(path, TICKET_SKILL)
    {
        crate::log::error(format_args!("updating the ticket skill at {}: {e}", path.display()));
    }
}

/// Removes the skill folder `dir` (OpenCode's `skills/ticket`) when its `SKILL.md` is one an older
/// Junction wrote there, word for word, and nothing else is in it. A `ticket` skill the user
/// wrote or edited stays.
fn remove_legacy_ticket_skill(dir: &std::path::Path) {
    let path = dir.join("SKILL.md");
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    if !LEGACY_TICKET_SKILLS.contains(&text.as_str()) {
        return;
    }
    let alone = std::fs::read_dir(dir).map(|entries| entries.count() == 1).unwrap_or(false);
    let removed = if alone { std::fs::remove_dir_all(dir) } else { std::fs::remove_file(&path) };
    if let Err(e) = removed {
        crate::log::error(format_args!("removing the old ticket skill at {}: {e}", path.display()));
    }
}

/// The `junction-ticket` skill, attached to a first prompt that runs it, so the agent gets its
/// steps without looking for them. None when the service has no such skill: the server would
/// refuse the prompt.
fn ticket_skill_input(server: &Server, text: &str) -> Option<opencode_kit::prompt::SkillInput> {
    let mention = ticket_mention(text)?;
    let skill = ticket_skill(server, None)?;
    Some(opencode_kit::prompt::SkillInput { id: skill.id, name: skill.name, mention })
}

/// Whether `text` runs the `junction-ticket` skill, and its `@junction-ticket` mention. A prompt
/// recorded by an older Junction, led by `@ticket` or `/ticket`, still runs it, with no mention.
fn ticket_mention(text: &str) -> Option<Option<opencode_kit::prompt::Mention>> {
    let mention = format!("@{TICKET_SKILL_NAME}");
    match text.split_whitespace().next() {
        Some(first) if first == mention && text.starts_with(&mention) => {
            Some(Some(opencode_kit::prompt::Mention { start: 0, end: mention.encode_utf16().count(), text: mention }))
        }
        Some(first) if first.strip_prefix(['@', '/']) == Some(LEGACY_TICKET_SKILL_NAME) => Some(None),
        _ => None,
    }
}

/// OpenCode's config folder: `XDG_CONFIG_HOME/opencode`, else `~/.config/opencode`.
fn config_dir() -> std::path::PathBuf {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => dir.into(),
        None => std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default().join(".config"),
    };
    base.join("opencode")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(provider: &str, id: &str) -> ModelChoice {
        ModelChoice { provider: provider.into(), id: id.into() }
    }

    #[test]
    fn a_standalone_session_is_titled_by_its_prompt() {
        let junction = Checkout { name: "junction".into(), path: "/w/junction".into() };
        assert_eq!(standalone_title("\n  Add a copy button to the env row\nthen test it", &junction), "Add a copy button to the env row");
        assert_eq!(standalone_title("", &junction), "junction session");
        let long = "x".repeat(80);
        let title = standalone_title(&long, &junction);
        assert_eq!(title.chars().count(), TITLE_CHARS);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn a_worktree_is_named_for_its_ticket_or_prompt() {
        let mut t = crate::model::ticket("LUM-268", "In Progress", "indeterminate");
        t.summary = "Tag catalog: hide archived tags from the bulk-apply menu".into();
        assert_eq!(worktree_name(Some(&t), "ignored").as_deref(), Some("lum-268-tag-catalog-hide-archived-tags"), "whole words, up to 40 characters");
        assert_eq!(worktree_name(None, "\n  Add a copy-link button, beside the env's Open\nthen test").as_deref(), Some("add-a-copy-link-button-beside-the-env-s"));
        assert_eq!(worktree_name(None, &"x".repeat(60)).map(|n| n.len()), Some(WORKTREE_NAME_MAX), "one long word is cut");
        assert_eq!(worktree_name(None, "  "), None, "OpenCode picks one");
    }

    #[test]
    fn models_list_enabled_chat_models() {
        let v = serde_json::json!({"data": [
            {"id": "gpt-6.2-sol", "providerID": "openai", "name": "GPT-6.2 Sol", "type": "chat", "enabled": true},
            {"id": "opus", "providerID": "claude-agent", "name": "Opus"},
            {"id": "old", "providerID": "openai", "name": "Old", "enabled": false},
            {"id": "whisper", "providerID": "openai", "name": "Whisper", "type": "voice"},
            {"id": "gpt-5.5", "providerID": "openai", "name": "GPT-5.5"},
        ]});
        let names: Vec<String> = parse_models(&v, &Value::Null).into_iter().map(|m| m.name).collect();
        assert_eq!(names, ["Opus", "GPT-6.2 Sol", "GPT-5.5"], "grouped by provider, newest first within one");
    }

    #[test]
    fn models_take_their_providers_names_and_order_and_desktops_default_list() {
        let day = 24 * 3600 * 1000;
        let now = chrono::Utc::now().timestamp_millis();
        let v = serde_json::json!({"data": [
            {"id": "gpt-6.2-sol", "providerID": "openai", "name": "GPT-6.2 Sol", "family": "gpt-sol", "time": {"released": now - 10 * day}},
            {"id": "gpt-6.1-sol", "providerID": "openai", "name": "GPT-6.1 Sol", "family": "gpt-sol", "time": {"released": now - 40 * day}},
            {"id": "gpt-4", "providerID": "openai", "name": "GPT-4", "family": "gpt", "time": {"released": now - 900 * day}},
            {"id": "big-pickle", "providerID": "opencode", "name": "Big Pickle", "cost": [{"input": 0, "output": 0}], "time": {"released": now - 900 * day}},
            {"id": "gone", "providerID": "openai", "name": "Gone", "status": "deprecated"},
        ]});
        let providers = serde_json::json!({"data": [{"id": "opencode", "name": "OpenCode"}, {"id": "openai", "name": "OpenAI"}]});
        let list = parse_models(&v, &providers);
        let rows: Vec<(&str, &str, bool)> = list.iter().map(|m| (m.group.as_str(), m.choice.id.as_str(), m.shown_by_default)).collect();
        assert_eq!(
            rows,
            [("OpenCode", "big-pickle", true), ("OpenAI", "gpt-6.2-sol", true), ("OpenAI", "gpt-6.1-sol", false), ("OpenAI", "gpt-4", false)],
            "the providers' order; a family's newest and the free ones shown; deprecated ones gone"
        );
        let mut visibility = std::collections::BTreeMap::new();
        visibility.insert("openai/gpt-4".to_owned(), true);
        visibility.insert("opencode/big-pickle".to_owned(), false);
        let shown: Vec<&str> = list.iter().filter(|m| m.shown(&visibility)).map(|m| m.choice.id.as_str()).collect();
        assert_eq!(shown, ["gpt-6.2-sol", "gpt-4"], "Settings › Models' switches win");
    }

    #[test]
    fn the_recent_model_is_the_first_in_model_json() {
        let text = r#"{"recent":[{"providerID":"openai","modelID":"gpt-6.2-sol"},{"providerID":"openai","modelID":"gpt-5.5"}]}"#;
        assert_eq!(recent_model(text), Some(choice("openai", "gpt-6.2-sol")));
        assert_eq!(recent_model(r#"{"recent":[]}"#), None);
        assert_eq!(recent_model("nope"), None);
    }

    #[test]
    fn the_default_is_the_remembered_model_then_the_recent_one_when_offered() {
        let option = |c: ModelChoice| ModelOption { name: c.id.clone(), group: c.provider.clone(), shown_by_default: true, choice: c };
        let models = Models { list: vec![option(choice("openai", "sol")), option(choice("claude-agent", "opus"))], recent: Some(choice("openai", "sol")), catalog: Catalog::default() };
        assert_eq!(models.default_for(Some(&choice("claude-agent", "opus"))), Some(choice("claude-agent", "opus")));
        assert_eq!(models.default_for(Some(&choice("openai", "gone"))), Some(choice("openai", "sol")), "a remembered model no longer offered");
        assert_eq!(models.default_for(None), Some(choice("openai", "sol")));
        let none = Models { recent: Some(choice("openai", "gone")), ..models };
        assert_eq!(none.default_for(None), None, "never a model the service doesn't offer");
    }

    #[test]
    fn the_ticket_prompt_runs_the_ticket_skill_with_the_notes() {
        let mut t = crate::model::ticket("ENROLY-7", "In Progress", "In Progress");
        t.url = "https://enroly.atlassian.net/browse/ENROLY-7".into();
        let p = ticket_prompt(&t, "  start with the tag service  ");
        assert_eq!(p, "@junction-ticket https://enroly.atlassian.net/browse/ENROLY-7\n\nstart with the tag service");
        assert_eq!(ticket_prompt(&t, " "), "@junction-ticket https://enroly.atlassian.net/browse/ENROLY-7");
        t.url = String::new();
        assert_eq!(ticket_prompt(&t, ""), "@junction-ticket ENROLY-7", "no URL: the key");
    }

    #[test]
    fn the_ticket_prompt_mentions_the_ticket_skill() {
        let m = ticket_mention("@junction-ticket ENROLY-7").expect("runs the skill").expect("a mention");
        assert_eq!((m.start, m.end, m.text.as_str()), (0, 16, "@junction-ticket"));
        assert_eq!(ticket_mention("@ticket ENROLY-7"), Some(None), "an older Junction's prompt runs it, unmentioned");
        assert_eq!(ticket_mention("/ticket ENROLY-7"), Some(None), "an older Junction's prompt runs it, unmentioned");
        assert_eq!(ticket_mention("@tickets ENROLY-7"), None);
        assert_eq!(ticket_mention("@junction-tickets ENROLY-7"), None);
        assert_eq!(ticket_mention("look at ENROLY-7"), None);
    }

    #[test]
    fn junctions_ticket_skill_is_named_junction_ticket() {
        assert!(TICKET_SKILL.starts_with(&format!("---\nname: {TICKET_SKILL_NAME}\n")), "{TICKET_SKILL}");
        assert!(TICKET_SKILL.contains("session_context"), "it reads the ticket through Junction");
        assert!(!PAST_TICKET_SKILLS.contains(&TICKET_SKILL), "a changed skill is a new one");
        for legacy in LEGACY_TICKET_SKILLS {
            assert!(legacy.starts_with(&format!("---\nname: {LEGACY_TICKET_SKILL_NAME}\n")), "{legacy}");
        }
    }

    #[test]
    fn a_ticket_skill_an_older_junction_wrote_is_brought_up_to_date() {
        let dir = std::env::temp_dir().join(format!("junction-ticket-skill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (old, mine) = (dir.join("old.md"), dir.join("mine.md"));
        let past = "---\nname: junction-ticket\n---\n\nAn older one.\n";
        std::fs::write(&old, past).unwrap();
        std::fs::write(&mine, format!("{past}\nMy own step.\n")).unwrap();
        // A made-up past one: `PAST_TICKET_SKILLS` is empty until a shipped one changes.
        for path in [&old, &mine, &dir.join("missing.md")] {
            upgrade_ticket_skill(path, &[past]);
        }
        assert_eq!(std::fs::read_to_string(&old).unwrap(), TICKET_SKILL);
        assert!(std::fs::read_to_string(&mine).unwrap().ends_with("My own step.\n"), "an edited one stays");
        assert!(!dir.join("missing.md").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_ticket_skill_an_older_junction_wrote_is_removed() {
        let root = std::env::temp_dir().join(format!("junction-legacy-ticket-skill-{}", std::process::id()));
        let (old, extra, mine) = (root.join("old"), root.join("extra"), root.join("mine"));
        for d in [&old, &extra, &mine] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(old.join("SKILL.md"), LEGACY_TICKET_SKILLS[1]).unwrap();
        std::fs::write(extra.join("SKILL.md"), LEGACY_TICKET_SKILLS[0]).unwrap();
        std::fs::write(extra.join("notes.md"), "mine").unwrap();
        std::fs::write(mine.join("SKILL.md"), format!("{}\nMy own step.\n", LEGACY_TICKET_SKILLS[1])).unwrap();
        for d in [&old, &extra, &mine, &root.join("missing")] {
            remove_legacy_ticket_skill(d);
        }
        assert!(!old.exists(), "Junction's copy goes with its folder");
        assert!(!extra.join("SKILL.md").exists() && extra.join("notes.md").exists(), "the user's files stay");
        assert!(std::fs::read_to_string(mine.join("SKILL.md")).unwrap().ends_with("My own step.\n"), "an edited one stays");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_existing_sessions_folder_names_its_checkout() {
        let root = std::env::temp_dir().join(format!("junction-checkout-of-{}", std::process::id()));
        let (main, wt, other) = (root.join("lumen"), root.join("wt/brave-otter"), root.join("elsewhere"));
        for d in [&main, &wt, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(wt.join(".git"), format!("gitdir: {}/.git/worktrees/brave-otter\n", main.display())).unwrap();
        let checkouts = [Checkout { name: "lumen".into(), path: main.display().to_string() }];
        let of = |p: &std::path::Path| checkout_of(&p.display().to_string(), &checkouts);
        assert_eq!(of(&main), ("lumen".into(), false));
        assert_eq!(of(&main.join("packages/tags")), ("lumen".into(), false), "a folder inside a checkout");
        assert_eq!(of(&wt), ("lumen".into(), true), "a worktree of a checkout");
        assert_eq!(of(&other), ("elsewhere".into(), false), "no checkout: the folder's own name");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn maps_probe_answers() {
        let ok = probe::ServerInfo { version: "2.4.3".into(), ..Default::default() };
        assert_eq!(status("http://127.0.0.1:4096", true, Ok(ok)), Status::Connected { version: "2.4.3".into(), url: "http://127.0.0.1:4096".into() });
        assert_eq!(status("u", true, Err(RequestError::Status(401))), Status::Unauthorized { url: "u".into() });
        assert!(matches!(status("u", false, Err(RequestError::Transport("refused".into()))), Status::NotRunning { registered: false, .. }));
    }

    /// Creates and titles a session in this repository, then deletes it without prompting it
    /// (no agent runs). Needs a running service: `cargo test live_create -- --ignored`.
    #[test]
    #[ignore]
    fn live_create_session() {
        let mut ticket = crate::model::ticket("ENROLY-1", "To Do", "To Do");
        ticket.summary = "Junction live test".into();
        let req = StartRequest { ticket: Some(ticket), checkout: Checkout::at(env!("CARGO_MANIFEST_DIR")), worktree: false, instructions: String::new(), model: None, files: Vec::new(), paths: Vec::new() };
        let created = create(&req, 0).unwrap();
        let id = &created.session.id;
        let info = created.server.get(&format!("/api/session/{id}"));
        delete_session(id).unwrap();
        delete_session(id).expect("a session already gone counts as deleted");
        let info = info.unwrap();
        let info = info.get("data").unwrap_or(&info);
        assert_eq!(info["title"], "ENROLY-1: Junction live test");
        assert_eq!(info["location"]["directory"].as_str().or(info["directory"].as_str()), Some(env!("CARGO_MANIFEST_DIR")), "{info}");
        assert!(created.prompt.text.contains("ENROLY-1"));
        assert!(created.prompt.message_id.starts_with("msg_"));
    }

    /// Makes a named worktree of a scratch repository, then removes both (no session, no agent).
    /// Needs a running service: `cargo test live_worktree -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_worktree_takes_its_name() {
        let repo = std::env::temp_dir().join(format!("junction-live-worktree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("README.md"), "# scratch\n").unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success(), "git {args:?}");
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["-c", "user.name=junction", "-c", "user.email=junction@localhost", "commit", "-qm", "scratch"]);
        let repo = repo.canonicalize().unwrap();
        let (server, _) = connect().unwrap();
        let location = server.resolve_location(repo.to_str().unwrap()).unwrap();
        let made = create_worktree(&location.project_id, &location.directory, Some("lum-268-named-worktree"));
        if let Ok(dir) = &made {
            println!("worktree {dir}");
            remove_worktree(&server, &location.project_id, dir);
            if let Some(parent) = std::path::Path::new(dir).parent() {
                let _ = std::fs::remove_dir(parent);
            }
        }
        let _ = std::fs::remove_dir_all(&repo);
        let dir = made.unwrap();
        assert_eq!(std::path::Path::new(&dir).file_name().unwrap(), "lum-268-named-worktree");
    }

    /// Needs a running service: `cargo test live_models -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_models() {
        let models = models().unwrap();
        for m in &models.list {
            println!("{}  {}/{}  {}", if m.shown_by_default { "shown " } else { "hidden" }, m.choice.provider, m.choice.id, m.name);
        }
        println!("recent: {:?}, default: {:?}", models.recent, models.default_for(None));
        assert!(!models.list.is_empty());
    }

    /// Needs a running service: `cargo test live_opencode -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_opencode() {
        let status = check();
        println!("{status:?}");
        assert!(matches!(status, Status::Connected { .. }), "{status:?}");
    }
}
