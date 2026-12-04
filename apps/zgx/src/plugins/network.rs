//! Where a plugin's requests from the window may go: `ui.fetch` and remote
//! pictures, and `ui.socket` the day this app has a connector for it.
//!
//! zgx 0.2 asks of nothing between a script and its host: the transport
//! is the app's, and so is the rule. The rule is plugin-guard's `net`, the
//! one the engine holds a plugin's service to, so the two can't drift
//! apart: public addresses, or the hosts its manifest names
//! (`"network": { "hosts": ["localhost:8080"] }`). This device, your
//! network and instance metadata are refused otherwise.
//!
//! Each request runs on a thread of its own, so the window never waits
//! for the network; its answer is read as it arrives, and each piece is
//! written to the script's body on the window's thread (where zgx's
//! bodies live). Every hop is held to the rule before it goes out: the
//! URL (its host and port), every address the host resolves to, and every
//! header the request carries. A plugin's requests are held to its own
//! rule; the app's own scripts are held to none — and while a template
//! is a preview, theirs are refused outright (a URL carries what it
//! read).

use std::{
    cell::RefCell,
    collections::HashMap,
    future::Future,
    io::Read,
    net::IpAddr,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock, Weak},
    task::{Context, Poll, Waker},
};

use nia_plugin_guard::net::Policy;
use ureq3::{
    config::Config,
    http::Uri,
    unversioned::{
        resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
        transport::{
            Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, ShutdownHandle,
            Transport,
        },
    },
    Error as UreqError,
};
use zgx_script::{Body, Request, Response, ScriptHost};

use super::preview::Preview;

/// Each loaded plugin's rules, by id, and the app's own root script: a
/// plugin's requests are held to its own rule, the app's own to none. The
/// requests run off the window's thread (the transport's), so it's shared
/// across threads.
#[derive(Clone)]
pub struct Network {
    plugins: Arc<RwLock<HashMap<String, Result<Policy, String>>>>,
    /// The app's own root script (`app.luau`): its requests are the app's,
    /// not a plugin's.
    own: Arc<RwLock<String>>,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            plugins: Arc::new(RwLock::new(HashMap::new())),
            own: Arc::new(RwLock::new("app.luau".to_owned())),
        }
    }
}

impl Network {
    /// These plugins (each with its manifest's `network.hosts`) are the ones
    /// loaded now. A list the engine would have refused reaches nothing.
    pub fn set(&self, plugins: impl IntoIterator<Item = (String, Vec<String>)>) {
        let rules = plugins.into_iter().map(|(id, hosts)| {
            let rules = Policy::new(&hosts);
            (id, rules)
        });
        *self.plugins.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = rules.collect();
    }

    /// The app's own root script's name (`app.luau`): the requests it makes
    /// are the app's, not a plugin's.
    pub fn set_own(&self, name: impl Into<String>) {
        *self.own.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = name.into();
    }

    /// Whether the script `script` may reach `url` (its host and port).
    pub fn url(&self, script: Option<&str>, url: &str) -> Result<(), String> {
        let Some(plugin) = self.plugin(script) else { return Ok(()) };
        let Some(target) = Target::of(url) else {
            return Err(format!("{plugin} reaches http, https, ws and wss addresses only"));
        };
        self.asking(plugin, |rules| {
            rules.host(&target.host, target.port).map_err(|why| {
                format!(
                    "{why}. To reach it, add \"{}\" to \"network\": {{ \"hosts\": [] }} in its manifest",
                    target.entry()
                )
            })
        })
    }

    /// Whether the script `script` may reach `address` (what `host`
    /// resolved to).
    pub fn address(&self, script: Option<&str>, host: &str, address: IpAddr) -> Result<(), String> {
        let Some(plugin) = self.plugin(script) else { return Ok(()) };
        // (`::ffff:127.0.0.1` reaches this device as `127.0.0.1` does.)
        self.asking(plugin, |rules| rules.resolved(host, address.to_canonical()))
    }

    /// Whether the script `script` may send the header `name` to `host`.
    pub fn header(&self, script: Option<&str>, host: &str, name: &str) -> Result<(), String> {
        let Some(plugin) = self.plugin(script) else { return Ok(()) };
        self.asking(plugin, |rules| rules.header_to(host, name))
    }

    /// What `f` says of `plugin`'s rules. One not loaded (withdrawn while a
    /// request ran) reaches nothing.
    fn asking(&self, plugin: &str, f: impl FnOnce(&Policy) -> Result<(), String>) -> Result<(), String> {
        let plugins = self.plugins.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        match plugins.get(plugin) {
            Some(Ok(rules)) => f(rules),
            Some(Err(why)) => Err(why.clone()),
            None => Err(format!("{plugin} isn't on, so it can't use the network")),
        }
    }

    /// The plugin `script` is, if it is one: no script at all and the app's
    /// own root script are the app's, and are held to no plugin's rule.
    fn plugin<'a>(&self, script: Option<&'a str>) -> Option<&'a str> {
        let script = script?;
        if script == self.own_script() { return None; }
        Some(script)
    }

    /// Whether `script` is the app's own root script.
    fn is_own(&self, script: Option<&str>) -> bool {
        matches!(script, Some(name) if name == self.own_script())
    }

    /// The app's own root script's name.
    fn own_script(&self) -> String {
        self.own.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }
}

/// What a URL goes to: its host, and the port it wrote or its scheme's.
struct Target {
    host: String,
    port: u16,
    /// The port the URL wrote (none: its scheme's).
    written: Option<u16>,
}

impl Target {
    /// `url`'s host and port, if it is one Nia reaches at all (an http,
    /// https, ws or wss address).
    fn of(url: &str) -> Option<Target> {
        let uri: Uri = url.parse().ok()?;
        let scheme = uri.scheme_str()?;
        let host = uri.host()?.to_owned();
        let written = uri.port_u16();
        let port = written.or(match scheme {
            "http" | "ws" => Some(80),
            "https" | "wss" => Some(443),
            _ => None,
        })?;
        Some(Target { host, port, written })
    }

    /// How a manifest names what the URL goes to: its host and the port it
    /// wrote.
    fn entry(&self) -> String {
        match self.written {
            Some(port) => format!("{}:{}", self.host, port),
            None => self.host.clone(),
        }
    }
}

/// Nia's transport for `ui.fetch` and remote pictures: the request goes on
/// a thread of its own, its answer read as it arrives, and each piece
/// written to the script's body (on the window's thread, where zgx's
/// bodies live). What each script may reach is Nia's own rule (`Network`).
pub fn install(host: &ScriptHost, network: Network) {
    // The app's own root script: the requests it makes are the app's, not a
    // plugin's. (Its file is `app.luau`, whichever template laid it there.)
    let own = host
        .script_path()
        .and_then(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "app.luau".to_owned());
    network.set_own(own);
    host.streaming_fetcher(move |request, body| {
        // Which template is a preview now, read on the window's thread
        // (where that state lives): the request's thread only learns of it.
        let preview = super::preview::current();
        Fetching::start(request, body, network.clone(), preview)
    });
}

/// The app's own script's request while a template is a preview: refused
/// (a URL carries what it read). A plugin's own request is not refused
/// here — it is held to its own rule, and only that.
fn preview_refusal(network: &Network, script: Option<&str>, preview: Option<&Preview>) -> Option<String> {
    let preview = preview?;
    if !network.is_own(script) {
        return None;
    }
    Some(format!("{} is a preview. Keep it first, or go back to Nia v4.", preview.name))
}

/// An answer's status and headers.
type Head = (u16, Vec<(String, String)>);
/// What a request's thread has heard, for the task awaiting it.
#[derive(Default)]
struct Heard {
    /// The status and headers, or why there are none.
    head: Option<Result<Head, String>>,
    /// Body read since the task last took it.
    pieces: Vec<u8>,
    /// How much of the request's body has gone out, since the task last
    /// told the script: `(sent, total)`.
    sent: Option<(u64, u64)>,
    /// The body ended, or broke off (`failed`).
    ended: bool,
    failed: Option<String>,
    /// The task stopped listening: the thread stops reading.
    cancelled: bool,
    waker: Option<Waker>,
    /// The connection the request is on now (`Tracked`), shut down by a
    /// cancel: it alone closes, the pool's others stay open.
    socket: Option<Weak<dyn ShutdownHandle>>,
}
type Shared = Arc<Mutex<Heard>>;

/// The lock, poisoned or not: a request's thread and the task awaiting it
/// are the only ones who hold it, and neither leaves it poisoned.
fn lock(shared: &Shared) -> MutexGuard<'_, Heard> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One request: its thread reads, this future hands what it read to the
/// script's body and answers with the head once the body ends.
struct Fetching {
    shared: Shared,
    body: Body,
}

impl Fetching {
    fn start(request: Request, body: Body, network: Network, preview: Option<Preview>) -> Self {
        let shared = Shared::default();
        let heard = shared.clone();
        // Which script asked (a plugin's id, or the app's own root script):
        // the rule it is held to.
        let script = body.script().map(str::to_owned);
        std::thread::Builder::new()
            .name("nia fetch".into())
            .spawn(move || read(request, heard, network, script, preview))
            .expect("a thread for the request");
        Self { shared, body }
    }
}

impl Future for Fetching {
    type Output = Result<Response, String>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        loop {
            let (pieces, done) = {
                let mut heard = lock(&self.shared);
                if let Some((sent, total)) = heard.sent.take() {
                    // Outside the lock: the script's `on_progress` runs.
                    drop(heard);
                    self.body.sent(sent, total);
                    continue;
                }
                let pieces = std::mem::take(&mut heard.pieces);
                let done = pieces.is_empty() && (heard.ended || matches!(heard.head, Some(Err(_))));
                if pieces.is_empty() && !done {
                    heard.waker = Some(cx.waker().clone());
                    return Poll::Pending;
                }
                (pieces, done)
            };
            if !pieces.is_empty() {
                // Outside the lock: the script's handlers run in it.
                self.body.write(&pieces);
                if !self.body.is_open() {
                    lock(&self.shared).cancelled = true;
                    return Poll::Ready(Err("cancelled".into()));
                }
                continue;
            }
            debug_assert!(done);
            let mut heard = lock(&self.shared);
            if let Some(failed) = heard.failed.take() {
                return Poll::Ready(Err(failed));
            }
            return Poll::Ready(match heard.head.take() {
                Some(Ok((status, headers))) => Ok(Response {
                    status,
                    headers,
                    body: Vec::new(),
                }),
                Some(Err(error)) => Err(error),
                None => Err("the request ended without an answer".into()),
            });
        }
    }
}

impl Drop for Fetching {
    /// A task cancelled (or the script reloaded) drops this: its
    /// connection closes, waking a read or write blocked on a silent peer,
    /// and the thread stops.
    fn drop(&mut self) {
        // Under the lock: the thread clears `socket` under it before a
        // finished connection goes back to the pool, so no other request's
        // connection is shut down.
        let mut heard = lock(&self.shared);
        heard.cancelled = true;
        if let Some(socket) = heard.socket.take().and_then(|socket| socket.upgrade()) {
            socket.shutdown();
        }
    }
}

thread_local! {
    /// The request this thread makes (a thread a request): where `Tracked`
    /// records the connection it is on.
    static ACTIVE: RefCell<Option<Shared>> = const { RefCell::new(None) };
    /// The shutdown handle of the connection this thread just made.
    static MADE: RefCell<Option<Weak<dyn ShutdownHandle>>> = const { RefCell::new(None) };
    /// Who is asking on this thread (the script, and the rules it's held
    /// to): the resolver reads it, as it runs on this thread.
    static CALLER: RefCell<Option<(Option<String>, Network)>> = const { RefCell::new(None) };
    /// Why the last resolution was refused: the message the script gets,
    /// whole (ureq would put "bad uri:" before it).
    static REFUSED: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Record `socket` as the connection this thread's request is on, unless
/// the request is over.
fn claim(socket: &Weak<dyn ShutdownHandle>) {
    ACTIVE.with_borrow(|active| {
        if let Some(shared) = active {
            let mut heard = lock(shared);
            if !heard.cancelled && !heard.ended {
                heard.socket = Some(socket.clone());
            }
        }
    });
}

/// ureq's connectors, each new connection's shutdown handle kept with it
/// (`Tracked`) as it is registered with the agent.
#[derive(Debug, Default)]
struct Tracking(DefaultConnector);
type Register = dyn Fn(Weak<dyn ShutdownHandle>) -> Result<(), UreqError> + Send + Sync;

impl Connector for Tracking {
    type Out = Box<dyn Transport>;
    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, UreqError> {
        let register = details.register_shutdown.clone();
        let hook: Arc<Register> = Arc::new(move |socket: Weak<dyn ShutdownHandle>| {
            claim(&socket);
            MADE.set(Some(socket.clone()));
            register(socket)
        });
        let tracked = ConnectionDetails {
            uri: details.uri,
            addrs: details.addrs.clone(),
            config: details.config,
            request_level: details.request_level,
            resolver: details.resolver,
            now: details.now,
            timeout: details.timeout,
            current_time: details.current_time.clone(),
            run_connector: details.run_connector.clone(),
            register_shutdown: hook,
        };
        let made = self.0.connect(&tracked, chained)?;
        let socket = MADE.take();
        Ok(made.map(|inner| Box::new(Tracked { inner, socket }) as Box<dyn Transport>))
    }
}

/// A connection that tells the request using it which it is (`claim`), as
/// it reads or writes: a request reusing a pooled connection is on it.
struct Tracked {
    inner: Box<dyn Transport>,
    socket: Option<Weak<dyn ShutdownHandle>>,
}

impl std::fmt::Debug for Tracked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Tracked").field(&self.inner).finish()
    }
}

impl Tracked {
    fn claim(&self) {
        if let Some(socket) = &self.socket {
            claim(socket);
        }
    }
}

impl Transport for Tracked {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }
    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), UreqError> {
        self.claim();
        self.inner.transmit_output(amount, timeout)
    }
    fn maybe_await_input(&mut self, timeout: NextTimeout) -> Result<bool, UreqError> {
        self.claim();
        self.inner.maybe_await_input(timeout)
    }
    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, UreqError> {
        self.claim();
        self.inner.await_input(timeout)
    }
    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }
    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

/// An agent: connections are kept for reuse, each closed alone by its
/// request's cancel (`Tracking`). A status other than 2xx is an answer the
/// script reads (`ok` false), not an error, and a redirect one `send`
/// follows. A read or write waits at most five minutes: a stream may be
/// quiet a while (a model thinking), a peer gone silent for good is not
/// waited on forever.
fn new_agent() -> ureq3::Agent {
    let minutes = |n: u64| Some(std::time::Duration::from_secs(60 * n));
    let config = ureq3::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .user_agent(concat!("Nia/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(std::time::Duration::from_secs(30)))
        .timeout_per_read(minutes(5))
        .timeout_per_write(minutes(5));
    ureq3::Agent::with_parts(config.build(), Tracking::default(), Guarded::default())
}

/// The agent every request goes on.
fn agent() -> ureq3::Agent {
    static AGENT: OnceLock<ureq3::Agent> = OnceLock::new();
    AGENT.get_or_init(new_agent).clone()
}

/// ureq's resolver, with Nia's rule: every address a name resolves to must
/// be one the asking script may reach. A name that resolves somewhere
/// private (a rebound one) is caught here, before anything connects.
#[derive(Debug, Default)]
struct Guarded {
    inner: DefaultResolver,
}

impl Resolver for Guarded {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, UreqError> {
        let addrs = self.inner.resolve(uri, config, timeout)?;
        let Some(host) = uri.host() else { return Ok(addrs) };
        let (script, network) = CALLER.with(|caller| {
            let caller = caller.borrow();
            match caller.as_ref() {
                Some((script, network)) => (script.clone(), Some(network.clone())),
                None => (None, None),
            }
        });
        let Some(network) = network else { return Ok(addrs) };
        for addr in &addrs {
            if let Err(why) = network.address(script.as_deref(), host, addr.ip()) {
                // The script is told the refusal whole.
                REFUSED.with(|refused| *refused.borrow_mut() = Some(why.clone()));
                return Err(UreqError::BadUri(why));
            }
        }
        Ok(addrs)
    }
}

/// Make `request` and read its answer into `heard`, waking its task as
/// each part arrives, until it ends or the task stops listening.
fn read(request: Request, shared: Shared, network: Network, script: Option<String>, preview: Option<Preview>) {
    // Who is asking, for the resolver (it runs on this thread).
    CALLER.with(|caller| *caller.borrow_mut() = Some((script.clone(), network.clone())));
    REFUSED.with(|refused| *refused.borrow_mut() = None);
    ACTIVE.set(Some(shared.clone()));
    let tell = |change: &mut dyn FnMut(&mut Heard)| -> bool {
        let waker = {
            let mut heard = lock(&shared);
            change(&mut heard);
            if heard.cancelled {
                return false;
            }
            heard.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        true
    };
    let response = match send(request, &shared, &network, script.as_deref(), preview.as_ref()) {
        Ok(response) => response,
        Err(error) => {
            // A refused address is said as it is (ureq would put "bad uri:"
            // before it).
            let error = REFUSED.with(|refused| refused.borrow_mut().take()).unwrap_or(error);
            tell(&mut |heard| heard.head = Some(Err(error.clone())));
            return;
        }
    };
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(name, value)| {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            (name.as_str().to_owned(), value)
        })
        .collect();
    let status = response.status().as_u16();
    if !tell(&mut |heard| heard.head = Some(Ok((status, headers.clone())))) {
        return;
    }
    let mut reader = response.into_body().into_reader();
    let mut buffer = vec![0; 16 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => {
                // Done with the connection, which goes back to the pool: a
                // cancel from now on closes nothing.
                tell(&mut |heard| {
                    heard.ended = true;
                    heard.socket = None;
                });
                return;
            }
            Ok(n) => {
                if !tell(&mut |heard| heard.pieces.extend_from_slice(&buffer[..n])) {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => {
                tell(&mut |heard| {
                    heard.failed = Some(error.to_string());
                    heard.ended = true;
                });
                return;
            }
        }
    }
}

/// `location` read against `base`, as a browser would (RFC 3986's reference
/// resolution, as ureq's own redirects do).
fn join_location(base: &Uri, location: &str) -> Result<Uri, String> {
    let bad = || format!("a redirect to a bad location: {location}");
    if let Ok(uri) = location.parse::<Uri>()
        && uri.scheme().is_some()
    {
        return Ok(uri);
    }
    let scheme = base.scheme_str().ok_or_else(bad)?;
    if location.starts_with("//") {
        return format!("{scheme}:{location}").parse().map_err(|_| bad());
    }
    let authority = base.authority().ok_or_else(bad)?;
    let path = if location.starts_with('/') {
        location.to_owned()
    } else {
        let mut parts: Vec<&str> = base.path().split('/').collect();
        if parts.len() > 1 {
            parts.pop();
        }
        for segment in location.split('/') {
            match segment {
                "." => {}
                ".." if parts.len() == 1 => return Err(bad()),
                ".." => {
                    parts.pop();
                }
                segment => parts.push(segment),
            }
        }
        parts.join("/")
    };
    format!("{scheme}://{authority}{path}")
        .parse()
        .map_err(|_| bad())
}

/// `request` sent, redirects followed here, the last answer's head read;
/// how much of its body has gone out told to `shared` as it goes. A
/// redirect goes as ureq's own would: at most ten, without `Authorization`,
/// `Cookie` or `Content-Length`; a 307 or 308 of a request with a body, or
/// of a `DELETE`, is not followed, and any other turns what isn't a `GET`
/// or `HEAD` into a `GET`.
///
/// Every hop is held to the rule before it goes out: the URL (its host and
/// port) and each header the request carries (to the host it goes to). The
/// addresses the host resolves to are held to it too, in the resolver.
fn send(
    request: Request,
    shared: &Shared,
    network: &Network,
    script: Option<&str>,
    preview: Option<&Preview>,
) -> Result<ureq3::http::Response<ureq3::Body>, String> {
    let agent = agent();
    let mut uri: Uri = request.url.parse().map_err(|e: ureq3::http::uri::InvalidUri| e.to_string())?;
    let mut url = request.url.clone();
    let mut method = request.method.to_ascii_uppercase();
    let mut headers = request.headers;
    let mut body = request.body;
    let mut followed = 0;
    // A preview's own requests are refused (the app's script is the
    // preview's while one shows).
    if let Some(why) = preview_refusal(network, script, preview) {
        return Err(why);
    }
    loop {
        if lock(shared).cancelled {
            return Err("cancelled".into());
        }
        // The rule, before anything goes out: the URL, then each header it
        // carries (to the host it goes to).
        network.url(script, &url)?;
        if let Some(host) = uri.host() {
            for (name, _) in &headers {
                network.header(script, host, name)?;
            }
        }
        let response = send_once(&agent, &method, &uri, &headers, body.take(), shared)?;
        let status = response.status().as_u16();
        let location = response.headers().get("location");
        let (300..=399, Some(location)) = (status, location) else {
            return Ok(response);
        };
        if followed == 10 {
            return Err("too many redirects".into());
        }
        followed += 1;
        let location = location.to_str().map_err(|_| "a redirect to a bad location".to_owned())?;
        let next = join_location(&uri, location)?;
        let carries_body = matches!(method.as_str(), "POST" | "PUT" | "PATCH");
        if matches!(status, 307 | 308) {
            if carries_body || method == "DELETE" {
                return Err(format!("a {status} redirect of a {method} isn't followed"));
            }
        } else if method != "GET" && method != "HEAD" {
            method = "GET".into();
        }
        headers.retain(|(name, _)| {
            !["authorization", "cookie", "content-length"]
                .iter()
                .any(|gone| name.eq_ignore_ascii_case(gone))
        });
        uri = next;
        url = uri.to_string();
    }
}

/// One hop of a request.
fn send_once(
    agent: &ureq3::Agent,
    method: &str,
    uri: &Uri,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    shared: &Shared,
) -> Result<ureq3::http::Response<ureq3::Body>, String> {
    let mut builder = ureq3::http::Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    let sent = match body {
        // No body at all (a GET's), not an empty one.
        None => builder.body(()).map(|request| agent.run(request)),
        Some(body) => {
            // Its length said, so it goes length-delimited, not chunked,
            // though read through a counter.
            let total = body.len() as u64;
            if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-length")) {
                builder = builder.header("content-length", total);
            }
            let counted = Counted {
                body: std::io::Cursor::new(body),
                total,
                told: 0,
                shared: shared.clone(),
            };
            builder
                .body(ureq3::SendBody::from_owned_reader(counted))
                .map(|request| agent.run(request))
        }
    };
    sent.map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

/// A request's body read out to the connection, telling the script's task
/// how much has gone, at most a hundred times over the body.
struct Counted {
    body: std::io::Cursor<Vec<u8>>,
    total: u64,
    told: u64,
    shared: Shared,
}

impl Read for Counted {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = self.body.read(buffer)?;
        let sent = self.body.position();
        if sent == self.total || sent - self.told >= (self.total / 100).max(16 * 1024) {
            self.told = sent;
            let waker = {
                let mut heard = lock(&self.shared);
                heard.sent = Some((sent, self.total));
                heard.waker.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// A URL's host and port: what it wrote, or its scheme's.
    #[test]
    fn a_url_s_host_and_port() {
        let t = Target::of("https://example.com/thing").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.written), ("example.com", 443, None));
        assert_eq!(t.entry(), "example.com");
        let t = Target::of("http://example.com:8080/thing").unwrap();
        assert_eq!((t.host.as_str(), t.port, t.written), ("example.com", 8080, Some(8080)));
        assert_eq!(t.entry(), "example.com:8080");
        let t = Target::of("wss://example.com/socket").unwrap();
        assert_eq!((t.host.as_str(), t.port), ("example.com", 443));
        let t = Target::of("http://[::1]:8080/x").unwrap();
        assert_eq!((t.host.as_str(), t.port), ("[::1]", 8080));
        assert_eq!(t.entry(), "[::1]:8080");
        // Another scheme is no reach at all, and neither is a broken URL.
        assert!(Target::of("ftp://example.com/x").is_none());
        assert!(Target::of("example.com/x").is_none());
        assert!(Target::of("not a url").is_none());
    }

    /// A plugin with no host named reaches the internet, never this
    /// device: the rule is plugin-guard's, the engine's own.
    #[test]
    fn a_plugin_with_no_host_named_reaches_the_internet_only() {
        let network = Network::default();
        network.set([("open".to_owned(), Vec::new())]);
        assert!(network.url(Some("open"), "https://example.com/thing").is_ok());
        assert!(network.address(Some("open"), "example.com", ip("93.184.216.34")).is_ok());
        // This device, never.
        let refused = network.address(Some("open"), "localhost", ip("127.0.0.1")).unwrap_err();
        assert!(refused.contains("127.0.0.1"), "{refused}");
    }

    /// A plugin whose manifest names a host reaches it, and no other.
    #[test]
    fn a_plugin_reaches_the_hosts_its_manifest_names() {
        let network = Network::default();
        network.set([("named".to_owned(), vec!["api.example.com".to_owned()])]);
        assert!(network.url(Some("named"), "https://api.example.com/thing").is_ok());
        let refused = network.url(Some("named"), "https://evil.example.com/thing").unwrap_err();
        assert!(refused.contains("network"), "{refused}");
        // Another scheme is no reach at all.
        assert!(network.url(Some("named"), "ftp://api.example.com/thing").is_err());
        // A header it may not set, and one it may.
        assert!(network.header(Some("named"), "api.example.com", "Host").is_err());
        assert!(network.header(Some("named"), "api.example.com", "Accept").is_ok());
    }

    /// A plugin that isn't loaded (withdrawn while a request ran) reaches
    /// nothing.
    #[test]
    fn a_plugin_that_isnt_loaded_reaches_nothing() {
        let network = Network::default();
        let refused = network.url(Some("gone"), "https://example.com/thing").unwrap_err();
        assert_eq!(refused, "gone isn't on, so it can't use the network");
    }

    /// The app's own script isn't held to a plugin's rule, and neither is
    /// no script at all.
    #[test]
    fn the_apps_own_script_isnt_held_to_the_rule() {
        let network = Network::default();
        network.set([("named".to_owned(), vec!["api.example.com".to_owned()])]);
        assert!(network.url(Some("app.luau"), "https://example.com/thing").is_ok());
        assert!(network.address(Some("app.luau"), "localhost", ip("127.0.0.1")).is_ok());
        assert!(network.header(Some("app.luau"), "example.com", "Authorization").is_ok());
        assert!(network.url(None, "https://example.com/thing").is_ok());
        // A plugin of its own is still held to its rule.
        assert!(network.url(Some("named"), "https://example.com/thing").is_err());
    }
}
