use super::*;
use std::hash::{Hash, Hasher};

mod kept;
pub(super) use kept::{mark, Kept};

pub(super) const AMBIGUOUS: &str = "eoka: ambiguous locator";
pub(super) const WORLD_MISMATCH: &str = "eoka: stale isolated world";
/// Returns an observer whose `seen` turns true on the first trusted
/// `mousemove` or `mouseover` at the target, its label, or the shape a label in
/// a drawing is written on; `dispose` (or 30s) removes it and `listen` starts it anew. It listens at the target's root node: outside a shadow root an event names
/// the shadow host instead of the target.
pub(super) const ARM_HOVER: &str = concat!("function(){", include_str!("../written_on.js"), "const target=this;const state={seen:false};const doc=this.getRootNode();const handler=e=>{const path=e.composedPath();if(e.isTrusted && (path.some(n=>n===target || (n.localName==='label' && n.control===target)) || writtenOn(target,path[0]))){state.seen=true;state.dispose()}};globalThis.__eoka_timers=(globalThis.__eoka_timers||0)+1;const timer=setTimeout(()=>state.dispose(),30000);state.dispose=()=>{clearTimeout(timer);doc.removeEventListener('mousemove',handler,true);doc.removeEventListener('mouseover',handler,true)};state.listen=()=>{state.seen=false;for(const type of ['mousemove','mouseover'])doc.addEventListener(type,handler,true)};state.listen();return state}");
/// Throws [`WORLD_MISMATCH`] unless the world holds its first argument as
/// [`mark`]; otherwise reports whether the node is connected, in this world's
/// document, or in another frame's document. For a node of this document
/// (still in it, if `connected`), `looked` is an array of what `look` returns
/// for the other arguments.
pub(super) fn check_world(kept: &Kept, look: Option<&'static str>, connected: bool) -> String {
    let look = look.map_or_else(String::new, |look| {
        format!(
            "if(state.own&&(state.connected||{}))\
             state.looked=[{}.apply(this,args)];",
            !connected,
            kept.expression(look)
        )
    });
    format!(
        "function(token,...args){{{claim}\
         if(globalThis.{mark}!==token)throw new Error('{WORLD_MISMATCH}');\
         const view=this.ownerDocument.defaultView;\
         const state={{connected:this.isConnected===true,own:this.ownerDocument===document,\
         framed:view!==null&&view!==window}};\
         {look}return state}}",
        claim = kept.claim(),
        mark = mark()
    )
}

#[derive(Clone)]
pub(super) struct World {
    pub(super) context: i64,
    pub(super) token: u64,
    /// Created by this lookup rather than taken from the cache.
    pub(super) fresh: bool,
    /// The session's document count when the world was asked for. Once it
    /// changes, the world is gone with its document.
    pub(super) document: u64,
    /// No other world has this number, unlike a context id or a token.
    pub(super) number: u64,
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

/// Leaves a new world's token there, for a world whose first call is not to
/// come at once or did not get as far as that.
pub(super) async fn claim_world(session: &Session, world: &mut World) -> Result<()> {
    let set: Value = session
        .send(
            "Runtime.evaluate",
            &json!({
                "expression":format!("globalThis.{}??={}", mark(), world.token),
                "contextId":world.context,"returnByValue":true,
            }),
        )
        .await?;
    world.token = set["result"]["value"].as_u64().unwrap_or(world.token);
    world.kept.note_claim();
    Ok(())
}

/// Cached worlds keyed by (session id, frame id).
pub(super) fn worlds() -> MutexGuard<'static, HashMap<(String, String), World>> {
    static WORLDS: OnceLock<Mutex<HashMap<(String, String), World>>> = OnceLock::new();
    WORLDS.get_or_init(Default::default).lock_unpoisoned()
}

/// The token of eoka's world with this context id in a frame. Lookups that
/// race, on any session, get the same world from Chrome and so the same token.
/// Another frame's world, or a page's own under a reused id, has another or none.
fn token(frame_id: &str, context: i64) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    (mark(), frame_id, context).hash(&mut hasher);
    // A script's number holds 53 bits.
    (hasher.finish() >> 11).max(1)
}

fn key(session: &Session, frame_id: &str) -> (String, String) {
    (
        session.session_id().as_str().to_owned(),
        frame_id.to_owned(),
    )
}

/// The cached eoka isolated world for a frame, or a new one, which
/// [`remember_world`] caches once it holds its token.
///
/// Creating a world per poll grew Chrome's world list on every 25ms retry.
/// A navigation destroys the world: one of the page's main frame changes the
/// document count, and callers detect any other through the token check or a
/// lost-context error and call [`forget_isolated_world`]. The token, which the
/// first call sets inside the world, also catches a reused context id.
pub(super) async fn isolated_world(session: &Session, frame_id: &str) -> Result<World> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    // Read first: a world of a newer document is then replaced for nothing,
    // but one of an older document is never kept.
    let document = session
        .transport()
        .document_epoch(session.session_id().as_str());
    let cached = worlds().get(&key(session, frame_id)).cloned();
    if let Some(world) = cached.filter(|world| world.document == document) {
        return Ok(world);
    }
    let context = session.create_isolated_world(frame_id).await?;
    Ok(World {
        context,
        token: token(frame_id, context),
        fresh: true,
        document,
        number: NEXT.fetch_add(1, Ordering::Relaxed),
        kept: Kept::default(),
    })
}

/// Caches a new world that holds its token.
pub(super) fn remember_world(session: &Session, frame_id: &str, world: World) {
    if !world.fresh || !world.kept.claimed() {
        return;
    }
    let mut cache = worlds();
    if cache.len() >= 512 {
        cache.clear();
    }
    cache.insert(
        key(session, frame_id),
        World {
            fresh: false,
            ..world
        },
    );
}

pub(super) fn forget_isolated_world(session: &Session, frame_id: &str) {
    worlds().remove(&key(session, frame_id));
}
