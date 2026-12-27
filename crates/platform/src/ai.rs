//! Talking to AI providers: the connection `xmlcraft-ai` asks through, and the keys a person saved, which are kept in the operating
//! system's keychain (macOS Keychain, Windows Credential Manager, the Secret Service on Linux) and nowhere else.
//!
//! A request goes where `xmlcraft-ai` says: to the provider the person chose. The rules of [`crate::client`] hold: no redirects, and
//! this computer or the local network only for a server the person named themselves.

use std::time::Duration;

use xmlcraft_ai::{Head, HttpRequest, Provider, Secret, Transport};

/// The name the keys are filed under.
#[cfg(not(target_arch = "wasm32"))]
const KEYCHAIN_SERVICE: &str = "XmlCraft";

/// The connection to the providers.
#[derive(Clone, Debug)]
pub struct AiTransport {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    user_agent: String,
}

impl AiTransport {
    pub fn new(user_agent: impl Into<String>) -> Self {
        Self { user_agent: user_agent.into() }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Transport for AiTransport {
    fn send(&self, request: &HttpRequest, body: &mut dyn FnMut(u16, &[u8]) -> bool) -> Result<Head, String> {
        use std::io::Read;

        crate::client::check_address(&request.url, request.allow_local_address)?;
        let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .user_agent(self.user_agent.as_str())
            .tls_config(tls)
            .proxy(ureq::Proxy::try_from_env())
            .timeout_global(Some(request.timeout))
            .timeout_connect(Some(Duration::from_secs(15)))
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .build()
            .into();
        let mut builder = ureq::http::Request::builder().method(request.method).uri(request.url.as_str());
        for (name, value) in &request.headers {
            builder = builder.header(*name, value.as_str());
        }
        let built = builder.body(request.body.clone()).map_err(|_| "the request is not valid (check the key for stray characters)".to_owned())?;
        let mut response = agent.run(built).map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let retry_after = response.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let mut reader = response.body_mut().as_reader();
        let mut piece = [0u8; 8 * 1024];
        loop {
            let read = match reader.read(&mut piece) {
                Ok(0) => break,
                Ok(read) => read,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.to_string()),
            };
            if !body(status, piece.get(..read).unwrap_or_default()) {
                break;
            }
        }
        Ok(Head { status, retry_after })
    }

    fn pause(&self, time: Duration) {
        std::thread::sleep(time);
    }
}

#[cfg(target_arch = "wasm32")]
impl Transport for AiTransport {
    fn send(&self, _request: &HttpRequest, _body: &mut dyn FnMut(u16, &[u8]) -> bool) -> Result<Head, String> {
        Err("AI requests are not sent from the web build".to_owned())
    }

    fn pause(&self, _time: Duration) {}
}

/// Where keys are kept. The app's is the [`Keychain`]; a test has its own.
pub trait KeyStore: Send + Sync {
    /// The key saved for `provider`, if there is one.
    fn get(&self, provider: Provider) -> Result<Option<Secret>, String>;
    /// Saves `key` for `provider`.
    fn set(&self, provider: Provider, key: &Secret) -> Result<(), String>;
    /// Removes the key saved for `provider`; removing none is no error.
    fn delete(&self, provider: Provider) -> Result<(), String>;
}

/// The operating system's keychain.
#[derive(Clone, Copy, Debug, Default)]
pub struct Keychain;

impl KeyStore for Keychain {
    fn get(&self, provider: Provider) -> Result<Option<Secret>, String> {
        saved_key(provider)
    }

    fn set(&self, provider: Provider, key: &Secret) -> Result<(), String> {
        save_key(provider, key)
    }

    fn delete(&self, provider: Provider) -> Result<(), String> {
        delete_key(provider)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn entry(provider: Provider) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYCHAIN_SERVICE, &format!("ai-{}", provider.id())).map_err(|e| format!("the system keychain is not available: {e}"))
}

/// The key saved for `provider`, if there is one. The system may ask the person to allow this.
#[cfg(not(target_arch = "wasm32"))]
fn saved_key(provider: Provider) -> Result<Option<Secret>, String> {
    match entry(provider)?.get_password() {
        Ok(key) => Ok(Secret::new(key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(format!("the key could not be read from the system keychain: {e}")),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn save_key(provider: Provider, key: &Secret) -> Result<(), String> {
    entry(provider)?.set_password(key.expose()).map_err(|e| format!("the key could not be saved in the system keychain: {e}"))
}

#[cfg(not(target_arch = "wasm32"))]
fn delete_key(provider: Provider) -> Result<(), String> {
    match entry(provider)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(format!("the key could not be removed from the system keychain: {e}")),
    }
}

#[cfg(target_arch = "wasm32")]
fn saved_key(_provider: Provider) -> Result<Option<Secret>, String> {
    Ok(None)
}

#[cfg(target_arch = "wasm32")]
fn save_key(_provider: Provider, _key: &Secret) -> Result<(), String> {
    Err("the web build keeps no keys".to_owned())
}

#[cfg(target_arch = "wasm32")]
fn delete_key(_provider: Provider) -> Result<(), String> {
    Ok(())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;

    use xmlcraft_ai::{Choice, Progress, Prompt, complete};

    use super::*;

    /// A server on this computer that answers one request with a stream sent in two pieces.
    fn serve(status: &'static str, pieces: [&'static str; 2]) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let address = format!("http://{}", listener.local_addr().expect("address"));
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut received = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let n = stream.read(&mut buffer).expect("reads");
                received.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&received).into_owned();
                let Some(split) = text.find("\r\n\r\n") else { continue };
                let length = text
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                    .unwrap_or(0);
                if n == 0 || received.len() >= split + 4 + length {
                    break;
                }
            }
            let head = format!("HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
            stream.write_all(head.as_bytes()).expect("writes");
            for piece in pieces {
                stream.write_all(piece.as_bytes()).expect("writes");
                stream.flush().expect("flushes");
                std::thread::sleep(Duration::from_millis(30));
            }
            String::from_utf8_lossy(&received).into_owned()
        });
        (address, handle)
    }

    fn custom(address: &str) -> xmlcraft_ai::Config {
        let choice = Choice { provider: Some(Provider::Custom), model: "local".to_owned(), address: address.to_owned(), max_tokens: 0 };
        xmlcraft_ai::config::resolve(&choice, &|_| None, &|_| None).expect("a server of one's own needs no key")
    }

    #[test]
    fn an_answer_streamed_by_a_server_on_this_computer_is_read_as_it_arrives() {
        let (address, server) = serve(
            "200 OK",
            [
                "data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
            ],
        );
        let mut pieces = Vec::new();
        let reply = complete(&AiTransport::new("xmlcraft-test"), &custom(&address), &Prompt::new("s", "q"), &AtomicBool::new(false), &mut |p| {
            if let Progress::Text(t) = p {
                pieces.push(t.to_owned());
            }
        })
        .expect("answered");
        assert_eq!((reply.text.as_str(), pieces), ("hello", vec!["hel".to_owned(), "lo".to_owned()]));
        let sent = server.join().expect("server");
        assert!(sent.starts_with("POST /v1/chat/completions HTTP/1.1"), "{sent}");
        assert!(!sent.to_ascii_lowercase().contains("authorization:"), "{sent}");
    }

    #[test]
    fn an_error_answer_says_what_the_server_said() {
        let (address, server) = serve("404 Not Found", ["{\"error\":{\"message\":", "\"no such model\"}}"]);
        let error =
            complete(&AiTransport::new("t"), &custom(&address), &Prompt::new("s", "q"), &AtomicBool::new(false), &mut |_| {}).expect_err("404");
        let said = error.to_string();
        assert!(said.contains("404") && said.contains("no such model"), "{said}");
        server.join().expect("server");
    }

    #[test]
    fn a_provider_that_is_not_the_persons_own_server_is_never_on_this_computer() {
        let request = HttpRequest {
            method: "GET",
            url: "http://127.0.0.1:9/v1/models".to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
            allow_local_address: false,
            timeout: Duration::from_secs(5),
        };
        let error = AiTransport::new("t").send(&request, &mut |_, _| true).expect_err("refused");
        assert!(error.contains("this computer") || error.contains("not an address on the internet"), "{error}");
    }
}
