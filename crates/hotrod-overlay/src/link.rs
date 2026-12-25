//! Talks to the service on threads of its own, so that the interface never waits.

use std::future::Future;

use anyhow::{Result, anyhow};
use futures_util::StreamExt;
use hotrod_client::Client;
use hotrod_core::task::Event;
use tokio::runtime::Runtime;

pub struct Link {
    client: Client,
    threads: Runtime,
}

impl Link {
    pub fn new() -> Result<Self> {
        Ok(Self { client: Client::new()?, threads: tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()? })
    }

    /// Ask the service something. The result can be awaited on the interface's thread.
    pub async fn ask<T: Send + 'static, F: Future<Output = Result<T>> + Send + 'static>(&self, f: impl FnOnce(Client) -> F) -> Result<T> {
        self.threads.spawn(f(self.client.clone())).await.unwrap_or_else(|e| Err(anyhow!("the request failed: {e}")))
    }

    /// What happens in a task, from its beginning. Ends after its last event or an error.
    pub fn events(&self, task: i64) -> async_channel::Receiver<Result<Event>> {
        let (tx, rx) = async_channel::unbounded();
        let client = self.client.clone();
        self.threads.spawn(async move {
            match client.events(task).await {
                Ok(mut events) => {
                    while let Some(e) = events.next().await {
                        let failed = e.is_err();
                        if tx.send(e).await.is_err() || failed {
                            return;
                        }
                    }
                }
                Err(e) => drop(tx.send(Err(e)).await),
            }
        });
        rx
    }
}
