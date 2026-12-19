//! What the operating system asks of the app from outside its window. On macOS these are Apple events: a file opened in Finder (a
//! double click, "Open With", a drop on the Dock icon, `open -a`) and a quit (the Dock menu, log out, AppleScript). The app binary
//! receives them; what they do is decided here, so that it is the same as from inside the app and testable without the system.

use std::path::PathBuf;

use crate::XmlCraftApp;

/// One request from the operating system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OsRequest {
    /// Open these files, each in its own tab.
    Open(Vec<PathBuf>),
    /// Quit, as ⌘Q does: a document with unsaved changes is asked about first.
    Quit,
}

impl XmlCraftApp {
    /// Where the operating system's requests come from. `source` hands over what arrived since it was last asked; it is asked every
    /// frame, also while the window is hidden or minimized, and should wake the app when something arrives.
    pub fn set_os_requests(&mut self, source: impl FnMut() -> Vec<OsRequest> + 'static) {
        self.os_requests = Some(Box::new(source));
    }

    pub(crate) fn handle_os_requests(&mut self, ctx: &egui::Context) {
        let Some(source) = self.os_requests.as_mut() else { return };
        for request in source() {
            match request {
                OsRequest::Open(paths) => {
                    self.open_paths(paths.iter().map(PathBuf::as_path));
                    bring_to_front(ctx);
                }
                // Like ⌘Q and the close button: the window is asked to close, and the close handling asks about unsaved changes.
                OsRequest::Quit => {
                    craft_quit::on_menu_event(ctx, craft_quit::QUIT_MENU_ID);
                }
            }
        }
    }
}

/// Show the person the window: back from the Dock if it is minimized, in front of the others, the app the active one.
pub(crate) fn bring_to_front(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
}
