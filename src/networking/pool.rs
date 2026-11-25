use crate::networking::{error::NetworkError, tcp::TcpConnection, uri::Uri};
use std::collections::HashMap;
use tokio::sync::Mutex;
use std::time::{Duration, Instant};

/// Default timeout for connection and request operations
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Idle connections kept per host, as browsers open up to six.
const IDLE_PER_HOST: usize = 6;
/// Idle connections kept across all hosts.
const IDLE_TOTAL: usize = 64;

/// Keep-alive connections, idle ones kept per scheme, host and port for
/// a while.
pub struct ConnectionPool {
    connections: Mutex<HashMap<String, Vec<PooledConnection>>>,
    max_idle_time: Duration,
    connect_timeout: Duration,
}

struct PooledConnection {
    connection: TcpConnection,
    last_used: Instant,
}

impl ConnectionPool {
    pub fn new() -> Self {
        Self {
            connections: Mutex::new(HashMap::new()),
            max_idle_time: Duration::from_secs(30),
            connect_timeout: DEFAULT_TIMEOUT,
        }
    }

    /// A connection for `uri`: the most recently used idle one, or a new
    /// one. Says whether it was reused, since the server may have closed it.
    pub async fn get(&self, uri: &Uri) -> Result<(TcpConnection, bool), NetworkError> {
        let key = pool_key(uri);
        let mut pool = self.connections.lock().await;
        if let Some(idle) = pool.get_mut(&key) {
            while let Some(pooled) = idle.pop() {
                if pooled.last_used.elapsed() < self.max_idle_time {
                    log::debug!(target: "network", "Reusing pooled connection for {}", key);
                    return Ok((pooled.connection, true));
                }
            }
            pool.remove(&key);
        }
        drop(pool);
        Ok((self.connect(uri).await?, false))
    }

    /// A new connection, bypassing the pool.
    pub async fn connect(&self, uri: &Uri) -> Result<TcpConnection, NetworkError> {
        let key = pool_key(uri);
        log::debug!(target: "network", "Creating new connection for {}", key);
        tokio::time::timeout(self.connect_timeout, TcpConnection::connect(uri))
            .await
            .map_err(|_| NetworkError::Timeout("Connection timed out".to_string()))?
    }

    /// Return a connection to the pool for reuse.
    /// The connection should still be valid (not closed by the server).
    pub async fn put(&self, uri: &Uri, connection: TcpConnection) {
        let key = pool_key(uri);
        let mut pool = self.connections.lock().await;
        let now = Instant::now();
        if pool.values().map(Vec::len).sum::<usize>() >= IDLE_TOTAL {
            for idle in pool.values_mut() {
                idle.retain(|c| now.duration_since(c.last_used) < self.max_idle_time);
            }
            pool.retain(|_, idle| !idle.is_empty());
            if pool.values().map(Vec::len).sum::<usize>() >= IDLE_TOTAL {
                return;
            }
        }
        let idle = pool.entry(key).or_default();
        if idle.len() >= IDLE_PER_HOST {
            idle.remove(0);
        }
        idle.push(PooledConnection {
            connection,
            last_used: now,
        });
    }
}

fn pool_key(uri: &Uri) -> String {
    let port = uri.port().unwrap_or(if uri.scheme() == "https" { 443 } else { 80 });
    format!("{}:{}:{}", uri.scheme(), uri.host(), port)
}

