//! AI in the window: what is set up, where requests go, and asking without holding up the window.
//!
//! Nothing is sent unless the person presses a button that says so, and before anything goes to the free gateway they are told
//! what that means (until they choose not to be asked).

pub(crate) mod preferences;
pub(crate) mod review;

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};

use serde::{Deserialize, Serialize};
use xmlcraft_ai::{AiError, Choice, Config, Provider, Secret, Transport};
use xmlcraft_platform::ai::{AiTransport, KeyStore, Keychain};

/// What is kept between runs. Never a key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AiPrefs {
    /// A provider's id; empty chooses one by the keys there are.
    pub provider: String,
    /// The model; empty is the provider's usual one.
    pub model: String,
    /// The address of a server of one's own.
    pub address: String,
    /// The person said the free gateway may be sent to without asking.
    pub free_gateway_allowed: bool,
    /// The providers whose key is in the system keychain (only these are asked of it).
    pub saved_keys: Vec<String>,
    /// The language explanations are asked in, by its code; none while the locale decides.
    pub answer_language: Option<String>,
}

/// Reads an environment variable.
type Environment = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The window's connection to the world, which a test replaces.
#[derive(Clone)]
pub struct AiBackend {
    pub transport: Arc<dyn Transport + Send + Sync>,
    pub keys: Arc<dyn KeyStore>,
    pub environment: Environment,
}

impl Default for AiBackend {
    fn default() -> Self {
        Self {
            transport: Arc::new(AiTransport::new(concat!("xmlcraft/", env!("CARGO_PKG_VERSION")))),
            keys: Arc::new(Keychain),
            environment: Arc::new(|name| std::env::var(name).ok()),
        }
    }
}

/// What the keychain said about a provider's key.
type KeyRead = Result<Option<Secret>, String>;

/// How a saved key is read.
type ReadKey<'a> = dyn Fn(Provider) -> KeyRead + 'a;

/// Who would be asked, as the preferences and the environment say. A key that was saved and cannot be read is an error: going on to
/// another provider, or to the free gateway, would send the text where the person did not choose to send it.
fn resolve(environment: &Environment, prefs: &AiPrefs, read: &ReadKey<'_>) -> Result<Config, AiError> {
    let choice =
        Choice { provider: Provider::from_id(&prefs.provider), model: prefs.model.clone(), address: prefs.address.clone(), ..Choice::default() };
    let unread = RefCell::new(None);
    let config = xmlcraft_ai::config::resolve(&choice, &**environment, &|provider| {
        if !prefs.saved_keys.iter().any(|id| id == provider.id()) {
            return None;
        }
        let why = match read(provider) {
            Ok(Some(key)) => return Some(key),
            Ok(None) => "it is not there any more".to_owned(),
            Err(why) => why,
        };
        unread.borrow_mut().get_or_insert_with(|| {
            let name = provider.label();
            format!("the saved key for {name} cannot be read from the system keychain ({why}); remove it in Preferences → AI and save it again")
        });
        None
    });
    match unread.into_inner() {
        Some(why) => Err(AiError::Setup(why)),
        None => config,
    }
}

impl AiBackend {
    /// Who would be asked, reading the keychain afresh: for when something is about to be sent.
    pub(crate) fn config(&self, prefs: &AiPrefs) -> Result<Config, AiError> {
        resolve(&self.environment, prefs, &|provider| self.keys.get(provider))
    }
}

/// What the window keeps for AI help.
pub(crate) struct AiState {
    pub prefs: AiPrefs,
    pub backend: AiBackend,
    pub page: preferences::AiPage,
    /// The proposal being looked at (the dialog of [`review`]).
    pub review: Option<Box<review::Review>>,
    /// What the keychain answered for the settings page, which asks in every frame.
    read: RefCell<Vec<(Provider, KeyRead)>>,
}

impl AiState {
    pub(crate) fn new(prefs: AiPrefs) -> Self {
        Self { prefs, backend: AiBackend::default(), page: preferences::AiPage::default(), review: None, read: RefCell::default() }
    }

    /// Who would be asked, for showing: each saved key is read once, not in every frame.
    pub(crate) fn shown_config(&self) -> Result<Config, AiError> {
        resolve(&self.backend.environment, &self.prefs, &|provider| {
            let mut read = self.read.borrow_mut();
            if let Some((_, found)) = read.iter().find(|(p, _)| *p == provider) {
                return found.clone();
            }
            let found = self.backend.keys.get(provider);
            read.push((provider, found.clone()));
            found
        })
    }

    /// A key was saved or removed, or the keychain is another: read it again.
    pub(crate) fn keys_changed(&mut self) {
        self.read.get_mut().clear();
    }
}

/// Work done away from the window. Dropping it asks it to stop.
pub(crate) struct Job<T> {
    done: Receiver<T>,
    stop: Arc<AtomicBool>,
    received: Arc<AtomicUsize>,
}

/// What a job is given: the flag that says to stop, and where to say how many bytes of an answer have come.
pub(crate) struct Watch {
    pub stop: Arc<AtomicBool>,
    received: Arc<AtomicUsize>,
    ctx: Option<egui::Context>,
}

impl Watch {
    /// `bytes` more of an answer have arrived.
    pub(crate) fn arrived(&self, bytes: usize) {
        self.received.fetch_add(bytes, Ordering::Relaxed);
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint();
        }
    }
}

impl<T: Send + 'static> Job<T> {
    /// Start `work`; `ctx` is woken when it is done. (The web build has no threads: there it runs at once.)
    pub(crate) fn start(ctx: Option<egui::Context>, work: impl FnOnce(&Watch) -> T + Send + 'static) -> Self {
        let (send, done) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let received = Arc::new(AtomicUsize::new(0));
        let watch = Watch { stop: stop.clone(), received: received.clone(), ctx };
        let run = move || {
            let result = work(&watch);
            // Nobody listens any more when the window that asked was closed.
            let _ = send.send(result);
            if let Some(ctx) = &watch.ctx {
                ctx.request_repaint();
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Err(e) = std::thread::Builder::new().name("ai".into()).stack_size(8 * 1024 * 1024).spawn(run) {
            // The channel is closed, which `poll` reports as no answer.
            log::error!("the AI thread could not be started: {e}");
        }
        #[cfg(target_arch = "wasm32")]
        run();
        Self { done, stop, received }
    }

    /// The result, once it is there; `Err` when the work ended without one.
    pub(crate) fn poll(&self) -> Option<Result<T, ()>> {
        match self.done.try_recv() {
            Ok(result) => Some(Ok(result)),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err(())),
        }
    }

    /// How many bytes of the answer have come.
    pub(crate) fn received(&self) -> usize {
        self.received.load(Ordering::Relaxed)
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn wait<T: Send + 'static>(job: &Job<T>) -> Result<T, ()> {
        loop {
            if let Some(result) = job.poll() {
                return result;
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_job_answers_counts_what_arrives_and_is_stopped_when_dropped() {
        let job = Job::start(None, |watch| {
            watch.arrived(3);
            watch.arrived(4);
            7
        });
        assert_eq!((wait(&job), job.received()), (Ok(7), 7));
        let (seen, stopped) = channel();
        let job: Job<()> = Job::start(None, move |watch| {
            while !watch.stop.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
            seen.send(()).unwrap();
        });
        drop(job);
        assert!(stopped.recv_timeout(std::time::Duration::from_secs(10)).is_ok());
    }

    #[test]
    fn a_saved_key_that_cannot_be_read_never_sends_the_text_elsewhere() {
        let environment: Environment = Arc::new(|_| None);
        let prefs = AiPrefs { saved_keys: vec!["openai".to_owned()], free_gateway_allowed: true, ..AiPrefs::default() };
        for read in [Err("the keychain is locked".to_owned()), Ok(None)] {
            let said = resolve(&environment, &prefs, &|_| read.clone()).unwrap_err().to_string();
            assert!(said.contains("OpenAI") && said.contains("keychain"), "{said}");
        }
        let config = resolve(&environment, &prefs, &|_| Ok(Secret::new("sk-1"))).unwrap();
        assert_eq!(config.provider, Provider::OpenAi);
    }

    #[test]
    fn a_job_that_dies_is_reported_and_does_not_hang() {
        let job: Job<u8> = Job::start(None, |_| panic!("a bug in the work"));
        assert_eq!(wait(&job), Err(()));
    }
}
