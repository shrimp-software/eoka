use super::*;

/// Fewest matches worth one subtree lookup instead of a call per match.
pub(super) const BATCH_MINIMUM: usize = 32;
/// Deepest path from the matches' common ancestor a batched lookup walks.
/// A shadow root may not count towards `DOM.describeNode`'s depth, so a reply
/// nests at most twice this many nodes, each two JSON levels: well inside
/// `serde_json`'s 128-level limit.
pub(super) const BATCH_MAX_DEPTH: usize = 25;
/// How many elements the described subtree may hold per match.
pub(super) const BATCH_RATIO: usize = 10;

/// A described node, as far as the batched lookup walks it.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PathNode {
    #[serde(default)]
    pub(super) backend_node_id: i64,
    #[serde(default)]
    pub(super) node_type: u32,
    #[serde(default)]
    pub(super) local_name: String,
    #[serde(default)]
    pub(super) shadow_root_type: Option<String>,
    #[serde(default)]
    pub(super) shadow_roots: Vec<PathNode>,
    #[serde(default)]
    pub(super) children: Vec<PathNode>,
}

#[derive(serde::Deserialize)]
pub(super) struct BatchPlan {
    pub(super) paths: Vec<Vec<i64>>,
    pub(super) names: Vec<String>,
    pub(super) depth: usize,
}

impl PathNode {
    /// Drops text, comments and other nodes that are not elements from every
    /// `children`, so that a path's step is an index into it.
    pub(super) fn keep_elements(&mut self) {
        self.children.retain(|child| child.node_type == 1);
        for node in self.children.iter_mut().chain(&mut self.shadow_roots) {
            node.keep_elements();
        }
    }

    /// The node `path` leads to: element-child indexes, -1 for the author
    /// shadow root. Needs [`Self::keep_elements`].
    pub(super) fn follow(&self, path: &[i64]) -> Option<&Self> {
        path.iter().try_fold(self, |node, &step| {
            if step < 0 {
                node.shadow_roots
                    .iter()
                    .find(|root| root.shadow_root_type.as_deref() != Some("user-agent"))
            } else {
                node.children.get(usize::try_from(step).ok()?)
            }
        })
    }
}

/// The backend ids of every element in `node`'s array from one
/// `DOM.describeNode` of their common ancestor, instead of a call per match.
/// `None` when that is not cheaper or safer (see `find_all_plan.js`), or when
/// any path fails to lead to an element of the expected name; the caller then
/// describes each match.
pub(super) async fn batched_backend_ids(node: &Node) -> Result<Option<Vec<i64>>> {
    let plan_js = include_str!("../find_all_plan.js");
    let args = |root: bool| {
        vec![
            json!(root),
            json!(BATCH_MINIMUM),
            json!(BATCH_MAX_DEPTH),
            json!(BATCH_RATIO),
        ]
    };
    let plan = node.call(plan_js, args(false)).await?;
    if plan.is_null() {
        return Ok(None);
    }
    let plan: BatchPlan = serde_json::from_value(plan)?;
    let mut params = node.call_params(plan_js, args(true));
    params["returnByValue"] = json!(false);
    params["objectGroup"] = json!(node.group);
    let root: Value = node.session.send("Runtime.callFunctionOn", &params).await?;
    node.called(plan_js);
    call_value(&root)?;
    let Some(root) = root["result"]["objectId"].as_str() else {
        return Ok(None);
    };
    let mut described: Described<PathNode> = node
        .session
        .send(
            "DOM.describeNode",
            &json!({"objectId": root, "depth": plan.depth, "pierce": true}),
        )
        .await?;
    tracing::trace!(
        matches = plan.paths.len(),
        "find_all: one describe of the common ancestor"
    );
    described.node.keep_elements();
    Ok(plan
        .paths
        .iter()
        .zip(&plan.names)
        .map(|(path, name)| {
            described
                .node
                .follow(path)
                .filter(|found| found.node_type == 1 && found.local_name == *name)
                .map(|found| found.backend_node_id)
        })
        .collect())
}
