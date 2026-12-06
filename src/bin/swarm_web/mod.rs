mod http;

use http::{public_url, PublicWeb, Web};
use rs_agent::agent::tool::{AgentTool, ToolExecuteResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, OnceCell, Semaphore};

use super::Result;

#[derive(Clone, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
pub(super) struct Source {
    id: String,
    pub(super) url: String,
    retrieved_at: String,
    pub(super) text: String,
    truncated: bool,
}

#[derive(Clone)]
enum Hit {
    Search(Value),
    Source(Arc<Source>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Argument {
    value: String,
}

type CacheEntry = Arc<OnceCell<Result<Hit>>>;

pub(super) struct Coordinator {
    web: Arc<dyn Web>,
    limit: usize,
    requests: Arc<Mutex<BTreeMap<(String, String), CacheEntry>>>,
    slots: Arc<Semaphore>,
    next_request: Arc<Mutex<tokio::time::Instant>>,
    reads: Mutex<BTreeSet<String>>,
}

impl Coordinator {
    fn new(web: Box<dyn Web>, limit: u32) -> Self {
        Self {
            web: web.into(),
            limit: limit as usize,
            requests: Default::default(),
            slots: Arc::new(Semaphore::new(3)),
            next_request: Arc::new(Mutex::new(tokio::time::Instant::now())),
            reads: Default::default(),
        }
    }

    // Share the run-wide cache, pacing, and limits, but keep a receipt of
    // exactly which pages this assignment read, including cache hits.
    pub(super) fn worker_view(&self) -> Arc<Self> {
        Arc::new(Self {
            web: self.web.clone(),
            limit: self.limit,
            requests: self.requests.clone(),
            slots: self.slots.clone(),
            next_request: self.next_request.clone(),
            reads: Default::default(),
        })
    }

    pub(super) async fn reads(&self) -> BTreeSet<String> {
        self.reads.lock().await.clone()
    }

    async fn get(&self, name: &str, input: Value) -> Result<Hit> {
        let Argument { value } =
            serde_json::from_value(input).map_err(|_| "expected {\"value\":\"...\"}")?;
        let (key, url) = match name {
            "search" => {
                let query = value.split_whitespace().collect::<Vec<_>>().join(" ");
                if query.is_empty() || query.len() > 500 {
                    return Err("search query must be 1–500 bytes".into());
                }
                (query, None)
            }
            "fetch" => {
                let url = public_url(&value)?;
                (url.to_string(), Some(url))
            }
            _ => return Err("unknown web tool".into()),
        };
        let entry = {
            let mut requests = self.requests.lock().await;
            let cache_key = (name.to_string(), key.clone());
            if let Some(entry) = requests.get(&cache_key) {
                entry.clone()
            } else {
                if requests.len() >= self.limit {
                    return Err("shared web request budget exhausted".into());
                }
                requests.entry(cache_key).or_default().clone()
            }
        };
        let hit = entry
            .get_or_init(|| async {
                let _slot = self.slots.acquire().await.map_err(|_| "web queue closed")?;
                {
                    let mut next = self.next_request.lock().await;
                    tokio::time::sleep_until(*next).await;
                    *next = tokio::time::Instant::now() + Duration::from_millis(250);
                }
                tokio::time::timeout(Duration::from_secs(30), async {
                    if let Some(url) = url {
                        let page = self.web.fetch(url).await?;
                        let mut digest = Sha256::new();
                        digest.update(page.url.as_bytes());
                        digest.update([0]);
                        digest.update(page.text.as_bytes());
                        let id = hex::encode(digest.finalize());
                        Ok(Hit::Source(Arc::new(Source {
                            id: format!("S-{}", &id[..24]),
                            url: page.url,
                            retrieved_at: chrono::Utc::now().to_rfc3339(),
                            text: page.text,
                            truncated: page.truncated,
                        })))
                    } else {
                        self.web.search(&key).await.map(Hit::Search)
                    }
                })
                .await
                .map_err(|_| "web request timed out")?
            })
            .await
            .clone()?;
        if let Hit::Source(source) = &hit {
            self.reads.lock().await.insert(source.id.clone());
        }
        Ok(hit)
    }

    pub(super) async fn evidence(&self) -> BTreeMap<String, Source> {
        self.requests
            .lock()
            .await
            .values()
            .filter_map(|entry| match entry.get() {
                Some(Ok(Hit::Source(source))) => Some((source.id.clone(), (**source).clone())),
                _ => None,
            })
            .collect()
    }
}

impl Coordinator {
    pub(super) fn from_environment(limit: u32) -> Result<Arc<Self>> {
        let key = std::env::var("EXA_API_KEY")
            .ok()
            .filter(|key| !key.trim().is_empty())
            .or_else(|| {
                rs_agent::config::Secrets::load()
                    .get_key("exa")
                    .map(str::trim)
                    .filter(|key| !key.is_empty())
                    .map(str::to_owned)
            })
            .ok_or("set EXA_API_KEY or add exa under [api_keys] in ~/.rs-agent/secrets.toml")?;
        Ok(Arc::new(Self::new(Box::new(PublicWeb::new(key)?), limit)))
    }

    pub(super) fn attach(self: &Arc<Self>, agent: &mut rs_agent::agent::AgentLoop) {
        for (name, description) in [
            ("websearch", "Search public pages by query. Results are leads, not evidence."),
            ("webfetch", "Fetch a public URL. Returns dated text and a source ID. Cite exact text from the result."),
        ] {
            agent.register_tool(Arc::new(Tool { name, description, web: self.clone() }));
        }
    }
}

struct Tool {
    name: &'static str,
    description: &'static str,
    web: Arc<Coordinator>,
}

#[async_trait::async_trait]
impl AgentTool for Tool {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        self.description
    }
    fn input_schema(&self) -> Value {
        let field = if self.name == "websearch" {
            "query"
        } else {
            "url"
        };
        json!({"type":"object","properties":{(field):{"type":"string"}},"required":[field],"additionalProperties":false})
    }
    async fn execute(&self, _: &str, args: Value) -> ToolExecuteResult {
        let (kind, field) = if self.name == "websearch" {
            ("search", "query")
        } else {
            ("fetch", "url")
        };
        let Some(value) = args.get(field).and_then(Value::as_str) else {
            return ToolExecuteResult::error(format!("expected {field}"));
        };
        match self.web.get(kind, json!({"value":value})).await {
            Ok(Hit::Search(leads)) => ToolExecuteResult::ok(json!({"leads":leads}).to_string()),
            Ok(Hit::Source(source)) => ToolExecuteResult::ok(json!(&*source).to_string()),
            Err(error) => ToolExecuteResult::error(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture(Arc<AtomicUsize>);

    #[async_trait::async_trait]
    impl Web for Fixture {
        async fn search(&self, _: &str) -> Result<Value> {
            unreachable!("this fixture only fetches")
        }

        async fn fetch(&self, url: reqwest::Url) -> Result<http::Page> {
            self.0.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            Ok(http::Page {
                url: url.to_string(),
                text: "Recorded source text".into(),
                truncated: false,
            })
        }
    }

    #[tokio::test]
    async fn concurrent_workers_share_fetched_evidence_and_the_budget() {
        let calls = Arc::new(AtomicUsize::new(0));
        let web = Coordinator::new(Box::new(Fixture(calls.clone())), 1);
        let (left, right) = tokio::join!(
            web.get("fetch", json!({"value":"https://example.com/"})),
            web.get("fetch", json!({"value":"https://example.com/#other"})),
        );
        let (Hit::Source(left), Hit::Source(right)) = (left.unwrap(), right.unwrap()) else {
            panic!("expected fetched evidence");
        };
        assert_eq!(left.id, right.id);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(web.evidence().await.len(), 1);
        assert!(web
            .get("fetch", json!({"value":"https://example.com/new"}))
            .await
            .is_err());
    }
}
