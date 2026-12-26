//! macOS Apple events: the files Finder hands over, and the quit that the Dock menu, log out and AppleScript send.
//!
//! A double click in Finder, "Open With", a drop on the Dock icon and `open -a XmlCraft file.xml` don't put paths on the command line:
//! LaunchServices sends the running (or just launched) app an "open documents" event. winit handles no Apple events, so AppKit said
//! the app cannot open the format; and it answered a "quit" event by ending the process, without asking about unsaved changes.
//! Handling events needs Objective-C classes, which takes `unsafe`, so the small `fmv-macos-events` crate does it (PdfCraft uses it
//! too): it registers its handlers with `NSAppleEventManager`, queues what arrives, and leaves winit's application delegate alone. It
//! also takes the links the system hands to an app; XmlCraft declares no URL scheme and drops them.

use fmv_macos_events::{Event, Inbox, Registration};
use xmlcraft_ui_egui::OsRequest;

/// The registered handlers. Hold it for as long as an event loop may run: dropping it unregisters them.
pub struct AppleEvents {
    _registration: Registration,
    inbox: Inbox,
}

impl AppleEvents {
    /// Register the handlers. Call once, on the main thread, before the event loop starts, so that the event that launched the app is
    /// caught too. What arrives waits until an app is connected.
    pub fn install() -> Self {
        let (registration, inbox) = Registration::install();
        Self { _registration: registration, inbox }
    }

    /// What arrives from here on, for the app to ask for; `ctx` is woken when something does.
    pub fn source(&self, ctx: &egui::Context) -> impl FnMut() -> Vec<OsRequest> + 'static {
        let wake = ctx.clone();
        self.inbox.set_wake(move || wake.request_repaint());
        let inbox = self.inbox.clone();
        move || inbox.drain().into_iter().filter_map(request).collect()
    }
}

/// What `event` asks of the application, if anything.
fn request(event: Event) -> Option<OsRequest> {
    match event {
        Event::Open(paths) => Some(OsRequest::Open(paths)),
        Event::Quit => Some(OsRequest::Quit),
        // A link, or a kind of event a later version of the crate adds: an address is only ever fetched when the person asks.
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_event_becomes_its_request() {
        assert_eq!(request(Event::Open(vec!["/x/a.xml".into()])), Some(OsRequest::Open(vec!["/x/a.xml".into()])));
        assert_eq!(request(Event::Quit), Some(OsRequest::Quit));
        assert_eq!(request(Event::Url("https://example.org/a.xml".to_owned())), None);
    }
}
