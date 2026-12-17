//! Quoting the transcript into the composer, as OpenCode Desktop does
//! (`opencode-feature-annotations`' `quote`): a Quote button floats over a settled selection in
//! the chat's timeline; pressing it puts the words in the composer as a card and opens a small
//! editor beside them for a comment (⌥ skips it). Return saves the comment, ⌘Return sends the
//! quote alone. A card's press reopens its editor. The quotes go with the next send as lines in
//! the prompt's text and its `metadata.comments`, which the sent bubble shows as cards.
//! `State` is the feature's host. Each session keeps its own quotes while the chat is elsewhere.

use opencode_feature_annotations::quote::{self, QuoteHost, Quotes};
use opencode_kit::client::Server;
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, el};
use session_view::composer::ComposerHost;
use session_view::palette::Pal;

use crate::State;

impl QuoteHost for State {
    fn quotes(&self) -> &Quotes {
        &self.agents.live.quotes
    }
    fn quotes_mut(&mut self) -> &mut Quotes {
        &mut self.agents.live.quotes
    }
    /// The focused session, while its own page shows (a subagent's has no composer) and Settings
    /// doesn't cover the window.
    fn quote_session(&self) -> Option<&str> {
        let live = &self.agents.live;
        live.focused.as_deref().filter(|_| live.child.is_none() && !self.settings_open)
    }
    fn quote_session_busy(&self) -> bool {
        self.composer_busy()
    }
    fn can_send_quote(&self) -> bool {
        self.quote_session().is_some()
    }
    fn send_quote(&mut self, key: u64, _from: Option<&str>, tx: &mut Tx) -> Option<Option<String>> {
        self.send_quote_alone(key, tx).then_some(None)
    }
    /// ⌘Return in a review comment's box sends it alone, as a quote's does.
    fn send_comment(&mut self, key: u64, _from: Option<&str>, tx: &mut Tx) -> Option<Option<String>> {
        self.send_quote_alone(key, tx).then_some(None)
    }
    fn active_line_comment_card(&self) -> Option<u64> {
        self.review.comments.active_card_for(&opencode_kit::servers::ServerKey::sidecar(), |a, b| a == b)
    }
    /// A review comment's card opens the review on its lines.
    fn open_line_comment_card(&mut self, key: u64, tx: &mut Tx) {
        self.review_card_pressed(key, tx);
    }
    fn remove_line_comment_card(&mut self, key: u64) {
        self.review_card_removed(key);
    }
    /// The chat's header sits above its timeline, not over it: the editor can use the whole
    /// timeline.
    fn narrow(&self) -> bool {
        true
    }
    fn knobs(&self) -> &rune_knobs::Knobs {
        &self.agents.live.knobs
    }
    fn set_composer_focused(&mut self, focused: bool) {
        self.agents.live.composer.focused = focused;
    }
    fn live_server(&self) -> Option<Server> {
        self.menus_server()
    }
    fn active_directory(&self) -> String {
        self.focused_directory()
    }
}

impl State {
    /// ⌘Return in a quote's editor: that quote, with its comment, goes on its own as a prompt;
    /// the draft, its files and the other quotes stay in the composer. True when it went.
    fn send_quote_alone(&mut self, key: u64, tx: &mut Tx) -> bool {
        let live = &mut self.agents.live;
        let Some(item) = live.quotes.items.iter().find(|q| q.key == key).cloned() else { return false };
        let composer = std::mem::replace(&mut live.composer, TextEdit::new(""));
        let files = std::mem::take(&mut live.files);
        let paths = std::mem::take(&mut live.paths);
        let others: Vec<_> = live.quotes.items.iter().filter(|q| q.key != key).cloned().collect();
        live.quotes.items = vec![item.clone()];
        let editor = std::mem::take(&mut live.quotes.comment);
        self.composer_send(tx);
        let live = &mut self.agents.live;
        let went = live.quotes.items.is_empty();
        live.quotes.comment = editor;
        live.quotes.items = others;
        // Back in its place until the editor's send settles (it removes it).
        let at = live.quotes.items.iter().position(|q| q.key > key).unwrap_or(live.quotes.items.len());
        live.quotes.items.insert(at, item);
        let focused = live.composer.focused;
        live.composer = composer;
        live.composer.focused = focused;
        live.files = files;
        live.paths = paths;
        went
    }

    /// The chat is leaving `session`: its quotes wait for it.
    pub(crate) fn park_quotes(&mut self, session: &str) {
        let live = &mut self.agents.live;
        // Its editor closes with what was typed in it kept; a Quote button left on show goes
        // at the next poll, as its session isn't the chat's any more.
        let quotes = live.quotes.take();
        if quotes.is_empty() {
            live.parked_quotes.remove(session);
        } else {
            live.parked_quotes.insert(session.to_owned(), quotes);
        }
    }

    /// The chat moved to `session`: the quotes it left come back.
    pub(crate) fn unpark_quotes(&mut self, session: &str) {
        let live = &mut self.agents.live;
        for c in live.parked_quotes.remove(session).unwrap_or_default() {
            live.quotes.push(c);
        }
    }
}

/// The composer's quote cards.
pub fn chips(s: &State, p: &Pal) -> Vec<El> {
    quote::cards::chips(s, p)
}

/// The comment editor, and the Quote button over it.
pub fn overlays(s: &State, p: &Pal, cx: &mut Cx<State>) -> Vec<El> {
    // A quote's source stays lit in the timeline while its comment is written.
    cx.mark_texts(quote::marks(s));
    // The editor keeps inside the window, which it measures as OpenCode Desktop's `zoom` root.
    let window = s.quotes().comment.key().map(|_| el().key("zoom").absolute(0.0, 0.0).w_full().h_full());
    window.into_iter().chain(quote::editor::view(s, p, cx)).chain(quote::toolbar(s, p, cx)).collect()
}

/// Escape hides the Quote button for the selection under it.
pub fn escape(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    ev.key == Key::Escape && quote::dismiss(s, tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_kit::model::{PromptComment, Quote};

    fn quote(text: &str, comment: Option<&str>) -> PromptComment {
        Quote { text: text.into(), comment: comment.map(str::to_owned), source: None }.into()
    }

    #[test]
    fn quotes_wait_for_their_session() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.agents.live.quotes.push(quote("the tag service", Some("why here?")));
        s.park_quotes("ses_a");
        assert!(!s.agents.live.quotes.any());
        s.unpark_quotes("ses_b");
        assert!(!s.agents.live.quotes.any());
        s.unpark_quotes("ses_a");
        assert_eq!(s.agents.live.quotes.quotes(), vec![quote("the tag service", Some("why here?"))]);
        assert!(s.agents.live.parked_quotes.is_empty());
    }

    #[test]
    fn a_quote_alone_sends_and_its_bubble_carries_it() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.agents.live.files.clear();
        s.agents.live.paths.clear();
        s.agents.live.composer = TextEdit::new("");
        assert!(!s.composer_has_extra_payload());
        s.agents.live.quotes.push(quote("the tag service", Some("why here?")));
        assert!(s.composer_has_extra_payload(), "a quote alone can be sent");
        let mut tx = Tx::default();
        s.composer_send(&mut tx);
        assert!(!s.agents.live.quotes.any(), "it went with the prompt");
        let unsent = s.agents.live.unsent.as_ref().expect("sent");
        assert_eq!(unsent.comments, vec![quote("the tag service", Some("why here?"))]);
        assert_eq!(opencode_kit::quote::user_comments(&unsent.id).len(), 1, "the bubble shows it at once");
    }

    #[test]
    fn a_command_leaves_the_quotes_for_the_next_prompt() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.agents.live.quotes.push(quote("the tag service", None));
        s.agents.live.composer = TextEdit::new("/compact");
        let mut tx = Tx::default();
        s.composer_send(&mut tx);
        assert!(s.agents.live.quotes.any());
    }

    #[test]
    fn command_return_sends_one_quote_and_keeps_the_draft() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.agents.live.composer = TextEdit::new("Half a thought");
        let a = s.agents.live.quotes.push(quote("first", None));
        s.agents.live.quotes.push(quote("second", None));
        let mut tx = Tx::default();
        assert!(s.send_quote_alone(a, &mut tx));
        let unsent = s.agents.live.unsent.as_ref().expect("sent");
        assert_eq!(unsent.comments, vec![quote("first", None)]);
        assert_eq!(unsent.text, "", "the draft didn't go");
        assert_eq!(s.agents.live.composer.text, "Half a thought");
        assert_eq!(s.agents.live.quotes.items.len(), 2, "back until the editor's send settles");
    }
}
