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
}

impl Prefetch {
    pub(crate) fn new(network: Network) -> Self {
        Self {
            network,
            permits: Arc::new(Semaphore::new(PARALLEL)),
            pending: HashMap::new(),
            done: HashMap::new(),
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

    /// The response for `url`, started now if nothing asked for it before.
    pub(crate) async fn take(&mut self, url: &str) -> Fetched {
        if let Some(done) = self.done.get(url) {
            return done.clone();
        }
        self.start(url);
        let result = match self.pending.remove(url) {
            Some(task) => task.await.unwrap_or_else(|e| Err(e.to_string())),
            None => Err("not requested".to_string()),
        };
        self.done.insert(url.to_string(), result.clone());
        result
    }
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        for task in self.pending.values() {
            task.abort();
        }
    }
}
