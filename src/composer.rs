//! The chat composer's `@` and `/` menus, from OpenCode Desktop's feature crates: `@` lists the
//! session folder's skills and subagents, OpenCode sessions and the server's file search
//! (`opencode-feature-mentions`), `/` the server's commands for the folder
//! (`opencode-feature-composer-input::slash`), and the suggestion machine routes keys and picks
//! between them (`opencode-feature-composer-input::suggestions`), as Desktop's composer does.
//! `State` is their host, as it is session-view's; the searches run on the menus' own threads.

use opencode_feature_composer_input::prompt_history::PromptHistory;
use opencode_feature_composer_input::slash::{self, BuiltinSlashCommand, Slash, SlashHost};
use opencode_feature_composer_input::suggestions::{self, Suggest, SuggestionsHost, machine};
use opencode_feature_mentions::{self as mentions, Mentions, MentionsHost, refs};
use opencode_kit::client::Server;
use opencode_kit::model::SessionInfo;
use rune::{Cx, El, KeyEvent, TextEdit, Tx, Waker};
use session_view::palette::Pal;

use crate::State;

/// The menus' state: what the machine shows, the `@` catalog and searches, the `/` commands.
#[derive(Default)]
pub struct Menus {
    pub suggest: Suggest,
    pub mentions: Mentions,
    refs: refs::Lookups,
    pub slash: Slash,
    /// The prompts sent, which ↑, ↓ and ⇧↑ recall in the composer; kept in the store in a
    /// windowed run (`storage.rs`, `load_prompts`).
    pub prompts: PromptHistory,
    /// The OpenCode service the searches ask, made from its registration (no request).
    server: Option<(String, Server)>,
}

impl Menus {
    /// The searches' answers wake the app.
    pub fn set_waker(&mut self, wake: Waker) {
        self.mentions.set_waker(wake.clone());
        self.slash.set_waker(wake);
    }
}

impl State {
    pub(crate) fn focused_directory(&self) -> String {
        let Some(id) = self.agents.live.focused.as_deref() else { return String::new() };
        self.agents.sessions.iter().find(|a| a.id == id).map(|a| a.directory.clone()).unwrap_or_default()
    }

    /// The service as a client, for the menus' searches: none while OpenCode is off or not live.
    pub(crate) fn menus_server(&self) -> Option<Server> {
        self.agents.live.menus.server.as_ref().map(|(_, s)| s.clone())
    }

    /// Points the menus' client at the registered service (it moves when the service restarts).
    pub fn refresh_menus_server(&mut self) {
        if !self.settings.opencode || !crate::live() {
            self.agents.live.menus.server = None;
            return;
        }
        let (http, _) = crate::sources::opencode::endpoint();
        let key = format!("{}|{}", http.url, http.password.as_deref().unwrap_or(""));
        if self.agents.live.menus.server.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let server = crate::sources::opencode::server(&http);
        self.agents.live.menus.server = Some((key, server));
    }

    /// The composer's keys for the open menu: arrows move, Enter and Tab pick, Escape closes.
    pub fn menus_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        suggestions::suggest_key(self, ev, tx)
    }

    /// ↑ and ↓ recall sent prompts; ⇧↑ in the empty composer lists them.
    pub fn history_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        suggestions::history_key(self, ev, tx)
    }

    /// The draft changed: `@` or a leading `/` opens or narrows its menu.
    pub fn menus_input(&mut self, tx: &mut Tx) {
        suggestions::suggest_input(self, tx);
    }

    /// The highlighted row, for a screen reader.
    pub fn menus_active_option(&self) -> Option<String> {
        mentions::active(self).map(|k| format!("mention-{k}")).or_else(|| slash::slash_active(self).map(|id| format!("command-{id}")))
    }

    /// Whether a menu is open (the composer's other keys wait).
    pub fn menus_open(&self) -> bool {
        let state = &self.agents.live.menus.suggest.state;
        state.context().is_some() || state.commands().is_some()
    }

    /// Closes the menus (a send, a session switch).
    pub fn close_menus(&mut self, tx: &mut Tx) {
        suggestions::suggest(self, machine::Event::Close, tx);
    }

    /// What the draft sends: its text with mentions as the prompt's agents, skills and files,
    /// and a `/command` draft as the command and its arguments.
    pub fn menus_wire(&self) -> (mentions::wire::Wire, Option<(String, String)>) {
        let wire = mentions::mention_wire(self);
        let command = slash::slash_command(self, &wire.text);
        (wire, command)
    }

    /// The searches' answers and the commands' fetch.
    pub fn poll_menus(&mut self, tx: &mut Tx) -> bool {
        let mut changed = suggestions::poll_suggestions(self, tx);
        changed |= slash::poll_commands(self, tx);
        changed |= mentions::poll(self, tx);
        changed
    }
}

/// The open menu over the composer: `@`'s or `/`'s.
pub fn overlays(s: &State, p: &Pal, cx: &Cx<State>) -> Vec<El> {
    mentions::view(s, p, cx).into_iter().chain(slash::commands_view(s, p, cx)).chain(suggestions::history::view(s, p, cx)).collect()
}

/// The menus search the server only while they have one (else Desktop's fixture lists).
impl opencode_kernel::AppEnv for State {
    fn clock(&self) -> f64 {
        self.agents.live.clock
    }
    fn now_ms(&self) -> i64 {
        self.agents.live.now_ms
    }
    fn is_live(&self) -> bool {
        self.agents.live.menus.server.is_some()
    }
    /// A windowed run with a person at it: what posts system notifications.
    fn persists(&self) -> bool {
        crate::live()
    }
    fn waker(&self) -> Option<rune::Waker> {
        self.agents.live.waker.clone()
    }
    /// The session the chat shows: what the menus, the todos and Find are about, or a subagent
    /// opened in its place (`subagents.rs`).
    fn active_session_id(&self) -> Option<&str> {
        self.agents.live.shown()
    }
}
/// The features' failures (a rewind or fork the server refused) show on the chat's error line.
impl opencode_kernel::AppFeedback for State {
    fn toast_fail(&mut self, title: String, description: String) {
        self.chat_error(if description.is_empty() { title } else { format!("{title}: {description}") });
    }
}

impl SuggestionsHost for State {
    fn suggest(&self) -> &Suggest {
        &self.agents.live.menus.suggest
    }
    fn suggest_mut(&mut self) -> &mut Suggest {
        &mut self.agents.live.menus.suggest
    }
    fn composer(&self) -> &TextEdit {
        &self.agents.live.composer
    }
    fn composer_mut(&mut self) -> &mut TextEdit {
        &mut self.agents.live.composer
    }
    fn prompts(&self) -> &PromptHistory {
        &self.agents.live.menus.prompts
    }
    fn has_composer(&self) -> bool {
        self.agents.live.focused.is_some()
    }
    /// The model dialog or effort menu takes the arrows while open.
    fn history_key_blocked(&self) -> bool {
        self.agents.live.pickers.open().is_some()
    }
    fn mention_suggestion_ids(&self, _query: &str) -> Vec<String> {
        mentions::mention_items(self).into_iter().map(|i| i.key).collect()
    }
    fn slash_suggestion_ids(&self) -> Vec<String> {
        slash::slash_items(self).into_iter().map(|c| c.id).collect()
    }
    fn mention_whitespace_empty(&self, _query: &str) -> bool {
        mentions::mention_items(self).is_empty()
    }
    fn pick_mention(&mut self, key: &str) {
        mentions::pick(self, key);
    }
    fn pick_command(&mut self, id: &str, menu: bool, tx: &mut Tx) {
        slash::pick_command(self, id, menu, tx);
    }
    fn sync_mention_search(&mut self, tx: &mut Tx) {
        mentions::sync_search(self, tx);
    }
    fn close_mention_search(&mut self) {
        mentions::close_search(self);
    }
}

impl SlashHost for State {
    fn slash(&self) -> &Slash {
        &self.agents.live.menus.slash
    }
    fn slash_mut(&mut self) -> &mut Slash {
        &mut self.agents.live.menus.slash
    }
    fn slash_suggest(&self) -> &Suggest {
        &self.agents.live.menus.suggest
    }
    fn slash_composer_mut(&mut self) -> &mut TextEdit {
        &mut self.agents.live.composer
    }
    fn slash_directory(&self) -> String {
        self.focused_directory()
    }
    fn slash_live_server(&self) -> Option<Server> {
        self.menus_server()
    }
    fn refresh_slash_suggestions(&mut self, tx: &mut Tx) {
        suggestions::refresh_suggestions(self, tx);
    }
    /// Junction's own: `/compact` (Desktop's `session.compact`).
    fn builtin_slash_commands(&self) -> Vec<BuiltinSlashCommand> {
        if self.agents.live.focused.is_none() {
            return Vec::new();
        }
        vec![BuiltinSlashCommand {
            id: COMPACT,
            name: "compact".into(),
            title: "Compact session".into(),
            description: "Summarise the session to reduce its context".into(),
            keys: Vec::new(),
            args: false,
            complete: None,
        }]
    }
    fn run_builtin_command(&mut self, id: &str, tx: &mut Tx) {
        if id == COMPACT {
            self.close_menus(tx);
            self.compact_session();
            tx.instant();
        }
    }
}

/// `/compact`'s id, as Desktop registers it.
const COMPACT: &str = "session.compact";

impl MentionsHost for State {
    fn mentions(&self) -> &Mentions {
        &self.agents.live.menus.mentions
    }
    fn mentions_mut(&mut self) -> &mut Mentions {
        &mut self.agents.live.menus.mentions
    }
    fn session_refs(&self) -> &refs::Lookups {
        &self.agents.live.menus.refs
    }
    fn session_refs_mut(&mut self) -> &mut refs::Lookups {
        &mut self.agents.live.menus.refs
    }
    fn composer(&self) -> &TextEdit {
        &self.agents.live.composer
    }
    fn composer_mut(&mut self) -> &mut TextEdit {
        &mut self.agents.live.composer
    }
    fn active_directory(&self) -> String {
        self.focused_directory()
    }
    /// The service runs on this Mac, so its home is ours.
    fn directory_home(&self, directory: &str) -> String {
        std::env::var("HOME").ok().filter(|h| !h.is_empty()).unwrap_or_else(|| opencode_kit::path::infer_home(directory))
    }
    fn session_info(&self, _id: &str) -> Option<&SessionInfo> {
        None
    }
    /// The `@` list's sessions come from the server's search; Junction keeps no list of them.
    fn sessions(&self) -> &[SessionInfo] {
        &[]
    }
    fn live_server(&self) -> Option<Server> {
        self.menus_server()
    }
    /// A mentioned session opens in the chat when it's one of Junction's.
    fn open_session(&mut self, id: &str, _tx: &mut Tx) {
        if self.agents.sessions.iter().any(|a| a.id == id) {
            self.open_chat(id);
        }
    }
    fn mention_query(&self) -> Option<&str> {
        self.agents.live.menus.suggest.state.context().map(|l| l.query.as_str())
    }
    fn mention_active(&self) -> Option<&str> {
        self.agents.live.menus.suggest.state.context().and_then(|l| l.active.id())
    }
    fn refresh_suggestions(&mut self, tx: &mut Tx) {
        suggestions::refresh_suggestions(self, tx);
    }
    fn suggest_pointed(&mut self, key: &str, tx: &mut Tx) {
        suggestions::suggest_pointed(self, key, tx);
    }
    fn suggest_pick(&mut self, key: &str, tx: &mut Tx) {
        suggestions::suggest_pick(self, key, tx);
    }
    fn suggest_search_mut(&mut self) -> &mut TextEdit {
        &mut self.agents.live.menus.suggest.search
    }
    fn suggest_query(&mut self, tx: &mut Tx) {
        suggestions::suggest_query(self, tx);
    }
    fn suggest_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        suggestions::suggest_key(self, ev, tx)
    }
    fn open_mentions_popover(&mut self, tx: &mut Tx) {
        suggestions::open_context(self, tx);
    }
    fn dismiss_suggestions(&mut self, tx: &mut Tx) {
        suggestions::suggest(self, machine::Event::Close, tx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(k: rune::Key) -> KeyEvent {
        KeyEvent { key: k, mods: rune::Mods::default() }
    }

    #[test]
    fn up_in_the_empty_composer_recalls_the_last_prompt_sent() {
        use session_view::composer::ComposerHost;
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.agents.live.files.clear();
        s.agents.live.paths.clear();
        let mut tx = Tx::default();
        s.agents.live.composer = TextEdit::new("Add a test for archived tags");
        s.agents.live.composer.focused = true;
        s.composer_send(&mut tx);
        assert_eq!(s.agents.live.composer.text, "");
        assert!(s.history_key(&key(rune::Key::Up), &mut tx), "↑ recalls");
        assert_eq!(s.agents.live.composer.text, "Add a test for archived tags");
    }

    #[test]
    fn picking_a_skill_puts_its_pill_in_the_draft_and_it_sends_as_the_prompts_skill() {
        let mut s = crate::init();
        crate::scene_agent_mentions(&mut s);
        assert!(s.menus_open(), "@ opened the list");
        assert!(s.menus_key(&key(rune::Key::Enter), &mut Tx::default()), "Enter picks the highlighted row");
        assert!(!s.menus_open());
        let (wire, command) = s.menus_wire();
        assert_eq!(command, None);
        assert_eq!(wire.skills.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["ticket"], "{wire:?}");
        assert!(wire.display.starts_with("Check @ticket"), "{:?}", wire.display);
    }

    #[test]
    fn a_command_with_words_sends_as_the_command_and_its_arguments() {
        let mut s = crate::init();
        crate::scene_agent_commands(&mut s);
        assert!(s.menus_open(), "/ opened the list");
        s.agents.live.composer = TextEdit::new("/review the tag service");
        s.menus_input(&mut Tx::default());
        let (_, command) = s.menus_wire();
        assert_eq!(command, Some(("review".into(), "the tag service".into())));

        s.agents.live.composer = TextEdit::new("/nope at all");
        assert_eq!(s.menus_wire().1, None, "not a command the service has: plain text");
    }

    /// The menus against this Mac's OpenCode service, for a session in this repository: `@`
    /// lists skills, subagents and files, `@main` finds `src/main.rs`, `/` lists the server's
    /// commands. `cargo test live_menus -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_menus() {
        let mut s = crate::init();
        s.settings.opencode = true;
        let dir = env!("CARGO_MANIFEST_DIR").to_owned();
        let session = crate::model::AgentSession {
            id: "ses_menus".into(),
            ticket_key: "ENROLY-1".into(),
            service: "local".into(),
            checkout: "junction".into(),
            directory: dir,
            worktree: false,
            title: "menus".into(),
            created_at: 0,
            sent: true,
            error: None,
            role: Default::default(),
        };
        s.agents.sessions = vec![session];
        s.agents.live.focused = Some("ses_menus".into());
        let (http, _) = crate::sources::opencode::endpoint();
        let server = crate::sources::opencode::server(&http);
        s.agents.live.menus.server = Some((String::new(), server));
        // A runtime, so frames carry the clock the searches debounce on, as the app's do.
        fn poll(s: &mut State, _: f64, tx: &mut Tx) -> bool {
            s.poll_menus(tx)
        }
        let mut rt = rune::Runtime::new(s, crate::view::view, (1480.0, 880.0), rune::Env { system_dark: true, scale: 2.0 });
        rt.poll = Some(poll);
        let mut clock = 0.0;
        let mut type_and_wait = |rt: &mut rune::Runtime<State>, text: &str, ready: &dyn Fn(&State) -> bool| {
            rt.state.agents.live.composer = TextEdit::new(text);
            rt.state.menus_input(&mut Tx::default());
            let until = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while !ready(&rt.state) && std::time::Instant::now() < until {
                clock += 0.1;
                rt.frame(clock);
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        };

        type_and_wait(&mut rt, "@", &|s| mentions::mention_items(s).iter().any(|i| i.key.starts_with("skill:") || i.key.starts_with("agent:")));
        let items = mentions::mention_items(&rt.state);
        println!("@ -> {} rows: {:?}", items.len(), items.iter().take(12).map(|i| &i.key).collect::<Vec<_>>());
        assert!(rt.state.menus_open(), "@ opens the list");
        assert!(items.iter().any(|i| i.key.starts_with("skill:") || i.key.starts_with("agent:")), "skills or subagents from the server");

        type_and_wait(&mut rt, "@main", &|s| mentions::mention_items(s).iter().any(|i| i.key.ends_with("src/main.rs")));
        let items = mentions::mention_items(&rt.state);
        println!("@main -> {:?}", items.iter().take(8).map(|i| &i.key).collect::<Vec<_>>());
        assert!(items.iter().any(|i| i.key.ends_with("src/main.rs")), "the server's file search");

        type_and_wait(&mut rt, "/", &|s| !slash::slash_items(s).is_empty());
        let commands = slash::slash_items(&rt.state);
        println!("/ -> {:?}", commands.iter().map(|c| &c.name).collect::<Vec<_>>());
        assert!(!commands.is_empty(), "the server's commands");
    }
}
