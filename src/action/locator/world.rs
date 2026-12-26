use super::*;

pub(super) const AMBIGUOUS: &str = "eoka: ambiguous locator";
pub(super) const WORLD_MISMATCH: &str = "eoka: stale isolated world";
/// Returns an observer whose `seen` turns true on the first trusted
/// `mousemove` or `mouseover` at the target; `dispose` (or 30s) removes it.
/// It listens at the target's root node: outside a shadow root an event names
/// the shadow host instead of the target.
pub(super) const ARM_HOVER: &str = "function(){const target=this;const state={seen:false};const doc=this.getRootNode();const handler=e=>{if(e.isTrusted && (e.target===target || target.contains(e.target))){state.seen=true;state.dispose()}};const timer=setTimeout(()=>state.dispose(),30000);state.dispose=()=>{clearTimeout(timer);doc.removeEventListener('mousemove',handler,true);doc.removeEventListener('mouseover',handler,true)};doc.addEventListener('mousemove',handler,true);doc.addEventListener('mouseover',handler,true);return state}";
/// Throws `stale` unless the world's token is `token`; otherwise reports
/// whether the node is connected, in this world's document, or in another
/// frame's document.
pub(super) const CHECK_WORLD: &str = "function(token,stale){if(globalThis.__eoka_world!==token){throw new Error(stale)}const view=this.ownerDocument.defaultView;return {connected:this.isConnected===true,own:this.ownerDocument===document,framed:view!==null&&view!==window}}";

/// [`CHECK_WORLD`], with the node's properties when it is connected and in
/// this world's document.
pub(super) fn check_and_read() -> &'static str {
    static CHECK: OnceLock<String> = OnceLock::new();
    CHECK.get_or_init(|| {
        format!("function(token,stale){{const state=({CHECK_WORLD}).call(this,token,stale);if(state.own&&state.connected)state.properties=({PROPERTIES}).call(this);return state}}")
    })
}

#[derive(Clone, Copy)]
pub(super) struct World {
    pub(super) context: i64,
    pub(super) token: u64,
    /// Created by this lookup rather than taken from the cache.
    pub(super) fresh: bool,
}

/// Whether `world` still exists and is eoka's: its token answers.
pub(super) async fn world_answers(session: &Session, world: World) -> bool {
    session
        .send::<_, Value>(
            "Runtime.evaluate",
            &json!({"expression":"globalThis.__eoka_world","contextId":world.context,"returnByValue":true}),
        )
        .await
        .is_ok_and(|reply| reply["result"]["value"].as_u64() == Some(world.token))
}

/// Cached worlds keyed by (session id, frame id).
pub(super) fn worlds() -> MutexGuard<'static, HashMap<(String, String), World>> {
    static WORLDS: OnceLock<Mutex<HashMap<(String, String), World>>> = OnceLock::new();
    WORLDS.get_or_init(Default::default).lock_unpoisoned()
}

/// The cached eoka isolated world for a frame. A new one is `fresh`: it has no
/// token and is not cached until [`name_world`] has run.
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
    if let Some(world) = worlds().get(&key).copied() {
        return Ok(world);
    }
    Ok(World {
        context: session.create_isolated_world(frame_id).await?,
        token: fastrand::u64(1..u64::MAX >> 11),
        fresh: true,
    })
}

/// Sets the token inside a fresh world and caches the world.
pub(super) async fn name_world(session: &Session, frame_id: &str, world: World) -> Result<()> {
    let name = format!("globalThis.__eoka_world={}", world.token);
    session
        .send::<_, Value>(
            "Runtime.evaluate",
            &json!({"expression":name,"contextId":world.context}),
        )
        .await?;
    let key = (
        session.session_id().as_str().to_owned(),
        frame_id.to_owned(),
    );
    let mut cache = worlds();
    if cache.len() >= 512 {
        cache.clear();
    }
    cache.insert(
        key,
        World {
            fresh: false,
            ..world
        },
    );
    Ok(())
}

pub(super) fn forget_isolated_world(session: &Session, frame_id: &str) {
    worlds().remove(&(
        session.session_id().as_str().to_owned(),
        frame_id.to_owned(),
    ));
}
