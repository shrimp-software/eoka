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
/// by backend id and as objects in the world (and the node's object group), but
/// for those that `resolve.js` keeps there from an earlier look. `None` when the
/// document has none. Child frames' documents are left to their own worlds.
pub(super) async fn closed_shadow_roots(
    node: &Node,
    world: &World,
) -> Result<Option<Vec<(i64, String)>>> {
    let document: Value = node
        .session
        .send(
            "Runtime.evaluate",
            &json!({"expression":"document","contextId":world.context,"objectGroup":node.group}),
        )
        .await?;
    let Some(document) = document["result"]["objectId"].as_str() else {
        return Ok(None);
    };
    let key = world.number;
    let cached = closed_scans()
        .get(&key)
        .filter(|scan| scan.reusable())
        .map(|scan| scan.ids.clone());
    let ids = if let Some(ids) = cached {
        ids
    } else {
        let started = Instant::now();
        let ids = scan_closed_roots(node, document).await?;
        let cost = started.elapsed();
        let mut scans = closed_scans();
        if scans.len() >= 512 {
            scans.clear();
        }
        let mut handed = scans.remove(&key).map(|scan| scan.handed);
        if let Some(handed) = &mut handed {
            let present: HashSet<_> = ids.iter().collect();
            handed.retain(|id| present.contains(id));
        }
        let scan = ClosedScan {
            finished: Instant::now(),
            cost,
            ids: ids.clone(),
            handed: handed.unwrap_or_default(),
        };
        scans.insert(key, scan);
        ids
    };
    if ids.is_empty() {
        return Ok(None);
    }
    let new: Vec<i64> = {
        let scans = closed_scans();
        let handed = scans.get(&key).map(|scan| &scan.handed);
        ids.into_iter()
            .filter(|id| !handed.is_some_and(|handed| handed.contains(id)))
            .collect()
    };
    let mut roots = Vec::with_capacity(new.len());
    for ids in new.chunks(CONCURRENT_RESOLVES) {
        let resolved = futures_util::future::join_all(ids.iter().map(|id| async move {
            node.session
                .send::<_, Value>(
                    "DOM.resolveNode",
                    &json!({"backendNodeId":id,"executionContextId":world.context,"objectGroup":node.group}),
                )
                .await
        }))
        .await;
        for (id, root) in ids.iter().zip(resolved) {
            match root {
                Ok(root) => roots.extend(
                    root["object"]["objectId"]
                        .as_str()
                        .map(|object| (*id, object.to_owned())),
                ),
                Err(error) if classify::is_stale_world(&error) => return Err(error),
                // A root removed since the scan.
                Err(_) => {}
            }
        }
    }
    Ok(Some(roots))
}

/// Remember that `world` now holds `roots`, which a search was called with.
pub(super) fn note_handed(world: &World, roots: &[(i64, String)]) {
    if roots.is_empty() {
        return;
    }
    if let Some(scan) = closed_scans().get_mut(&world.number) {
        scan.handed.extend(roots.iter().map(|(id, _)| id));
    }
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
    /// Those that the world holds already; see [`note_handed`].
    pub(super) handed: HashSet<i64>,
}

pub(super) const CLOSED_SCAN_SLOW: Duration = Duration::from_millis(20);
pub(super) const CLOSED_SCAN_REUSE: Duration = Duration::from_millis(500);

impl ClosedScan {
    fn reusable(&self) -> bool {
        self.cost >= CLOSED_SCAN_SLOW
            && self.finished.elapsed() < (self.cost * 5).min(CLOSED_SCAN_REUSE)
    }
}

/// The last closed-root scan of each world, keyed by [`World::number`].
pub(super) type ClosedScans = HashMap<u64, ClosedScan>;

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
