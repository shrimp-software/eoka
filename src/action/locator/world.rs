use super::*;

mod kept;
pub(super) use kept::{mark, Kept};

pub(super) const AMBIGUOUS: &str = "eoka: ambiguous locator";
pub(super) const WORLD_MISMATCH: &str = "eoka: stale isolated world";
/// Returns an observer whose `seen` turns true on the first trusted
/// `mousemove` or `mouseover` at the target, its label, or the shape a label in
/// a drawing is written on; `dispose` (or 30s) removes it. It listens at the target's root node: outside a shadow root an event names
/// the shadow host instead of the target.
pub(super) const ARM_HOVER: &str = concat!("function(){", include_str!("../written_on.js"), "const target=this;const state={seen:false};const doc=this.getRootNode();const handler=e=>{const path=e.composedPath();if(e.isTrusted && (path.some(n=>n===target || (n.localName==='label' && n.control===target)) || writtenOn(target,path[0]))){state.seen=true;state.dispose()}};globalThis.__eoka_timers=(globalThis.__eoka_timers||0)+1;const timer=setTimeout(()=>state.dispose(),30000);state.dispose=()=>{clearTimeout(timer);doc.removeEventListener('mousemove',handler,true);doc.removeEventListener('mouseover',handler,true)};doc.addEventListener('mousemove',handler,true);doc.addEventListener('mouseover',handler,true);return state}");
/// Throws `stale` unless the world holds `token` as [`mark`]; otherwise reports
/// whether the node is connected, in this world's document, or in another
/// frame's document.
pub(super) const CHECK_WORLD: &str = "function(mark,token,stale){if(globalThis[mark]!==token){throw new Error(stale)}const view=this.ownerDocument.defaultView;return {connected:this.isConnected===true,own:this.ownerDocument===document,framed:view!==null&&view!==window}}";

#[derive(Clone)]
pub(super) struct World {
    pub(super) context: i64,
    pub(super) token: u64,
    /// Created by this lookup rather than taken from the cache.
    pub(super) fresh: bool,
    pub(super) kept: Kept,
}

/// Whether `world` still exists and is eoka's: its token answers.
pub(super) async fn world_answers(session: &Session, world: &World) -> bool {
    session
        .send::<_, Value>(
            "Runtime.evaluate",
            &json!({"expression":format!("globalThis.{}", mark()),"contextId":world.context,"returnByValue":true}),
        )
        .await
        .is_ok_and(|reply| reply["result"]["value"].as_u64() == Some(world.token))
}

/// Cached worlds keyed by (session id, frame id).
pub(super) fn worlds() -> MutexGuard<'static, HashMap<(String, String), World>> {
    static WORLDS: OnceLock<Mutex<HashMap<(String, String), World>>> = OnceLock::new();
    WORLDS.get_or_init(Default::default).lock_unpoisoned()
}

/// The cached eoka isolated world for a frame, created on first use.
///
/// Creating a world per poll grew Chrome's world list on every 25ms retry.
/// A navigation destroys the world; callers detect that through the token
/// check or a lost-context error and call [`forget_isolated_world`]. The
/// token, set inside the world, also catches a reused context id.
pub(super) async fn isolated_world(session: &Session, frame_id: &str) -> Result<World> {
    let key = (
        session.session_id().as_str().to_owned(),
        frame_id.to_owned(),
    );
    if let Some(world) = worlds().get(&key).cloned() {
        return Ok(world);
    }
    let context = session.create_isolated_world(frame_id).await?;
    // Chrome gives lookups that race here the same world: the first token stays.
    let token = fastrand::u64(1..u64::MAX >> 11);
    let set: Value = session
        .send(
            "Runtime.evaluate",
            &json!({
                "expression":format!("globalThis.{}??={token}", mark()),
                "contextId":context,"returnByValue":true,
            }),
        )
        .await?;
    let token = set["result"]["value"].as_u64().unwrap_or(token);
    let world = World {
        context,
        token,
        fresh: false,
        kept: Kept::default(),
    };
    let mut cache = worlds();
    if cache.len() >= 512 {
        cache.clear();
    }
    cache.insert(key, world.clone());
    Ok(World {
        fresh: true,
        ..world
    })
}

pub(super) fn forget_isolated_world(session: &Session, frame_id: &str) {
    worlds().remove(&(
        session.session_id().as_str().to_owned(),
        frame_id.to_owned(),
    ));
}
