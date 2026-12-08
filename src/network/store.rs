use std::collections::{BTreeMap, HashMap};

use super::CapturedRequest;
use crate::cdp::types::{
    NetworkLoadingFailedEvent, NetworkLoadingFinishedEvent, NetworkRequestWillBeSentEvent,
    NetworkResponseReceivedEvent,
};

/// Bounded request store, evicting the oldest entry (in-flight or complete).
pub(super) struct RequestStore {
    capacity: usize,
    next: u64,
    /// Insertion order: sequence number -> request id.
    order: BTreeMap<u64, String>,
    /// Request id -> (sequence number, request).
    pub(super) requests: HashMap<String, (u64, CapturedRequest)>,
    pub(super) evicted: u64,
    pub(super) failed: u64,
}

impl RequestStore {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            next: 0,
            order: BTreeMap::new(),
            requests: HashMap::new(),
            evicted: 0,
            failed: 0,
        }
    }

    /// Apply one CDP event; `false` if it is not a recognised, well-formed
    /// Network event.
    pub(super) fn apply(&mut self, method: &str, params: &serde_json::Value) -> bool {
        use serde::Deserialize;
        match method {
            "Network.requestWillBeSent" => {
                let Ok(e) = NetworkRequestWillBeSentEvent::deserialize(params) else {
                    return false;
                };
                // Redirects re-fire with the same request_id; keep the original entry.
                if self.requests.contains_key(&e.request_id) {
                    tracing::trace!(
                        "Ignoring redirect requestWillBeSent for {} (keeping original)",
                        e.request_id
                    );
                    return true;
                }
                while self.requests.len() >= self.capacity {
                    let Some((_, oldest)) = self.order.pop_first() else {
                        break;
                    };
                    self.requests.remove(&oldest);
                    self.evicted += 1;
                }
                let request = CapturedRequest {
                    request_id: e.request_id.as_str().into(),
                    url: e.request.url,
                    method: e.request.method,
                    headers: e.request.headers,
                    post_data: e.request.post_data,
                    resource_type: e.r#type,
                    status: None,
                    status_text: None,
                    response_headers: None,
                    mime_type: None,
                    timestamp: e.timestamp,
                    complete: false,
                };
                let sequence = self.next;
                self.next += 1;
                self.order.insert(sequence, e.request_id.clone());
                self.requests.insert(e.request_id, (sequence, request));
                true
            }
            "Network.responseReceived" => {
                let Ok(e) = NetworkResponseReceivedEvent::deserialize(params) else {
                    return false;
                };
                if let Some((_, req)) = self.requests.get_mut(&e.request_id) {
                    req.status = Some(e.response.status);
                    req.status_text = Some(e.response.status_text);
                    req.response_headers = Some(e.response.headers);
                    req.mime_type = e.response.mime_type;
                }
                true
            }
            "Network.loadingFinished" => {
                let Ok(e) = NetworkLoadingFinishedEvent::deserialize(params) else {
                    return false;
                };
                // Completed entries stay (up to the bound) so their bodies can be read.
                if let Some((_, req)) = self.requests.get_mut(&e.request_id) {
                    req.complete = true;
                }
                true
            }
            "Network.loadingFailed" => {
                let Ok(e) = NetworkLoadingFailedEvent::deserialize(params) else {
                    return false;
                };
                if let Some((sequence, _)) = self.requests.remove(&e.request_id) {
                    self.order.remove(&sequence);
                    self.failed += 1;
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn get(&self, request_id: &str) -> Option<CapturedRequest> {
        self.requests.get(request_id).map(|(_, r)| r.clone())
    }

    /// Retained requests, oldest first.
    pub(super) fn all(&self) -> Vec<CapturedRequest> {
        self.order.values().filter_map(|id| self.get(id)).collect()
    }

    /// Remove and return completed requests, oldest first.
    pub(super) fn drain_completed(&mut self) -> Vec<CapturedRequest> {
        let mut done = Vec::new();
        self.order.retain(|_, id| {
            if !self.requests.get(id).is_some_and(|(_, r)| r.complete) {
                return true;
            }
            done.extend(self.requests.remove(id).map(|(_, r)| r));
            false
        });
        done
    }

    pub(super) fn find(
        &self,
        predicate: &dyn Fn(&CapturedRequest) -> bool,
    ) -> Option<CapturedRequest> {
        self.order
            .values()
            .filter_map(|id| self.requests.get(id))
            .map(|(_, r)| r)
            .find(|r| predicate(r))
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sent(store: &mut RequestStore, id: &str, url: &str) {
        let params = json!({
            "requestId": id,
            "request": {"url": url, "method": "GET", "headers": {}},
            "timestamp": 1.0,
            "type": "Document",
        });
        assert!(store.apply("Network.requestWillBeSent", &params));
    }

    fn finished(store: &mut RequestStore, id: &str) {
        let params = json!({"requestId": id, "timestamp": 2.0, "encodedDataLength": 1});
        assert!(store.apply("Network.loadingFinished", &params));
    }

    fn failed(store: &mut RequestStore, id: &str) {
        let params = json!({"requestId": id, "errorText": "net::ERR_FAILED"});
        assert!(store.apply("Network.loadingFailed", &params));
    }

    fn ids(store: &RequestStore) -> Vec<String> {
        store
            .all()
            .into_iter()
            .map(|r| r.request_id.into_string())
            .collect()
    }

    /// Regression: eviction removed an arbitrary `HashMap` entry instead of the
    /// oldest, and completed requests were never removed at all.
    #[test]
    fn test_store_evicts_oldest_first_including_completed() {
        let mut store = RequestStore::new(3);
        for i in 0..5 {
            let id = format!("r{i}");
            sent(&mut store, &id, &format!("https://x.test/{i}"));
            finished(&mut store, &id);
        }
        assert_eq!(ids(&store), ["r2", "r3", "r4"]);
        assert_eq!(store.evicted, 2);

        // A failed request frees its slot without disturbing the order.
        failed(&mut store, "r3");
        sent(&mut store, "r5", "https://x.test/5");
        assert_eq!(ids(&store), ["r2", "r4", "r5"]);
        assert_eq!((store.evicted, store.failed), (2, 1));

        let drained: Vec<_> = store
            .drain_completed()
            .into_iter()
            .map(|r| r.request_id)
            .collect();
        assert_eq!(drained, ["r2", "r4"], "r5 is still in flight");
        assert_eq!(store.all().len(), 1);
    }

    #[test]
    fn test_store_redirect_keeps_the_original_entry() {
        let mut store = RequestStore::new(4);
        sent(&mut store, "r1", "https://x.test/start");
        sent(&mut store, "r1", "https://x.test/redirected");
        let all = store.all();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].url, "https://x.test/start");
    }

    #[test]
    fn test_store_response_fills_status_and_mime_type() {
        let mut store = RequestStore::new(4);
        sent(&mut store, "r1", "https://x.test/");
        let params = json!({
            "requestId": "r1",
            "response": {
                "status": 404,
                "statusText": "Not Found",
                "headers": {"content-type": "text/html"},
                "mimeType": "text/html",
            },
        });
        assert!(store.apply("Network.responseReceived", &params));
        let request = store.get("r1").unwrap();
        assert_eq!(request.status, Some(404));
        assert_eq!(request.status_text.as_deref(), Some("Not Found"));
        assert_eq!(request.mime_type.as_deref(), Some("text/html"));
        assert_eq!(
            request.response_headers.unwrap()["content-type"],
            "text/html"
        );
        assert!(!request.complete);
    }

    #[test]
    fn test_store_finished_requests_are_complete_and_retained() {
        let mut store = RequestStore::new(4);
        sent(&mut store, "r1", "https://x.test/");
        finished(&mut store, "r1");
        assert!(store.get("r1").unwrap().complete);
        assert_eq!(ids(&store), ["r1"]);
    }

    #[test]
    fn test_store_failed_requests_are_removed_and_counted() {
        let mut store = RequestStore::new(4);
        sent(&mut store, "r1", "https://x.test/");
        failed(&mut store, "r1");
        assert!(store.get("r1").is_none());
        assert!(store.all().is_empty());
        assert_eq!(store.failed, 1);
    }

    #[test]
    fn test_store_rejects_unknown_and_malformed_events() {
        let mut store = RequestStore::new(4);
        assert!(!store.apply("Network.dataReceived", &json!({"requestId": "r1"})));
        assert!(!store.apply("Network.requestWillBeSent", &json!({"requestId": "r1"})));
        assert!(store.all().is_empty());
    }
}
