//! Subresources fetched ahead of use.
//!
//! As soon as a document is parsed, every external script and stylesheet it
//! names starts downloading at once. Scripts still run, and stylesheets still
//! apply, in document order: each waits for its own download. A URL named
//! twice is fetched once. Dropping the prefetch, as a stopped or replaced
//! load does, cancels what is still downloading.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use crate::Network;
use crate::networking::http::Response;

/// Downloads in flight at once, across hosts.
const PARALLEL: usize = 8;

type Fetched = Result<Response, String>;

pub(crate) struct Prefetch {
    network: Network,
    permits: Arc<Semaphore>,
    pending: HashMap<String, JoinHandle<Fetched>>,
    done: HashMap<String, Fetched>,
    /// What the modules looked at import, by address.
    requests: HashMap<String, Result<Vec<String>, String>>,
}

impl Prefetch {
    pub(crate) fn new(network: Network) -> Self {
        Self {
            network,
            permits: Arc::new(Semaphore::new(PARALLEL)),
            pending: HashMap::new(),
            done: HashMap::new(),
            requests: HashMap::new(),
        }
    }

    /// Starts downloading `url` unless it already is.
    pub(crate) fn start(&mut self, url: &str) {
        if self.pending.contains_key(url) || self.done.contains_key(url) {
            return;
        }
        let network = self.network.clone();
        let permits = Arc::clone(&self.permits);
        let owned = url.to_string();
        let task = tokio::spawn(async move {
            let _permit = permits
                .acquire_owned()
                .await
                .map_err(|e| e.to_string())?;
            network.manager.fetch(&owned).await.map_err(|e| e.to_string())
        });
        self.pending.insert(url.to_string(), task);
    }

    /// Waits until the response for `url` is here, starting it if nothing asked for it before.
    /// Dropping the wait keeps the download.
    pub(crate) async fn wait(&mut self, url: &str) {
        self.start(url);
        if let Some(task) = self.pending.get_mut(url) {
            let result = task.await.unwrap_or_else(|e| Err(e.to_string()));
            self.pending.remove(url);
            self.done.insert(url.to_string(), result);
        }
    }

    /// The response for `url`, started now if nothing asked for it before.
    pub(crate) async fn take(&mut self, url: &str) -> Fetched {
        self.wait(url).await;
        self.done.get(url).cloned().unwrap_or_else(|| Err("not requested".to_string()))
    }

    /// The specifiers the module at `url` imports; its source is read once.
    pub(crate) fn module_requests(&mut self, url: &str, source: &str) -> Result<Vec<String>, String> {
        if let Some(known) = self.requests.get(url) {
            return known.clone();
        }
        let requests = liora::realm::Realm::module_requests(source).map_err(|e| crate::script::plain(&e.to_string()));
        self.requests.insert(url.to_string(), requests.clone());
        requests
    }

    /// Waits until the module at `url` (`source` when it is inline) and all it imports are here.
    pub(crate) async fn wait_for_modules(&mut self, url: String, source: Option<String>, map: &crate::import_map::ImportMap) {
        let mut seen = std::collections::HashSet::from([url.clone()]);
        let mut queue = std::collections::VecDeque::from([(url, source)]);
        while let Some((url, known)) = queue.pop_front() {
            let source = match known {
                Some(source) => source,
                None => {
                    self.wait(&url).await;
                    match self.done.get(&url) {
                        _ if self.requests.contains_key(&url) => String::new(),
                        Some(Ok(response)) => crate::networking::body_text(&response.body).into_owned(),
                        _ => continue,
                    }
                }
            };
            for specifier in self.module_requests(&url, &source).unwrap_or_default() {
                if let Some(target) = map.resolve(&specifier, &url) && seen.insert(target.clone()) {
                    self.start(&target);
                    queue.push_back((target, None));
                }
            }
        }
    }
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        for task in self.pending.values() {
            task.abort();
        }
    }
}
