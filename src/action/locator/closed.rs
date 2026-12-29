use super::*;

/// Levels of the DOM one `DOM.describeNode` call returns while looking for
/// closed shadow roots. Each level nests the reply's JSON twice, so this keeps
/// a reply well inside `serde_json`'s 128-level limit; deeper documents are
/// walked in more calls instead of failing.
pub(super) const DESCRIBE_DEPTH: u32 = 40;

/// Closed roots resolved into a world at a time.
const CONCURRENT_RESOLVES: usize = 256;

/// The parts of a described node the closed-root walk reads; every other
/// field (attributes, names, values, frame documents) is skipped unbuilt.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TreeNode {
    #[serde(default)]
    pub(super) backend_node_id: i64,
    #[serde(default)]
    pub(super) child_node_count: u64,
    #[serde(default)]
    pub(super) shadow_root_type: Option<String>,
    #[serde(default)]
    pub(super) shadow_roots: Vec<TreeNode>,
    pub(super) children: Option<Vec<TreeNode>>,
}

#[derive(serde::Deserialize)]
pub(super) struct Described<T> {
    pub(super) node: T,
}

impl TreeNode {
    /// Collect closed roots into `roots` and, into `cut`, nodes whose
    /// children the depth limit left out.
    fn collect(&self, roots: &mut Vec<i64>, cut: &mut Vec<i64>) {
        for root in &self.shadow_roots {
            if root.shadow_root_type.as_deref() == Some("closed") {
                roots.push(root.backend_node_id);
            }
            root.collect(roots, cut);
        }
        match &self.children {
            Some(children) => {
                for child in children {
                    child.collect(roots, cut);
                }
            }
            None if self.child_node_count > 0 => cut.push(self.backend_node_id),
            None => {}
        }
        // `contentDocument` is another frame's: not followed.
    }
}

/// The closed shadow roots of the world's document, nested ones included,
/// as objects in the world (and the node's object group). Child frames'
/// documents are left to their own worlds.
pub(super) async fn closed_shadow_roots(node: &Node, world: &World) -> Result<Vec<String>> {
    let document: Value = node
        .session
        .send(
            "Runtime.evaluate",
            &json!({"expression":"document","contextId":world.context,"objectGroup":node.group}),
        )
        .await?;
    let Some(document) = document["result"]["objectId"].as_str() else {
        return Ok(Vec::new());
    };
    let key = (
        node.session.session_id().as_str().to_owned(),
        world.context,
        world.token,
    );
    let cached = closed_scans()
        .get(&key)
        .filter(|scan| scan.reusable())
        .map(|scan| scan.ids.clone());
    let ids = if let Some(ids) = cached {
        ids
    } else {
        let started = Instant::now();
        let ids = scan_closed_roots(node, document).await?;
        let scan = ClosedScan {
            finished: Instant::now(),
            cost: started.elapsed(),
            ids: ids.clone(),
        };
        let mut scans = closed_scans();
        if scans.len() >= 512 {
            scans.clear();
        }
        scans.insert(key, scan);
        ids
    };
    let mut roots = Vec::with_capacity(ids.len());
    for ids in ids.chunks(CONCURRENT_RESOLVES) {
        let resolved = futures_util::future::join_all(ids.iter().map(|id| async move {
            node.session
                .send::<_, Value>(
                    "DOM.resolveNode",
                    &json!({"backendNodeId":id,"executionContextId":world.context,"objectGroup":node.group}),
                )
                .await
        }))
        .await;
        for root in resolved {
            match root {
                Ok(root) => roots.extend(root["object"]["objectId"].as_str().map(str::to_owned)),
                Err(error) if classify::is_stale_world(&error) => return Err(error),
                // A root removed since the scan.
                Err(_) => {}
            }
        }
    }
    Ok(roots)
}

/// One scan of a world's document for closed shadow roots.
///
/// Describing the whole document costs Chrome tens of milliseconds on a large
/// page, and a wait for a missing target would otherwise repeat it on every
/// poll, keeping the page's renderer busy. A scan that cost at least
/// [`CLOSED_SCAN_SLOW`] is reused for five times its cost (at most
/// [`CLOSED_SCAN_REUSE`]), so scanning takes at most about a sixth of a
/// wait; a closed root attached meanwhile is found by the next scan. Cheap
/// scans are never reused.
pub(super) struct ClosedScan {
    pub(super) finished: Instant,
    pub(super) cost: Duration,
    pub(super) ids: Vec<i64>,
}

pub(super) const CLOSED_SCAN_SLOW: Duration = Duration::from_millis(20);
pub(super) const CLOSED_SCAN_REUSE: Duration = Duration::from_millis(500);

impl ClosedScan {
    fn reusable(&self) -> bool {
        self.cost >= CLOSED_SCAN_SLOW
            && self.finished.elapsed() < (self.cost * 5).min(CLOSED_SCAN_REUSE)
    }
}

/// The last closed-root scan of each world, keyed by (session id, world
/// context, world token).
pub(super) type ClosedScans = HashMap<(String, i64, u64), ClosedScan>;

pub(super) fn closed_scans() -> MutexGuard<'static, ClosedScans> {
    static SCANS: OnceLock<Mutex<ClosedScans>> = OnceLock::new();
    SCANS.get_or_init(Default::default).lock_unpoisoned()
}

/// Backend ids of the closed shadow roots under `document`, walked in
/// [`DESCRIBE_DEPTH`]-level calls.
pub(super) async fn scan_closed_roots(node: &Node, document: &str) -> Result<Vec<i64>> {
    let mut ids = Vec::new();
    let mut cut = Vec::new();
    describe_subtree(node, json!({"objectId":document}))
        .await?
        .collect(&mut ids, &mut cut);
    // Deeper than one call reaches: continue from each cut node, a level of
    // cut nodes at a time.
    while !cut.is_empty() {
        let described = futures_util::future::try_join_all(
            cut.drain(..)
                .map(|id| describe_subtree(node, json!({"backendNodeId":id}))),
        )
        .await?;
        for tree in &described {
            tree.collect(&mut ids, &mut cut);
        }
    }
    Ok(ids)
}

/// Describe `target` (an `objectId` or `backendNodeId`) [`DESCRIBE_DEPTH`]
/// levels down, piercing shadow roots. A reply nested too deeply to parse (shadow
/// roots and frame documents don't use up depth) is asked for again at half
/// the depth; the cut nodes it leaves are walked by the caller.
pub(super) async fn describe_subtree(node: &Node, mut target: Value) -> Result<TreeNode> {
    let mut depth = DESCRIBE_DEPTH;
    loop {
        target["depth"] = json!(depth);
        target["pierce"] = json!(true);
        match node
            .session
            .send::<_, Described<TreeNode>>("DOM.describeNode", &target)
            .await
        {
            Err(error) if error.code() == ErrorCode::Serialization && depth > 1 => depth /= 2,
            result => return result.map(|described| described.node),
        }
    }
}
