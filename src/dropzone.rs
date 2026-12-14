//! Files dropped on the chat attach to its composer, under OpenCode Desktop's drop overlay
//! (`opencode-feature-composer-input`'s `dropzone`, with `State` as its host): while a file drag
//! is over the chat it frosts, with an upload badge and what the session's model reads (images,
//! PDFs, both or neither), fading out once the drag leaves or the files land.

use std::path::Path;

use opencode_feature_composer_input::dropzone::{self, Dropzone, DropzoneHost};
use rune::{El, Tx};
use session_view::palette::Pal;
use session_view::pickers::{AttachmentInput, PickerHost};

use crate::State;
use crate::chat::AttachTo;

impl DropzoneHost for State {
    fn dropzone(&self) -> Dropzone {
        self.agents.live.drop
    }
    fn dropzone_mut(&mut self) -> &mut Dropzone {
        &mut self.agents.live.drop
    }
    /// What the model the next prompt goes to reads itself.
    fn attachment_input(&self) -> AttachmentInput {
        self.agents.live.pickers.attachment_input(&PickerHost::selection(self).model)
    }
    fn attach_path(&mut self, path: &Path) {
        State::attach_path(self, path, AttachTo::Chat);
    }
}

/// The chat pane `pane`, taking dropped files with the overlay over it. Not a subagent's page,
/// which has no composer.
pub fn target(s: &State, p: &Pal, pane: El) -> El {
    if s.agents.live.child.is_some() {
        return pane;
    }
    let size = rune::memo::layout_size("agent-chat").map_or((0.0, 0.0), |[w, h]| (w, h));
    pane.child(dropzone::overlay(s, p, size))
        .on_drop_files(|s: &mut State, files: &[std::path::PathBuf], tx: &mut Tx| dropzone::drop(s, files, tx))
        .on_drop_hover(|s: &mut State, over, tx: &mut Tx| dropzone::hover(s, over, tx))
}

/// The overlay's fade out, once the files landed or the drag left.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    dropzone::poll(s, tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_attaches_its_files_and_the_overlay_goes() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.agents.live.paths.clear();
        let mut tx = Tx::default();
        dropzone::hover(&mut s, true, &mut tx);
        assert!(s.agents.live.drop.shown());
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        dropzone::drop(&mut s, &[file], &mut tx);
        assert_eq!(s.agents.live.paths.len(), 1, "attached by path");
        assert!(s.agents.live.drop.shown(), "still shown as the files land");
    }
}
