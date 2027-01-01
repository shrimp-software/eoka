use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use futures_util::future::{join, join_all, try_join, try_join3, try_join_all, BoxFuture};
use futures_util::FutureExt;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::evaluate::decode_lenient;
use super::{Area, FrameInfo, FrameSession, Page, PointCheck};
use crate::cdp::transport::OpenQuestion;
use crate::cdp::types::BoxModel;
use crate::cdp::ObjectGroup;
use crate::cdp::{Empty, Frame, FrameTree, RuntimeEvaluateResult, Session};
use crate::error::classify::{self, frame_discovery_raced, frame_left_session};
use crate::error::{Error, ErrorCode, Result};
use crate::util::LockExt;
use crate::FrameId;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Targets {
    target_infos: Vec<FrameTarget>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrameTarget {
    target_id: String,
    r#type: String,
    url: String,
    parent_frame_id: Option<String>,
}

/// Out-of-process frames one capture attaches at a time.
const CONCURRENT_ATTACHES: usize = 32;
/// How long one of them keeps the next waiting, unless it answers sooner: many
/// that hang are then waited for together.
const ATTACH_TURN: Duration = Duration::from_millis(250);

/// An attached session of an out-of-process frame, detached when dropped.
pub(crate) struct AttachedFrame(Session);

impl AttachedFrame {
    /// Attach on a task of its own: a caller that gives up before Chrome
    /// replies still gets the session detached.
    ///
    /// Chrome does not say on a new session that the frame's renderer crashed
    /// earlier; commands to it would just get no answer. `Inspector.enable`
    /// makes it say so at once (`Inspector.targetCrashed`), which fails them
    /// with `target_crashed`. A live renderer needs nothing from it, so nobody
    /// waits for its reply.
    async fn attach(page: &Session, target_id: &str) -> Result<Arc<Self>> {
        let (page, target_id) = (page.clone(), target_id.to_owned());
        tokio::spawn(async move {
            let session = page.attach_frame_target(&target_id).await?;
            let attached = Arc::new(Self(session.clone()));
            tokio::spawn(async move {
                let enabled = session.send::<_, Value>("Inspector.enable", &Empty {});
                if let Err(error) = enabled.await {
                    tracing::debug!("Inspector.enable on a frame failed: {error}");
                }
            });
            Ok(attached)
        })
        .await
        .map_err(|_| Error::cdp_msg("Frame attach task failed"))?
    }
}

impl Drop for AttachedFrame {
    fn drop(&mut self) {
        // `SilentFrames` detaches it, once it has answered.
        if self.0.is_silent() {
            return;
        }
        let session = self.0.clone();
        crate::util::spawn_detached(async move {
            if let Err(error) = session.detach().await {
                tracing::debug!("Frame session detach failed: {error}");
            }
        });
    }
}

/// The out-of-process iframes of a tab that hang: each has left a question
/// unanswered. While the question stays open nobody asks another or waits for
/// the iframe again; its answer ends that.
#[derive(Default)]
pub(crate) struct SilentFrames {
    silent: Vec<SilentFrame>,
    /// The targets of the iframes, hanging or not, where a search of the page
    /// found something, and of those around them.
    used: HashSet<String>,
}

/// It must not own a [`Session`]: the tab's state would keep its own
/// connection, and with it Chrome, alive.
struct SilentFrame {
    target_id: String,
    session_id: String,
    attachment: Weak<AttachedFrame>,
    _question: OpenQuestion,
}

impl SilentFrames {
    /// The session on `target_id`, an iframe of `page`, if it still hangs.
    fn find(page: &Session, target_id: &str) -> Option<Arc<AttachedFrame>> {
        let mut frames = page.silent_frames().lock_unpoisoned();
        let (silent, answered): (Vec<_>, Vec<_>) = std::mem::take(&mut frames.silent)
            .into_iter()
            .partition(|frame| page.transport().is_silent(&frame.session_id));
        frames.silent = silent;
        let found = frames
            .silent
            .iter_mut()
            .find(|it| it.target_id == target_id);
        let found = found.map(|frame| {
            frame.attachment.upgrade().unwrap_or_else(|| {
                let session = page.on_target(target_id, &frame.session_id);
                let attached = Arc::new(AttachedFrame(session));
                frame.attachment = Arc::downgrade(&attached);
                attached
            })
        });
        drop(frames);
        for frame in answered {
            // Whoever still uses the session detaches it.
            if frame.attachment.strong_count() == 0 {
                drop(AttachedFrame(
                    page.on_target(&frame.target_id, &frame.session_id),
                ));
            }
        }
        found
    }

    fn add(page: &Session, frame: &Arc<AttachedFrame>, question: OpenQuestion) {
        let frame = SilentFrame {
            target_id: frame.0.target_id().as_str().to_owned(),
            session_id: frame.0.session_id().as_str().to_owned(),
            attachment: Arc::downgrade(frame),
            _question: question,
        };
        page.silent_frames().lock_unpoisoned().silent.push(frame);
    }

    /// Whether a search of `page` found something in the iframe `target_id` or
    /// in one inside it.
    pub(crate) fn is_used(page: &Session, target_id: &str) -> bool {
        let frames = page.silent_frames().lock_unpoisoned();
        frames.used.contains(target_id)
    }
}

/// Which frame of a page is inside which: id, parent and target.
pub(crate) struct Outline(Vec<(FrameId, Option<FrameId>, String)>);

impl Outline {
    pub(crate) fn of(frames: &[FrameSession]) -> Self {
        let place = |frame: &FrameSession| {
            let target = frame.session.target_id().as_str().to_owned();
            (frame.info.id.clone(), frame.info.parent_id.clone(), target)
        };
        Self(frames.iter().map(place).collect())
    }

    /// A search found something in the frame `id`; see
    /// [`SilentFrames::is_used`].
    pub(crate) fn found_in(&self, page: &Page, id: &str) {
        let mut frames = page.session.silent_frames().lock_unpoisoned();
        // Frames that are gone.
        frames
            .used
            .retain(|used| self.0.iter().any(|(_, _, target)| target == used));
        let mut next = Some(id);
        while let Some((_, parent, target)) =
            next.and_then(|id| self.0.iter().find(|(frame, ..)| frame.as_str() == id))
        {
            frames.used.insert(target.clone());
            next = parent.as_ref().map(FrameId::as_str);
        }
    }
}

struct Entry {
    info: FrameInfo,
    session: Session,
    attachment: Option<Arc<AttachedFrame>>,
}

/// A page's frames in tree order.
struct Snapshot(Vec<Entry>);

impl Snapshot {
    /// The way from the frame `id` up to the page's main frame.
    fn path(&self, id: &str) -> Option<Vec<PathFrame>> {
        let mut path = Vec::new();
        let mut id = Some(id);
        while let Some(wanted) = id {
            let entry = self
                .0
                .iter()
                .find(|entry| entry.info.id.as_str() == wanted)?;
            path.push(PathFrame {
                id: wanted.to_owned(),
                session: Some(entry.session.clone()),
                attachment: entry.attachment.clone(),
            });
            id = entry.info.parent_id.as_ref().map(FrameId::as_str);
        }
        Some(path)
    }

    /// Read again when a frame goes away or moves in between, so that what
    /// replaced it is not missed. A page may replace iframes faster than they
    /// can be read, so the last time the frames that were removed are left out.
    async fn capture(page: &Page) -> Result<Self> {
        for attempt in 0..3 {
            match Self::capture_once(page, attempt == 2).await {
                Err(error) if frame_discovery_raced(&error) && attempt < 2 => {}
                Ok(None) => {}
                Ok(Some(snapshot)) => return Ok(snapshot),
                Err(error) => return Err(error),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        unreachable!()
    }

    /// Whether an iframe the page's child setup is attached to is missing. One
    /// that changes process is no target yet when Chrome lists those, and may
    /// have left the document around it when that is read.
    fn lacks_a_child(&self, page: &Page) -> bool {
        let has = |id: &str| self.0.iter().any(|entry| entry.info.id.as_str() == id);
        page.session.has_child_frame_outside(has)
    }

    /// `None` when an iframe is missing, except the `last` time.
    async fn capture_once(page: &Page, last: bool) -> Result<Option<Self>> {
        let discovery = Discovery::read(&page.session).await?;
        let ids = discovery.targets.iter().map(|t| t.target_id.clone());
        let known: HashSet<String> = ids.collect();
        let snapshot = discovery.walk(&page.session, last).await?;
        if last {
            return Ok(Some(snapshot));
        }
        let lacks_one = if page.session.hears_children() {
            snapshot.lacks_a_child(page)
        } else {
            // Without child setup, as in plain mode, only Chrome's list tells.
            // It is one more round trip, so only for a page that has iframes in
            // other processes: those take long enough to read.
            snapshot.0.iter().any(|entry| entry.attachment.is_some())
                && snapshot.lacks_a_new_target(page, &known).await?
        };
        Ok((!lacks_one).then_some(snapshot))
    }

    /// Whether Chrome lists an iframe of this page now that is not in `known`,
    /// its list from before the walk, and that the walk did not find either.
    async fn lacks_a_new_target(&self, page: &Page, known: &HashSet<String>) -> Result<bool> {
        let has = |id: &str| self.0.iter().any(|entry| entry.info.id.as_str() == id);
        let targets = iframe_targets(&page.session).await?;
        Ok(targets.iter().any(|target| {
            !known.contains(&target.target_id)
                && !has(&target.target_id)
                && target.parent_frame_id.as_deref().is_some_and(has)
        }))
    }
}

/// The iframe targets Chrome lists and a page's own frame tree: one round trip.
struct Discovery {
    targets: Vec<FrameTarget>,
    root: FrameTree,
}

impl Discovery {
    async fn read(page: &Session) -> Result<Self> {
        let (targets, root) = try_join(iframe_targets(page), page.get_frame_tree()).await?;
        Ok(Self { targets, root })
    }

    /// Attach to every out-of-process frame and read the trees below them.
    /// A frame removed meanwhile fails the walk, or is left out.
    async fn walk(self, page: &Session, leave_out_removed: bool) -> Result<Snapshot> {
        let walk = Walk {
            page,
            leave_out_removed,
            targets: self.targets,
            seen: Mutex::default(),
            asked: Mutex::default(),
            attaches: Arc::new(Semaphore::new(CONCURRENT_ATTACHES)),
        };
        walk.subtree(self.root, None, page.clone(), None)
            .await
            .map(Snapshot)
    }

    /// The way from the frame `id` up to the page's main frame, or `None`
    /// when one of the frames on it is in neither list: it shares another
    /// out-of-process frame's session, is changing process, or is not in this
    /// page.
    fn path(&self, page: &Session, id: &str) -> Option<Vec<PathFrame>> {
        let mut path: Vec<PathFrame> = Vec::new();
        let mut id = id;
        loop {
            if path.iter().any(|frame| frame.id == id) {
                return None;
            }
            let target = self.targets.iter().find(|t| t.target_id == id);
            path.push(PathFrame {
                id: id.to_owned(),
                session: target.is_none().then(|| page.clone()),
                attachment: None,
            });
            id = match target {
                Some(target) => target.parent_frame_id.as_deref()?,
                None if self.root.frame.id == id => return Some(path),
                None => parent_in(&self.root, id)?,
            };
        }
    }
}

/// The iframes of any page that Chrome lists as targets of their own.
async fn iframe_targets(page: &Session) -> Result<Vec<FrameTarget>> {
    let listed: Targets = page
        .transport()
        .send("Target.getTargets", &Empty {})
        .await?;
    let mut targets = listed.target_infos;
    targets.retain(|target| target.r#type == "iframe");
    Ok(targets)
}

/// The parent of the frame `id` in `tree`.
fn parent_in<'a>(tree: &'a FrameTree, id: &str) -> Option<&'a str> {
    if tree.child_frames.iter().any(|child| child.frame.id == id) {
        return Some(&tree.frame.id);
    }
    tree.child_frames
        .iter()
        .find_map(|child| parent_in(child, id))
}

/// A frame on the way from one frame up to its page's main frame.
pub(crate) struct PathFrame {
    id: String,
    /// The session that owns its document; `None` until attached for a frame
    /// that is a target of its own.
    session: Option<Session>,
    attachment: Option<Arc<AttachedFrame>>,
}

impl PathFrame {
    /// Whether this is the frame `id`.
    pub(crate) fn is(&self, id: &str) -> bool {
        self.id == id
    }

    async fn attach(&mut self, page: &Session) -> Result<()> {
        if self.session.is_none() {
            let attached = AttachedFrame::attach(page, &self.id).await?;
            self.session = Some(attached.0.clone());
            self.attachment = Some(attached);
        }
        Ok(())
    }

    fn session(&self) -> Result<&Session> {
        self.session
            .as_ref()
            .ok_or_else(|| Error::cdp_msg("Frame session is not attached"))
    }
}

/// One walk down a page's frames. Sibling subtrees are walked together.
struct Walk<'a> {
    page: &'a Session,
    leave_out_removed: bool,
    targets: Vec<FrameTarget>,
    seen: Mutex<HashSet<String>>,
    /// The frames asked for their trees ahead of the walk.
    asked: Mutex<HashMap<String, JoinHandle<Result<OwnTree>>>>,
    attaches: Arc<Semaphore>,
}

/// An out-of-process frame and its own tree: `None` when it hangs.
type OwnTree = (Arc<AttachedFrame>, Result<Option<FrameTree>>);

impl Drop for Walk<'_> {
    /// No frame that is not attached to by now is asked.
    fn drop(&mut self) {
        self.attaches.close();
    }
}

impl Walk<'_> {
    /// `tree`'s frame and everything below it, in tree order. `session` and
    /// `attachment` are its parent's.
    fn subtree(
        &self,
        mut tree: FrameTree,
        parent: Option<FrameId>,
        mut session: Session,
        mut attachment: Option<Arc<AttachedFrame>>,
    ) -> BoxFuture<'_, Result<Vec<Entry>>> {
        async move {
            let id = tree.frame.id.clone();
            if id.is_empty() || !self.seen.lock_unpoisoned().insert(id.clone()) {
                return Err(Error::cdp_msg("Invalid or duplicate frame in tree"));
            }
            if *session.target_id() != id && self.targets.iter().any(|t| t.target_id == id) {
                self.ask_below(&id);
                let above = session;
                let (attached, own) = match self.own_tree(&id).await {
                    Err(error) if self.leaves_out(&id, &above, &error).await => {
                        return Ok(Vec::new());
                    }
                    answer => answer?,
                };
                session = attached.0.clone();
                attachment = Some(attached);
                match own {
                    Ok(Some(own)) if own.frame.id != id => {
                        return Err(Error::coded(
                            ErrorCode::PreconditionFailed,
                            "Frame target changed while attaching",
                        ));
                    }
                    Ok(Some(own)) => tree = own,
                    Ok(None) => tracing::debug!("frame {id} does not answer"),
                    // The documents in its process are gone, those of the
                    // frames inside it included. What Chrome lists is all
                    // there is.
                    Err(error) if error.code() == ErrorCode::TargetCrashed => {
                        tracing::debug!("frame {id} has crashed");
                    }
                    Err(error) if self.leaves_out(&id, &above, &error).await => {
                        return Ok(Vec::new());
                    }
                    Err(error) => return Err(error),
                }
            }
            self.add_child_targets(&mut tree);
            let id = FrameId::from(id);
            // Every subtree is awaited, even past a failure: dropping one
            // mid-attach would leave its cleanup to run behind a retry.
            let below = join_all(tree.child_frames.into_iter().map(|child| {
                self.subtree(child, Some(id.clone()), session.clone(), attachment.clone())
            }))
            .await;
            let mut entries = vec![Entry {
                info: FrameInfo {
                    id,
                    parent_id: parent,
                    url: tree.frame.full_url(),
                    name: tree.frame.name,
                },
                session,
                attachment,
            }];
            for subtree in below {
                entries.extend(subtree?);
            }
            Ok(entries)
        }
        .boxed()
    }

    /// Whether the out-of-process frame `id`, which could not be read because of
    /// `error`, is left out because it was removed. `above` is the session of
    /// the document around it, which still knows a frame that only moved to
    /// another process. When that document has left too, it took the frame along.
    async fn leaves_out(&self, id: &str, above: &Session, error: &Error) -> bool {
        if !self.leave_out_removed || !frame_discovery_raced(error) {
            return false;
        }
        let owner: Result<Value> = above
            .send("DOM.getFrameOwner", &json!({"frameId": id}))
            .await;
        owner.is_err_and(|error| {
            let around = above.session_id() != self.page.session_id();
            classify::frame_removed(&error) || (around && frame_left_session(&error))
        })
    }

    /// Ask the out-of-process frames inside `id` that Chrome lists there, at
    /// every depth, without waiting for `id` itself. When several hang, such as
    /// those that share a process, the walk waits as long as for one.
    fn ask_below(&self, id: &str) {
        let mut parents = vec![id];
        while let Some(parent) = parents.pop() {
            for target in &self.targets {
                let id = target.target_id.as_str();
                if target.parent_frame_id.as_deref() != Some(parent)
                    || self.asked.lock_unpoisoned().contains_key(id)
                    || self.seen.lock_unpoisoned().contains(id)
                {
                    continue;
                }
                let asked = self.ask(id);
                self.asked.lock_unpoisoned().insert(id.to_owned(), asked);
                parents.push(id);
            }
        }
    }

    /// Attach to the out-of-process frame `id` and read its own tree. Only it
    /// knows the same-process frames inside it, but the rest of the page can be
    /// used without them.
    async fn own_tree(&self, id: &str) -> Result<OwnTree> {
        let asked = self.asked.lock_unpoisoned().remove(id);
        let asked = asked.unwrap_or_else(|| self.ask(id));
        asked
            .await
            .map_err(|_| Error::cdp_msg("Frame tree task failed"))?
    }

    /// [`Self::own_tree`] on a task of its own: a caller that gives up before
    /// the iframe counts as silent still spares the next one the wait.
    fn ask(&self, id: &str) -> JoinHandle<Result<OwnTree>> {
        let (page, id) = (self.page.clone(), id.to_owned());
        let attaches = Arc::clone(&self.attaches);
        tokio::spawn(async move {
            if let Some(silent) = SilentFrames::find(&page, &id) {
                return Ok((silent, Ok(None)));
            }
            let given_up = || Error::cdp_msg("Frame walk was given up");
            let slot = Arc::clone(&attaches).acquire_owned().await;
            let slot = slot.map_err(|_| given_up())?;
            let attached = AttachedFrame::attach(&page, &id).await?;
            if attaches.is_closed() {
                return Err(given_up());
            }
            let used = SilentFrames::is_used(&page, &id);
            let tree = {
                let mut tree = std::pin::pin!(attached.0.ask_frame_tree(used));
                let soon = tokio::time::timeout(ATTACH_TURN, tree.as_mut()).await;
                drop(slot);
                match soon {
                    Ok(tree) => tree,
                    Err(_) => tree.await,
                }
            };
            let tree = tree.map(|tree| match tree {
                Ok(tree) => Some(tree),
                Err(question) => {
                    SilentFrames::add(&page, &attached, question);
                    None
                }
            });
            Ok((attached, tree))
        })
    }

    /// Add the out-of-process children a session's own tree leaves out.
    fn add_child_targets(&self, tree: &mut FrameTree) {
        for target in &self.targets {
            if target.parent_frame_id.as_deref() == Some(tree.frame.id.as_str())
                && !tree
                    .child_frames
                    .iter()
                    .any(|child| child.frame.id == target.target_id)
            {
                tree.child_frames.push(FrameTree {
                    frame: Frame {
                        id: target.target_id.clone(),
                        name: None,
                        url: target.url.clone(),
                        url_fragment: None,
                        loader_id: None,
                    },
                    child_frames: Vec::new(),
                });
            }
        }
    }
}

/// The way from a frame up to its page with everything found that measuring it
/// takes, so that a measurement is one round trip, and a hit test one more for
/// each iframe but the first.
///
/// It holds for as long as the frame lives: a frame keeps its element, and that
/// element its document, until it is destroyed. A document replaced on the way
/// takes the frame along, and Chrome then fails the measurement.
pub(crate) struct FrameRoute(Vec<Level>);

/// One frame of a [`FrameRoute`].
struct Level {
    frame: PathFrame,
    /// eoka's isolated world in the frame.
    context: i64,
    /// The element that shows it, in its parent's world; `None` for the page.
    owner: Option<OwnerElement>,
}

struct OwnerElement {
    session: Session,
    object_id: String,
    _objects: ObjectGroup,
}

impl FrameRoute {
    /// Scrolls to every iframe on the way, the outermost first.
    pub(crate) async fn show(&self) -> Result<()> {
        for owner in self.0.iter().rev().filter_map(|level| level.owner.as_ref()) {
            let scroll = json!({
                "objectId": owner.object_id,
                "functionDeclaration": "function(){this.scrollIntoView({block:'center',inline:'center',behavior:'instant'})}",
            });
            let call = owner.session.send("Runtime.callFunctionOn", &scroll);
            let _: Value = call.await?;
        }
        Ok(())
    }

    async fn find(path: Vec<PathFrame>) -> Result<Self> {
        let found = path.iter().enumerate().map(|(level, frame)| {
            let parent = path.get(level + 1);
            try_join(
                async { frame.session()?.create_isolated_world(&frame.id).await },
                async move {
                    match parent {
                        Some(parent) => owner_element(frame, parent).await.map(Some),
                        None => Ok(None),
                    }
                },
            )
        });
        let found = try_join_all(found).await?;
        let levels = path.into_iter().zip(found);
        Ok(Self(
            levels
                .map(|(frame, (context, owner))| Level {
                    frame,
                    context,
                    owner,
                })
                .collect(),
        ))
    }

    /// Whether one iframe is all there is between the frame and the page.
    pub(crate) fn is_single(&self) -> bool {
        self.0.len() == 2
    }

    /// Maps a point of the frame to the page's viewport; with `hit_test`, fails
    /// unless every document on the way hits its iframe there.
    pub(crate) async fn map(
        &self,
        point: (f64, f64),
        hit_test: bool,
    ) -> std::result::Result<(f64, f64), Unmapped> {
        let measured = measure(self, hit_test.then_some(point)).await;
        let mapped = map_points(self, measured, vec![point], None, hit_test).await?;
        Ok(mapped.first().copied().unwrap_or(point))
    }
}

/// A frame's owner element, measured in its parent frame.
struct Owner<'a> {
    geometry: Geometry,
    element: &'a OwnerElement,
}

impl Owner<'_> {
    /// Fails unless the element is shown on screen, upright.
    fn is_shown(&self) -> Result<()> {
        let geometry = &self.geometry;
        if geometry.unsupported
            || geometry.width <= 0.0
            || geometry.height <= 0.0
            || geometry.scale_x <= 0.0
            || geometry.scale_y <= 0.0
        {
            return Err(Error::coded(
                ErrorCode::PreconditionFailed,
                "Unsupported transformed or hidden frame owner",
            ));
        }
        Ok(())
    }

    /// Whether a viewport of `size` is this element's content box, sized
    /// `ratio` times too large.
    fn fits(&self, size: [f64; 2], ratio: f64) -> bool {
        // One pixel of the element is `ratio` pixels of the viewport.
        let slack = ratio.max(1.0);
        (self.geometry.width * ratio - size[0]).abs() <= slack
            && (self.geometry.height * ratio - size[1]).abs() <= slack
    }

    /// Fails unless its document hits the element at this point.
    async fn is_hit(&self, x: f64, y: f64) -> Result<()> {
        let hit = match self.geometry.hit {
            Some(hit) => hit,
            None => self.hits(x, y).await?,
        };
        if hit {
            Ok(())
        } else {
            Err(Error::coded(
                ErrorCode::ActionabilityChanged,
                "an iframe owner is covered",
            ))
        }
    }

    async fn hits(&self, x: f64, y: f64) -> Result<bool> {
        let result: RuntimeEvaluateResult = self
            .element
            .session
            .send(
                "Runtime.callFunctionOn",
                &json!({
                    "objectId": self.element.object_id,
                    "functionDeclaration": OWNER_HIT_TEST,
                    "arguments":[{"value":x},{"value":y}],
                    "returnByValue":true,
                }),
            )
            .await?;
        decode_lenient(result)
    }
}

/// The size of a frame's viewport.
async fn viewport_size(level: &Level) -> Result<[f64; 2]> {
    let session = level.frame.session()?;
    let size = session.evaluate("[innerWidth, innerHeight]", Some(level.context), true);
    decode_lenient(size.await?)
}

/// How many times too large Chrome makes the viewports of the page's
/// out-of-process iframes, one answer for each screen the page may be on.
///
/// Chrome sizes such an iframe in pixels of the real screen, and its renderer
/// divides them by the emulated device scale. The iframe's content is still
/// drawn, and hit, at the page's own CSS scale from the iframe's top left
/// corner: only the viewport's size is wrong.
async fn viewport_ratios(page: &Level) -> Result<Vec<f64>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Screens {
        screen_infos: Vec<Screen>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Screen {
        device_pixel_ratio: f64,
    }

    let session = page.frame.session()?;
    let pixel_ratio = async {
        let ratio = session.evaluate("devicePixelRatio", Some(page.context), true);
        decode_lenient::<f64>(ratio.await?)
    };
    let (pixel_ratio, layout, screens) = try_join3(
        pixel_ratio,
        session.send::<_, Value>("Page.getLayoutMetrics", &Empty {}),
        // The real screens, whatever is emulated.
        session.send::<_, Screens>("Emulation.getScreenInfos", &Empty {}),
    )
    .await?;
    // Browser zoom is part of `devicePixelRatio`, but not of the mismatch.
    let zoom = layout["cssVisualViewport"]["zoom"].as_f64().unwrap_or(1.0);
    Ok(screens
        .screen_infos
        .iter()
        .map(|screen| screen.device_pixel_ratio * zoom / pixel_ratio)
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        .collect())
}

/// The element of `parent` that shows `frame`.
async fn owner_element(frame: &PathFrame, parent: &PathFrame) -> Result<OwnerElement> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FrameOwner {
        backend_node_id: i64,
    }

    let session = parent.session()?;
    let frame = json!({"frameId": frame.id});
    let (owner, context) = try_join(
        session.send::<_, FrameOwner>("DOM.getFrameOwner", &frame),
        session.create_isolated_world(&parent.id),
    )
    .await?;
    let objects = ObjectGroup::new(session);
    let resolved: Value = session
        .send(
            "DOM.resolveNode",
            &json!({
                "backendNodeId": owner.backend_node_id, "executionContextId": context,
                "objectGroup": objects.name,
            }),
        )
        .await?;
    let object_id = resolved["object"]["objectId"].as_str().ok_or_else(|| {
        Error::coded(
            ErrorCode::TargetUnavailable,
            "Frame owner could not be resolved",
        )
    })?;
    Ok(OwnerElement {
        session: session.clone(),
        object_id: object_id.to_owned(),
        _objects: objects,
    })
}

/// `element` as rendered now, and whether it is hit at `point` of its frame.
async fn owner(element: &OwnerElement, point: Option<(f64, f64)>) -> Result<Owner<'_>> {
    let session = &element.session;
    let (model, geometry) = (
        json!({"objectId": element.object_id}),
        json!({
            "objectId": element.object_id, "functionDeclaration": *OWNER_GEOMETRY_AND_HIT,
            "arguments": [{"value": point}], "returnByValue": true,
        }),
    );
    let (model, geometry) = join(
        session.send::<_, Value>("DOM.getBoxModel", &model),
        session.send::<_, RuntimeEvaluateResult>("Runtime.callFunctionOn", &geometry),
    )
    .await;
    let quad: [f64; 8] = serde_json::from_value(model?["model"]["content"].clone())?;
    if quad[2] <= quad[0]
        || quad[5] <= quad[3]
        || (quad[1] - quad[3]).abs() > 1e-6
        || (quad[2] - quad[4]).abs() > 1e-6
        || (quad[5] - quad[7]).abs() > 1e-6
        || (quad[6] - quad[0]).abs() > 1e-6
    {
        return Err(Error::coded(
            ErrorCode::PreconditionFailed,
            "Unsupported rendered frame owner transform",
        ));
    }
    Ok(Owner {
        geometry: decode_lenient(geometry?)?,
        element,
    })
}

#[derive(Deserialize)]
struct Geometry {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale_x: f64,
    scale_y: f64,
    unsupported: bool,
    /// Whether the element is hit at the point asked about.
    #[serde(default)]
    hit: Option<bool>,
}

const OWNER_FOCUSED: &str = concat!(
    "function(){",
    include_str!("../action/focus.js"),
    "return active(this)}"
);

const OWNER_GEOMETRY: &str = r"function() {
    let unsupported = typeof this.checkVisibility !== 'function' || !this.checkVisibility({checkOpacity:true,checkVisibilityCSS:true,contentVisibilityAuto:true});
    let depth = 0;
    for (let e = this; e; e = e.assignedSlot || e.parentElement || e.getRootNode().host) {
        if (++depth > 64) { unsupported = true; break; }
        const s = getComputedStyle(e);
        if (s.transform !== 'none') {
            const m = new DOMMatrixReadOnly(s.transform);
            if (!m.is2D || Math.abs(m.b) > 1e-8 || Math.abs(m.c) > 1e-8 || m.a <= 0 || m.d <= 0) unsupported = true;
        }
        if (s.scale && s.scale !== 'none' && s.scale.split(/\s+/).some(v => !(parseFloat(v) > 0))) unsupported = true;
        if (s.perspective !== 'none' || (s.rotate && s.rotate !== 'none' && s.rotate !== '0deg') ||
            s.visibility !== 'visible' || s.display === 'none' || Number(s.opacity) === 0 ||
            s.contentVisibility === 'hidden') unsupported = true;
    }
    const s = getComputedStyle(this), r = this.getBoundingClientRect();
    const n = v => parseFloat(v) || 0;
    const pl=n(s.paddingLeft), pr=n(s.paddingRight), pt=n(s.paddingTop), pb=n(s.paddingBottom);
    const bl=n(s.borderLeftWidth), br=n(s.borderRightWidth), bt=n(s.borderTopWidth), bb=n(s.borderBottomWidth);
    const bw=n(s.width)+(s.boxSizing==='border-box'?0:pl+pr+bl+br);
    const bh=n(s.height)+(s.boxSizing==='border-box'?0:pt+pb+bt+bb);
    const sx=bw>0?r.width/bw:0, sy=bh>0?r.height/bh:0;
    return {x:r.left+(bl+pl)*sx, y:r.top+(bt+pt)*sy,
        width:bw-pl-pr-bl-br, height:bh-pt-pb-bt-bb, scale_x:sx, scale_y:sy,
        unsupported:unsupported || !this.getClientRects().length};
}";

const OWNER_HIT_TEST: &str = r"function(x, y) {
    let hit = this.ownerDocument.elementFromPoint(x, y);
    const roots = [];
    for (let root = this.getRootNode(); root instanceof ShadowRoot && roots.length < 64; root = root.host.getRootNode()) roots.push(root);
    for (let depth = 0; hit && depth < 64; depth++) {
        const inner = (hit.shadowRoot || roots.find(r => r.host === hit))?.elementFromPoint(x, y);
        if (!inner || inner === hit) break;
        hit = inner;
    }
    return hit === this;
}";

/// [`OWNER_GEOMETRY`], with [`OWNER_HIT_TEST`] at a point of the frame, if any.
static OWNER_GEOMETRY_AND_HIT: LazyLock<String> = LazyLock::new(|| {
    format!(
        "function(point){{const box=({OWNER_GEOMETRY}).call(this);\
         if(point)box.hit=({OWNER_HIT_TEST}).call(this,\
         box.x+point[0]*box.scale_x,box.y+point[1]*box.scale_y);\
         return box}}"
    )
});

/// Why a [`FrameRoute`] has no answer.
pub(crate) enum Unmapped {
    /// A frame's viewport is not the size of its iframe element. While that
    /// changes size, a renderer of its own hears of each size a frame late.
    /// Holds what was measured, to tell a size that still changes from one that
    /// is wrong for good.
    Resizing(Vec<f64>),
    Failed(Error),
}

impl From<Error> for Unmapped {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

/// How long the document in an iframe gets to take on the size of its element,
/// once that size no longer changes.
const RESIZE_WAIT: Duration = Duration::from_secs(2);

/// The most that a measurement waits for an iframe that goes on changing size.
const LONGEST_RESIZE: Duration = Duration::from_secs(10);

/// `measure`, again while an iframe changes size on the way. It is told whether
/// it runs again: what was read inside that iframe before is out of date.
pub(crate) async fn once_resized<T, F>(measure: impl Fn(bool) -> F) -> Result<T>
where
    F: Future<Output = std::result::Result<T, Unmapped>>,
{
    let longest = Instant::now() + LONGEST_RESIZE;
    let mut last: Option<(Vec<f64>, Instant)> = None;
    loop {
        let sizes = match measure(last.is_some()).await {
            Ok(measured) => return Ok(measured),
            Err(Unmapped::Failed(error)) => return Err(error),
            Err(Unmapped::Resizing(sizes)) => sizes,
        };
        let now = Instant::now();
        let until = match last {
            Some((before, until)) if before == sizes => until,
            _ => longest.min(now + RESIZE_WAIT),
        };
        if now >= until {
            return Err(Error::coded(
                ErrorCode::PreconditionFailed,
                "Frame owner and viewport dimensions differ",
            ));
        }
        last = Some((sizes, until));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// How far a box may reach past its frame's viewport, which Chrome reports in
/// whole CSS pixels.
const EDGE_SLACK: f64 = 1.0;

/// Whether the frame at `level` of `path` is out of its parent's process and
/// no other frame on the path is. Under a device scale that is not the
/// screen's, Chrome sends input for an iframe behind a second such boundary to
/// the wrong place, and may draw it at another scale.
fn only_process_boundary(path: &[Level], level: usize) -> bool {
    let session = |level: &Level| {
        let session = level.frame.session.as_ref();
        session.map(|s| s.session_id().clone())
    };
    let mut boundaries = path
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| pair.first().map(session) != pair.last().map(session))
        .map(|(level, _)| level);
    boundaries.next() == Some(level) && boundaries.next().is_none()
}

/// A frame's viewport size, and the element that shows it.
type Measured<'a> = (Result<[f64; 2]>, Result<Option<Owner<'a>>>);

/// Every frame of the route as it is now, measured together. `point` of the
/// first frame, if given, is hit-tested in the next one.
async fn measure(FrameRoute(path): &FrameRoute, point: Option<(f64, f64)>) -> Vec<Measured<'_>> {
    join_all(path.iter().enumerate().map(|(level, entry)| {
        let point = point.filter(|_| level == 0);
        join(viewport_size(entry), async move {
            match &entry.owner {
                Some(element) => owner(element, point).await.map(Some),
                None => Ok(None),
            }
        })
    }))
    .await
}

/// Map `points` of the route's first frame to top-level viewport coordinates,
/// checked against `measured` from the frame up. A point outside a viewport on
/// the way fails, and so does one on its right or bottom edge unless `slack`
/// allows for it: a box that fills its frame has its corners there.
async fn map_points(
    FrameRoute(path): &FrameRoute,
    measured: Vec<Measured<'_>>,
    mut points: Vec<(f64, f64)>,
    slack: Option<f64>,
    hit_test: bool,
) -> std::result::Result<Vec<(f64, f64)>, Unmapped> {
    let outside = |points: &[(f64, f64)], size: [f64; 2]| {
        let outside = |at: f64, size: f64| match slack {
            Some(slack) => at < -slack || at > size + slack,
            None => at < 0.0 || at >= size,
        };
        if points
            .iter()
            .any(|&(x, y)| outside(x, size[0]) || outside(y, size[1]))
        {
            return Err(Error::coded(
                ErrorCode::TargetUnavailable,
                "Frame point is outside a viewport in its ancestor chain",
            ));
        }
        Ok(())
    };
    for (level, (size, owner)) in measured.into_iter().enumerate() {
        let size = size?;
        outside(&points, size)?;
        let Some(owner) = owner? else {
            return Ok(points);
        };
        owner.is_shown()?;
        if !owner.fits(size, 1.0) {
            let ratios = match path.last() {
                Some(page) if only_process_boundary(path, level) => {
                    Box::pin(viewport_ratios(page)).await?
                }
                _ => Vec::new(),
            };
            if !ratios.iter().any(|ratio| owner.fits(size, *ratio)) {
                let shown = [owner.geometry.width, owner.geometry.height];
                return Err(Unmapped::Resizing([size, shown].concat()));
            }
            // A viewport larger than its iframe is cut off at the iframe.
            outside(&points, [owner.geometry.width, owner.geometry.height])?;
        }
        for (x, y) in &mut points {
            *x = owner.geometry.x + *x * owner.geometry.scale_x;
            *y = owner.geometry.y + *y * owner.geometry.scale_y;
            if hit_test {
                owner.is_hit(*x, *y).await?;
            }
        }
    }
    Ok(points)
}

impl Page {
    /// The way from the frame `id` up to this page's main frame, its first
    /// `attach` frames with a session. Only those are attached to, whatever
    /// else the page holds.
    ///
    /// The target list and the frame tree are two reads: a frame that moves to
    /// another process between them is in neither, so they are read again
    /// before the frame counts as gone.
    async fn frame_path(&self, id: &str, attach: usize) -> Result<Vec<PathFrame>> {
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            match self.frame_path_once(id, attach).await {
                Ok(Some(path)) => return Ok(path),
                Ok(None) => {}
                Err(error) if frame_discovery_raced(&error) && attempt < 2 => {}
                Err(error) => return Err(error),
            }
        }
        Err(Error::coded(
            ErrorCode::PreconditionFailed,
            format!("Frame not in this page: {id}"),
        ))
    }

    async fn frame_path_once(&self, id: &str, attach: usize) -> Result<Option<Vec<PathFrame>>> {
        let discovery = Discovery::read(&self.session).await?;
        let Some(mut path) = discovery.path(&self.session, id) else {
            // Only the frame tree of its own process can place this frame.
            let snapshot = match discovery.walk(&self.session, false).await {
                Err(error) if frame_discovery_raced(&error) => Snapshot::capture(self).await?,
                result => result?,
            };
            let path = snapshot.path(id);
            if path.is_none() && snapshot.0.iter().any(|entry| entry.session.is_silent()) {
                return Err(Error::coded(
                    ErrorCode::Unresponsive,
                    format!("Frame {id} is not in this page, or in an iframe that hangs"),
                ));
            }
            return Ok(path);
        };
        try_join_all(
            path.iter_mut()
                .take(attach)
                .map(|frame| frame.attach(&self.session)),
        )
        .await?;
        Ok(Some(path))
    }

    pub(crate) async fn frame_target_id(&self, frame_id: &str) -> Result<String> {
        let path = self.frame_path(frame_id, 0).await?;
        Ok(path
            .first()
            .and_then(|frame| frame.session.as_ref())
            .map_or(frame_id, |session| session.target_id().as_str())
            .to_owned())
    }

    /// The session that owns a frame's document, what keeps it attached when
    /// it is not this page's, and the way up from the frame, on which it was
    /// found.
    pub(crate) async fn frame_session(
        &self,
        frame_id: &str,
    ) -> Result<(Session, Option<Arc<AttachedFrame>>, Vec<PathFrame>)> {
        let path = self.frame_path(frame_id, 1).await?;
        let frame = path
            .first()
            .ok_or_else(|| Error::cdp_msg("Empty frame path"))?;
        Ok((frame.session()?.clone(), frame.attachment.clone(), path))
    }

    /// Convert frame-local CSS coordinates to top-level viewport coordinates.
    /// Accounts for borders, padding, scrolling, positive axis-aligned scale
    /// and translation. Unsupported owner transforms and hidden owners fail,
    /// including reflection through closed shadow slots. Points outside any
    /// ancestor viewport are rejected. When the page's device scale is not the
    /// screen's, so is a frame with more than one process boundary above it:
    /// Chrome sends its input to the wrong place.
    ///
    /// [`PointCheck::Geometry`] stops there: it is not an overlay hit-test
    /// guarantee. [`PointCheck::Input`] also requires each parent document to
    /// hit its owning iframe at the mapped point, so a covered iframe owner
    /// fails with `actionability_changed`. Neither hit-tests a leaf element
    /// or prevents mutations after this snapshot; callers must validate their
    /// target and dispatch input without changing the point. Inaccessible
    /// shadow-root hit paths fail closed.
    pub async fn frame_point_to_viewport(
        &self,
        frame_id: &FrameId,
        x: f64,
        y: f64,
        check: PointCheck,
    ) -> Result<(f64, f64)> {
        self.map_frame_point(
            frame_id.as_str(),
            (x, y),
            matches!(check, PointCheck::Input),
        )
        .await
    }

    /// [`Self::frame_point_to_viewport`]; `hit_test` is [`PointCheck::Input`].
    pub(crate) async fn map_frame_point(
        &self,
        frame_id: &str,
        point: (f64, f64),
        hit_test: bool,
    ) -> Result<(f64, f64)> {
        if !point.0.is_finite() || !point.1.is_finite() {
            return Err(Error::invalid_argument("Frame coordinates must be finite"));
        }
        let map = |path: Vec<PathFrame>| async move {
            let route = FrameRoute::find(path).await?;
            once_resized(|_| route.map(point, hit_test)).await
        };
        self.on_frame_path(frame_id, map).await
    }

    /// The way from the frame `id` up to this page. `known` is what
    /// [`Self::frame_session`] found of it.
    pub(crate) async fn frame_route(
        &self,
        id: &str,
        known: Option<Vec<PathFrame>>,
    ) -> Result<FrameRoute> {
        if let Some(mut path) = known {
            let found = async {
                try_join_all(path.iter_mut().map(|frame| frame.attach(&self.session))).await?;
                FrameRoute::find(path).await
            };
            match found.await {
                Err(error) if error.raised_by_chrome() => {
                    tracing::debug!("looking the way from frame {id} up again: {error}");
                }
                result => return result,
            }
        }
        self.on_frame_path(id, FrameRoute::find).await
    }

    /// Whether Chrome sized an iframe on the way from the frame `id` up to the
    /// main frame wrongly (see [`viewport_ratios`]). It then sends input for
    /// some of them, such as one with rounded corners, to the page around it.
    pub(crate) async fn frame_is_missized(&self, id: &str) -> Result<bool> {
        let missized = |path: Vec<PathFrame>| async move {
            let FrameRoute(levels) = FrameRoute::find(path).await?;
            let fits = levels.iter().filter_map(|level| {
                let element = level.owner.as_ref()?;
                Some(async move {
                    let measured = try_join(viewport_size(level), owner(element, None));
                    let (size, owner) = measured.await?;
                    Ok::<_, Error>(owner.fits(size, 1.0))
                })
            });
            Ok(try_join_all(fits).await?.contains(&false))
        };
        self.on_frame_path(id, missized).await
    }

    /// Whether each document on the way from the frame `id` up to the main
    /// frame names the iframe below it as its active element: then keys go to
    /// that frame once the tab has the focus.
    pub(crate) async fn frame_has_focus(&self, id: &str) -> Result<bool> {
        let focused = |path: Vec<PathFrame>| async move {
            let owners = path.iter().zip(path.iter().skip(1));
            let owners = owners.map(|(frame, parent)| async move {
                let owner = owner_element(frame, parent).await?;
                let call = json!({
                    "objectId": owner.object_id, "functionDeclaration": OWNER_FOCUSED,
                    "returnByValue": true,
                });
                let reply = parent
                    .session()?
                    .send("Runtime.callFunctionOn", &call)
                    .await?;
                decode_lenient::<bool>(reply)
            });
            Ok(!try_join_all(owners).await?.contains(&false))
        };
        self.on_frame_path(id, focused).await
    }

    /// The boxes of a node of the frame `frame_id`, in top-level viewport
    /// coordinates. Chrome reports a box in the viewport of the outermost frame
    /// its session shows: the page for a frame in the page's process, otherwise
    /// the out-of-process frame that `frame_id` is or is inside of. The box is
    /// mapped out of that one.
    ///
    /// An iframe that moves into the page's process takes none of its nodes
    /// along, and there the id may name a node of the page around it. So `own`,
    /// which fails unless the node is the frame's, is asked too.
    pub(crate) async fn box_model_in_frame(
        &self,
        frame_id: &str,
        backend_node_id: i64,
        own: impl Future<Output = Result<Value>>,
    ) -> Result<BoxModel> {
        let page = self.session.session_id();
        let measure = |mut path: Vec<PathFrame>| async move {
            let Some(frame) = path.first() else {
                return Err(Error::cdp_msg("Empty frame path"));
            };
            let session = frame.session()?.clone();
            let in_page = session.session_id() == page;
            let route = if in_page {
                None
            } else {
                let root = path.iter().rposition(|above| {
                    let above = above.session.as_ref().map(Session::session_id);
                    above == Some(session.session_id())
                });
                Some(FrameRoute::find(path.split_off(root.unwrap_or(0))).await?)
            };
            let model = once_resized(|_| async {
                // Together, so that a frame that changes size has one size.
                let (model, measured) = join(session.box_model(backend_node_id), async {
                    match &route {
                        Some(route) => Some((route, measure(route, None).await)),
                        None => None,
                    }
                })
                .await;
                let mut model = match model {
                    Err(error) if classify::is(&error, classify::CdpFailure::NotRendered) => {
                        return Ok(Err(error));
                    }
                    model => model?,
                };
                if let Some((route, measured)) = measured {
                    let corners = model
                        .content
                        .chunks_exact(2)
                        .filter_map(|corner| Some((*corner.first()?, *corner.last()?)))
                        .collect();
                    let slack = Some(EDGE_SLACK);
                    let mapped = match map_points(route, measured, corners, slack, false).await {
                        // The frame may have shrunk between the box and its size.
                        Err(Unmapped::Failed(error))
                            if error.code() == ErrorCode::TargetUnavailable
                                && session.box_model(backend_node_id).await?.content
                                    != model.content =>
                        {
                            return Err(Unmapped::Resizing(model.content));
                        }
                        mapped => mapped?,
                    };
                    model.content = mapped.into_iter().flat_map(|(x, y)| [x, y]).collect();
                }
                Ok(Ok(model))
            });
            Ok((model.await?, in_page))
        };
        let (model, in_page) = self.on_frame_path(frame_id, measure).await?;
        if in_page {
            own.await?;
        }
        model
    }

    /// Runs `read` on the way from the frame `id` up to the main frame. The
    /// sessions the page already holds are tried first; when a frame turns out
    /// to have left one of them, the way is looked up and `read` runs again.
    async fn on_frame_path<T, F, Fut>(&self, id: &str, read: F) -> Result<T>
    where
        F: Fn(Vec<PathFrame>) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        if let Some(path) = self.held_path(id).await {
            match read(path).await {
                Err(error) if frame_left_session(&error) => {
                    tracing::debug!("looking frame {id} up again: {error}");
                }
                result => return result,
            }
        }
        read(self.frame_path(id, usize::MAX).await?).await
    }

    /// The way from the frame `id` up to the main frame, when the page holds
    /// the session of every out-of-process frame on it.
    async fn held_path(&self, id: &str) -> Option<Vec<PathFrame>> {
        let held = |id: &str, session: &Session| PathFrame {
            id: id.to_owned(),
            session: Some(session.clone()),
            attachment: None,
        };
        let mut path = Vec::new();
        let mut id = id.to_owned();
        while id != self.target_id().as_str() {
            let frame = self.session.held_frame(&id)?;
            path.push(held(&id, &frame.session));
            let root = frame.parent.target_id().as_str();
            if frame.parent_frame != root {
                let tree = frame.parent.get_frame_tree().await.ok()?;
                let mut between = frame.parent_frame.as_str();
                while between != root {
                    path.push(held(between, &frame.parent));
                    between = parent_in(&tree, between)?;
                }
            }
            root.clone_into(&mut id);
        }
        path.push(held(&id, &self.session));
        Some(path)
    }

    /// Get this page's frames, including nested out-of-process iframes, in tree
    /// order, each with its [`FrameInfo`] and the CDP session that owns its
    /// document.
    ///
    /// Same-process frames share the page's session; an out-of-process iframe
    /// gets its own, attached for as long as any returned [`FrameSession`] of
    /// that process is alive and detached when the last is dropped. Commands
    /// that take a `frameId`, such as `Accessibility.getFullAXTree`, must be
    /// sent on the frame's own session. Backend node ids belong to that
    /// session's process; pair them with the frame id in a
    /// [`LocatorSpec`](crate::LocatorSpec). This is a snapshot: reacquire it
    /// after navigation.
    ///
    /// An out-of-process iframe whose renderer crashed is still listed, with
    /// an empty URL; its document and the frames inside it are gone. Commands on
    /// its session, and reads and actions in it, fail with `target_crashed`
    /// until the page loads it again.
    ///
    /// One that is alive but does not answer for 4 s (a script that never
    /// yields) is listed too, without the same-process frames inside it, which
    /// only it knows. Commands on its session fail with `unresponsive`, and
    /// text and selector searches go past it, until it answers; later calls do
    /// not wait for it again.
    pub async fn frames(&self) -> Result<Vec<FrameSession>> {
        let snapshot = Snapshot::capture(self).await?;
        Ok(snapshot
            .0
            .into_iter()
            .map(|entry| FrameSession {
                info: entry.info,
                session: entry.session,
                attachment: entry.attachment,
            })
            .collect())
    }

    /// Where the page shows iframes that hang. For one inside another iframe,
    /// that is where the outer one shows.
    pub(crate) async fn hanging_iframes(&self) -> Result<Vec<Area>> {
        let frames = self.frames().await?;
        let main = frames.first().map(|frame| &frame.info.id);
        let mut shown = HashSet::new();
        for frame in frames.iter().filter(|frame| frame.session.is_silent()) {
            let mut outer = frame;
            while let Some(parent) = frames
                .iter()
                .find(|it| Some(&it.info.id) == outer.info.parent_id.as_ref())
                .filter(|parent| Some(&parent.info.id) != main)
            {
                outer = parent;
            }
            shown.insert(outer.info.id.clone());
        }
        // One that is not drawn, or was just removed, has no box and is in nobody's way.
        let areas = shown.iter().map(|id| async move {
            let frame = json!({"frameId": id});
            let owner: Value = self.session.send("DOM.getFrameOwner", &frame).await?;
            let element = json!({"backendNodeId": owner["backendNodeId"]});
            let shown: Value = self.session.send("DOM.getBoxModel", &element).await?;
            let [x1, y1, x2, y2, x3, y3, x4, y4]: [f64; 8] =
                serde_json::from_value(shown["model"]["border"].clone())?;
            Ok::<_, Error>(Area {
                left: x1.min(x2).min(x3).min(x4),
                top: y1.min(y2).min(y3).min(y4),
                right: x1.max(x2).max(x3).max(x4),
                bottom: y1.max(y2).max(y3).max(y4),
            })
        });
        let areas = futures_util::future::join_all(areas).await;
        Ok(areas.into_iter().flatten().collect())
    }

    /// Evaluate in an isolated world of a frame belonging to this page,
    /// including nested OOPIFs. Detached or unrelated IDs are rejected.
    pub(super) async fn evaluate_in_frame_world(
        &self,
        frame_id: &str,
        expression: &str,
        await_promise: bool,
    ) -> Result<RuntimeEvaluateResult> {
        let held = match self.session.held_frame(frame_id) {
            Some(frame) => match frame.session.create_isolated_world(frame_id).await {
                Err(error) if frame_left_session(&error) => None,
                context => Some((frame.session, None, context?)),
            },
            None => None,
        };
        let (session, _attached, context) = if let Some(held) = held {
            held
        } else {
            let (session, attached, _) = self.frame_session(frame_id).await?;
            let context = session.create_isolated_world(frame_id).await?;
            (session, attached, context)
        };
        session
            .evaluate(expression, Some(context), await_promise)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::test_peer::{connect, next_command, send_json, Peer};
    use crate::cdp::Connection;
    use crate::{Expectation, LocatorSpec};
    use futures_util::StreamExt;

    /// A page on target `main` of a fake Chrome.
    async fn page() -> (Page, Peer) {
        let (transport, mut peer) = connect(None, Duration::from_secs(5), true).await;
        let attach = tokio::spawn(async move {
            let connection = Connection::new(transport);
            connection.attach_to_target("main").await.unwrap()
        });
        let command = next_command(&mut peer).await;
        reply(&mut peer, &command, json!({"sessionId":"s-main"})).await;
        (Page::new(attach.await.unwrap(), Arc::default()), peer)
    }

    async fn reply(peer: &mut Peer, command: &Value, result: Value) {
        send_json(peer, json!({"id":command["id"],"result":result})).await;
    }

    /// The next `count` commands, none of which is answered: they must all
    /// be sent without waiting for one another.
    async fn commands(peer: &mut Peer, method: &str, count: usize) -> Vec<Value> {
        let mut commands = Vec::new();
        while commands.len() < count {
            let command = next_command(peer).await;
            // Cleanup of an earlier capture may interleave.
            if command["method"] != "Target.detachFromTarget"
                && command["method"] != "Inspector.enable"
            {
                assert_eq!(command["method"], method, "{command}");
                commands.push(command);
            }
        }
        commands
    }

    fn tree(id: &str, children: &[Value]) -> Value {
        json!({"frame":{"id":id,"url":format!("http://{id}/")},"childFrames":children})
    }

    /// Answer the first round trip: the iframe targets, given as
    /// (id, parent), and the page's own frame tree.
    async fn answer_discovery(peer: &mut Peer, iframes: &[(&str, &str)], root: Value) {
        let infos: Vec<_> = iframes
            .iter()
            .map(|(id, parent)| {
                json!({"targetId":id,"type":"iframe","url":format!("http://{id}/"),"parentFrameId":parent})
            })
            .collect();
        for _ in 0..2 {
            let command = next_command(peer).await;
            let result = match command["method"].as_str().unwrap() {
                "Target.getTargets" => json!({"targetInfos":infos}),
                "Page.getFrameTree" => json!({"frameTree":root}),
                other => panic!("unexpected {other}"),
            };
            reply(peer, &command, result).await;
        }
    }

    /// Answer attaches last to first, then the frame trees they lead to.
    async fn answer_attaches(peer: &mut Peer, count: usize, trees: &[Value]) {
        for command in commands(peer, "Target.attachToTarget", count)
            .await
            .iter()
            .rev()
        {
            let id = command["params"]["targetId"].as_str().unwrap();
            reply(peer, command, json!({"sessionId":format!("s-{id}")})).await;
        }
        for command in commands(peer, "Page.getFrameTree", count)
            .await
            .iter()
            .rev()
        {
            let id = command["sessionId"].as_str().unwrap().replace("s-", "");
            let tree = trees.iter().find(|tree| tree["frame"]["id"] == *id);
            reply(peer, command, json!({"frameTree":tree.unwrap()})).await;
        }
    }

    /// Answer the second list, which a page without child setup asks for.
    async fn answer_list(peer: &mut Peer, iframes: &[(&str, &str)]) {
        let info = |(id, parent): &(&str, &str)| json!({"targetId":id,"type":"iframe","url":"","parentFrameId":parent});
        let infos: Vec<_> = iframes.iter().map(info).collect();
        let again = commands(peer, "Target.getTargets", 1).await;
        reply(peer, &again[0], json!({"targetInfos":infos})).await;
    }

    async fn detached(peer: &mut Peer, count: usize) -> Vec<String> {
        let mut sessions = Vec::new();
        while sessions.len() < count {
            let command = next_command(peer).await;
            if command["method"] == "Inspector.enable" {
                continue;
            }
            assert_eq!(command["method"], "Target.detachFromTarget", "{command}");
            sessions.push(command["params"]["sessionId"].as_str().unwrap().to_owned());
            reply(peer, &command, json!({})).await;
        }
        sessions.sort();
        sessions
    }

    #[tokio::test]
    async fn siblings_attach_together_and_stay_in_tree_order() {
        let (page, mut peer) = page().await;
        let frames = tokio::spawn(async move { page.frames().await });
        // `local` shares the page's process; `nested` is under `a`'s local child.
        answer_discovery(
            &mut peer,
            &[("b", "main"), ("a", "main"), ("nested", "a-local")],
            tree("main", &[tree("local", &[]), tree("a", &[])]),
        )
        .await;
        let trees = [
            tree("a", &[tree("a-local", &[])]),
            tree("b", &[]),
            tree("nested", &[]),
        ];
        answer_attaches(&mut peer, 2, &trees).await;
        answer_attaches(&mut peer, 1, &trees).await;
        answer_list(&mut peer, &[]).await;
        let frames = frames.await.unwrap().unwrap();
        let shape: Vec<_> = frames
            .iter()
            .map(|f| {
                (
                    f.info.id.as_str(),
                    f.info.parent_id.as_ref().map_or("", FrameId::as_str),
                    f.session().session_id().as_str(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                ("main", "", "s-main"),
                ("local", "main", "s-main"),
                ("a", "main", "s-a"),
                ("a-local", "a", "s-a"),
                ("nested", "a-local", "s-nested"),
                ("b", "main", "s-b"),
            ]
        );
        drop(frames);
        assert_eq!(detached(&mut peer, 3).await, ["s-a", "s-b", "s-nested"]);
    }

    #[tokio::test]
    async fn a_frame_that_vanishes_mid_attach_is_retried_without_leaking_the_others() {
        let (page, mut peer) = page().await;
        let frames = tokio::spawn(async move { page.frames().await });
        let root = tree("main", &[]);
        answer_discovery(&mut peer, &[("gone", "main"), ("a", "main")], root.clone()).await;
        let attaches = commands(&mut peer, "Target.attachToTarget", 2).await;
        send_json(
            &mut peer,
            json!({"id":attaches[0]["id"],"error":{"code":-32602,"message":"No target with given id found"}}),
        )
        .await;
        reply(&mut peer, &attaches[1], json!({"sessionId":"s-first"})).await;
        let trees = commands(&mut peer, "Page.getFrameTree", 1).await;
        assert_eq!(trees[0]["sessionId"], "s-first");
        reply(&mut peer, &trees[0], json!({"frameTree":tree("a", &[])})).await;
        assert_eq!(detached(&mut peer, 1).await, ["s-first"]);

        answer_discovery(&mut peer, &[("a", "main")], root).await;
        answer_attaches(&mut peer, 1, &[tree("a", &[])]).await;
        answer_list(&mut peer, &[("a", "main")]).await;
        let frames = frames.await.unwrap().unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].info.id.as_str(), "a");
    }

    /// Regression: an iframe that changed process between the target list and
    /// the tree of the iframe around it was in neither, and `frames` left it out.
    #[tokio::test]
    async fn an_iframe_that_changes_process_meanwhile_is_not_left_out() {
        let (page, mut peer) = page().await;
        let session = page.session.clone();
        let setup = tokio::spawn(async move {
            let nothing = crate::cdp::connection::ChildSetup {
                frame: Vec::new(),
                own_proxy: false,
                proxy_auth: None,
                worker: Vec::new(),
            };
            session.set_up_children(Arc::new(nothing)).await
        });
        let command = next_command(&mut peer).await;
        assert_eq!(command["method"], "Target.setAutoAttach");
        reply(&mut peer, &command, json!({})).await;
        setup.await.unwrap().unwrap();
        for (source, id, parent) in [("s-main", "a", "main"), ("auto-a", "inner", "a")] {
            let info = json!({"targetId":id,"type":"iframe","parentFrameId":parent});
            let params = json!({"sessionId":format!("auto-{id}"),"targetInfo":info});
            send_json(
                &mut peer,
                json!({"method":"Target.attachedToTarget","sessionId":source,"params":params}),
            )
            .await;
            while page.session.held_frame(id).is_none() {
                let soon = Duration::from_millis(20);
                if let Ok(command) = tokio::time::timeout(soon, next_command(&mut peer)).await {
                    reply(&mut peer, &command, json!({})).await;
                }
            }
        }

        let frames = tokio::spawn(async move { page.frames().await });
        let root = tree("main", &[]);
        answer_discovery(&mut peer, &[("a", "main")], root.clone()).await;
        let attach = commands(&mut peer, "Target.attachToTarget", 1).await;
        reply(&mut peer, &attach[0], json!({"sessionId":"s-a"})).await;
        let read = commands(&mut peer, "Page.getFrameTree", 1).await;
        reply(&mut peer, &read[0], json!({"frameTree":tree("a", &[])})).await;
        assert_eq!(detached(&mut peer, 1).await, ["s-a"]);

        answer_discovery(&mut peer, &[("a", "main"), ("inner", "a")], root).await;
        answer_attaches(&mut peer, 2, &[tree("a", &[]), tree("inner", &[])]).await;
        let frames = frames.await.unwrap().unwrap();
        let ids: Vec<_> = frames.iter().map(|f| f.info.id.as_str()).collect();
        assert_eq!(ids, ["main", "a", "inner"]);
    }

    /// The same without child setup, as in plain mode: only a second list tells.
    #[tokio::test]
    async fn plain_mode_finds_an_iframe_that_changes_process_meanwhile() {
        let (page, mut peer) = page().await;
        let frames = tokio::spawn(async move { page.frames().await });
        let root = tree("main", &[]);
        answer_discovery(&mut peer, &[("a", "main")], root.clone()).await;
        answer_attaches(&mut peer, 1, &[tree("a", &[])]).await;
        // One of another page is none of this one's.
        let now = [("a", "main"), ("inner", "a"), ("other", "elsewhere")];
        answer_list(&mut peer, &now).await;
        assert_eq!(detached(&mut peer, 1).await, ["s-a"]);

        answer_discovery(&mut peer, &[("a", "main"), ("inner", "a")], root).await;
        answer_attaches(&mut peer, 2, &[tree("a", &[]), tree("inner", &[])]).await;
        answer_list(&mut peer, &now).await;
        let frames = frames.await.unwrap().unwrap();
        let ids: Vec<_> = frames.iter().map(|f| f.info.id.as_str()).collect();
        assert_eq!(ids, ["main", "a", "inner"]);
    }

    /// Regression: a page that kept replacing its iframes, as those with
    /// advertisements do, failed every search for something in the others.
    #[tokio::test]
    async fn iframes_that_keep_going_away_do_not_hide_the_others() {
        // What the document around the lost iframe says about it.
        for removed in [true, false] {
            let (page, mut peer) = page().await;
            let kept = page.clone();
            let frames = tokio::spawn(async move { page.frames().await });
            while !frames.is_finished() {
                let next = next_command(&mut peer);
                let Ok(command) = tokio::time::timeout(Duration::from_millis(50), next).await
                else {
                    continue;
                };
                let session = command["sessionId"].as_str().unwrap_or_default();
                let refuse = |code: i32, message: &str| json!({"id":command["id"],"error":{"code":code,"message":message}});
                let answer = match (command["method"].as_str().unwrap(), session) {
                    ("Target.getTargets", _) => {
                        let infos = ["ad", "pay"].map(|id| {
                            json!({"targetId":id,"type":"iframe","url":"","parentFrameId":"main"})
                        });
                        json!({"id":command["id"],"result":{"targetInfos":infos}})
                    }
                    ("Target.attachToTarget", _) if command["params"]["targetId"] == "ad" => {
                        refuse(-32602, "No target with given id found")
                    }
                    ("Target.attachToTarget", _) => {
                        json!({"id":command["id"],"result":{"sessionId":"s-pay"}})
                    }
                    ("Page.getFrameTree", "s-pay") => {
                        json!({"id":command["id"],"result":{"frameTree":tree("pay", &[])}})
                    }
                    ("Page.getFrameTree", _) => {
                        json!({"id":command["id"],"result":{"frameTree":tree("main", &[])}})
                    }
                    ("DOM.getFrameOwner", "s-main") if removed => {
                        assert_eq!(command["params"]["frameId"], "ad");
                        refuse(-32000, "Frame with the given id was not found.")
                    }
                    _ => json!({"id":command["id"],"result":{"backendNodeId":1}}),
                };
                send_json(&mut peer, answer).await;
            }
            let frames = frames.await.unwrap();
            drop(kept);
            if removed {
                let frames = frames.unwrap();
                let ids: Vec<_> = frames.iter().map(|f| f.info.id.as_str()).collect();
                assert_eq!(ids, ["main", "pay"]);
            } else {
                // It is still in the page: leaving it out would hide it.
                assert!(frame_discovery_raced(&frames.unwrap_err()));
            }
        }
    }

    #[tokio::test]
    async fn a_crashed_iframe_is_listed_and_the_others_are_read() {
        let (page, mut peer) = page().await;
        let frames = tokio::spawn(async move { page.frames().await });
        let iframes = [("dead", "main"), ("a", "main")];
        answer_discovery(&mut peer, &iframes, tree("main", &[])).await;
        // Like Chrome, never answer the crashed renderer's session, and tell
        // it about the crash only when it asks to hear of one.
        while !frames.is_finished() {
            let next = next_command(&mut peer);
            let Ok(command) = tokio::time::timeout(Duration::from_millis(50), next).await else {
                continue;
            };
            let session = command["sessionId"].as_str().unwrap_or_default();
            match (command["method"].as_str().unwrap(), session) {
                ("Target.attachToTarget", _) => {
                    let id = command["params"]["targetId"].as_str().unwrap();
                    reply(&mut peer, &command, json!({"sessionId":format!("s-{id}")})).await;
                }
                ("Inspector.enable", "s-dead") => {
                    let crashed =
                        json!({"method":"Inspector.targetCrashed","params":{},"sessionId":session});
                    send_json(&mut peer, crashed).await;
                }
                ("Page.getFrameTree", "s-a") => {
                    reply(&mut peer, &command, json!({"frameTree":tree("a", &[])})).await;
                }
                (_, "s-dead") => {}
                ("Target.getTargets", _) => {
                    reply(&mut peer, &command, json!({"targetInfos":[]})).await;
                }
                _ => reply(&mut peer, &command, json!({})).await,
            }
        }
        let frames = frames.await.unwrap().unwrap();
        let ids: Vec<_> = frames.iter().map(|f| f.info.id.as_str()).collect();
        assert_eq!(ids, ["main", "dead", "a"]);
        let read = frames[1].session().get_frame_tree().await;
        assert_eq!(read.unwrap_err().code(), ErrorCode::TargetCrashed);
    }

    /// Chrome with a page `main` that holds the iframes `stuck` and `a`. What
    /// `stuck` is asked waits until `answer`. Logs methods with their session.
    async fn chrome_with_a_stuck_iframe(
        mut peer: Peer,
        answer: Arc<tokio::sync::Notify>,
        log: Arc<Mutex<Vec<String>>>,
    ) {
        let iframes = ["stuck", "a"].map(|id| {
            json!({"targetId":id,"type":"iframe","url":format!("http://{id}/"),"parentFrameId":"main"})
        });
        let mut waiting = Some(Vec::new());
        loop {
            let message = tokio::select! {
                message = peer.next() => message,
                () = answer.notified() => {
                    for command in waiting.take().into_iter().flatten() {
                        reply(&mut peer, &command, json!({"frameTree":tree("stuck", &[])})).await;
                    }
                    continue;
                }
            };
            let Some(Ok(message)) = message else { return };
            let command: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            let method = command["method"].as_str().unwrap();
            let session = command["sessionId"].as_str().unwrap_or_default();
            let target = &command["params"]["targetId"];
            let detached = command["params"]["sessionId"].as_str().unwrap_or_default();
            let of = format!("{session}{}{detached}", target.as_str().unwrap_or_default());
            log.lock_unpoisoned().push(format!("{method} {of}"));
            let result = match method {
                "Target.getTargets" => json!({"targetInfos":iframes}),
                "Target.attachToTarget" => json!({"sessionId":target}),
                "Page.getFrameTree" => json!({"frameTree":tree(session, &[])}),
                _ => json!({"result":{}}),
            };
            match &mut waiting {
                Some(waiting) if session == "stuck" => waiting.push(command),
                _ => reply(&mut peer, &command, result).await,
            }
        }
    }

    #[tokio::test]
    async fn an_iframe_that_hangs_is_asked_once_and_read_when_it_answers() {
        let (transport, peer) = connect(None, Duration::from_secs(60), false).await;
        let (answer, log) = (Arc::default(), Arc::default());
        let chrome = chrome_with_a_stuck_iframe(peer, Arc::clone(&answer), Arc::clone(&log));
        let chrome = tokio::spawn(chrome);
        let connection = Connection::new(transport);
        let session = connection.attach_to_target("main").await.unwrap();
        let page = Page::new(session, Arc::default());
        let count = |what: &str| {
            let log = log.lock_unpoisoned();
            log.iter().filter(|line| *line == what).count()
        };
        // Each frame and whether it hangs.
        let listed = || async {
            let frames = page.frames().await.unwrap();
            let listed = frames.iter();
            listed
                .map(|f| (f.info.url.clone(), f.session().is_silent()))
                .collect::<Vec<_>>()
        };
        let expected = |silent| {
            [("main", false), ("stuck", silent), ("a", false)]
                .map(|(id, silent)| (format!("http://{id}/"), silent))
        };

        // A caller that gives up earlier spares the next one the wait.
        let early = tokio::time::timeout(Duration::from_millis(500), page.frames()).await;
        assert!(early.is_err());
        while page
            .session
            .silent_frames()
            .lock_unpoisoned()
            .silent
            .is_empty()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for _ in 0..3 {
            assert_eq!(listed().await, expected(true));
        }
        assert_eq!(count("Target.attachToTarget stuck"), 1);
        assert_eq!(count("Page.getFrameTree stuck"), 1);
        assert_eq!(count("Target.detachFromTarget stuck"), 0);
        let frames = page.frames().await.unwrap();
        let read = frames[1].session().get_frame_tree().await;
        assert_eq!(read.unwrap_err().code(), ErrorCode::Unresponsive);
        // Only the iframe knows whether this one is inside it.
        let inner = page.frame_target_id("inner").await;
        assert_eq!(inner.unwrap_err().code(), ErrorCode::Unresponsive);
        assert_eq!(count("Page.getFrameTree stuck"), 1);
        drop(frames);

        answer.notify_one();
        while listed().await != expected(false) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(count("Page.getFrameTree stuck"), 2);
        // Both sessions on it end: the one that hung, and the one that read it.
        while count("Target.detachFromTarget stuck") < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop((page, connection));
        // Nothing keeps the connection open.
        tokio::time::timeout(Duration::from_secs(20), chrome)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn a_capture_dropped_mid_attach_detaches_what_chrome_attached() {
        let (page, mut peer) = page().await;
        let kept = page.clone();
        let frames = tokio::spawn(async move { page.frames().await });
        answer_discovery(&mut peer, &[("a", "main")], tree("main", &[])).await;
        let attach = commands(&mut peer, "Target.attachToTarget", 1).await;
        frames.abort();
        assert!(frames.await.unwrap_err().is_cancelled());
        reply(&mut peer, &attach[0], json!({"sessionId":"s-late"})).await;
        assert_eq!(detached(&mut peer, 1).await, ["s-late"]);
        drop(kept);
    }

    #[tokio::test]
    async fn attaches_are_bounded() {
        let (page, mut peer) = page().await;
        let frames = tokio::spawn(async move { page.frames().await });
        let ids: Vec<_> = (0..=CONCURRENT_ATTACHES).map(|i| format!("f{i}")).collect();
        let iframes: Vec<_> = ids.iter().map(|id| (id.as_str(), "main")).collect();
        answer_discovery(&mut peer, &iframes, tree("main", &[])).await;
        let attaches = commands(&mut peer, "Target.attachToTarget", CONCURRENT_ATTACHES).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(100), next_command(&mut peer))
                .await
                .is_err()
        );
        // A finished frame makes room for the last one.
        reply(&mut peer, &attaches[0], json!({"sessionId":"s-f0"})).await;
        let trees = commands(&mut peer, "Page.getFrameTree", 1).await;
        reply(&mut peer, &trees[0], json!({"frameTree":tree("f0", &[])})).await;
        let last = commands(&mut peer, "Target.attachToTarget", 1).await;
        assert_eq!(
            last[0]["params"]["targetId"],
            format!("f{CONCURRENT_ATTACHES}")
        );
        frames.abort();
    }

    /// Regression: 32 iframes that hung kept the next one back until they were
    /// given up, and one that hung those inside it.
    #[tokio::test]
    async fn iframes_that_hang_do_not_keep_others_back() {
        let (page, mut peer) = page().await;
        let frames = tokio::spawn(async move { page.frames().await });
        let ids: Vec<_> = (0..=CONCURRENT_ATTACHES).map(|i| format!("f{i}")).collect();
        let mut iframes: Vec<_> = ids.iter().map(|id| (id.as_str(), "main")).collect();
        iframes.extend([("inner", "f0"), ("innermost", "inner")]);
        answer_discovery(&mut peer, &iframes, tree("main", &[])).await;
        let mut attached = HashSet::new();
        let all = async {
            while attached.len() < iframes.len() {
                let command = next_command(&mut peer).await;
                if command["method"] == "Target.attachToTarget" {
                    let target = command["params"]["targetId"].as_str().unwrap().to_owned();
                    reply(
                        &mut peer,
                        &command,
                        json!({"sessionId":format!("s-{target}")}),
                    )
                    .await;
                    attached.insert(target);
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(2), all)
            .await
            .unwrap();
        frames.abort();
    }

    /// A page with one iframe, `child`, that is moving to its own process:
    /// the page's frame tree has already dropped it, and Chrome lists its
    /// target only from the `listed_from`th `Target.getTargets` on.
    async fn page_with_moving_frame(listed_from: usize) -> (Page, tokio::task::JoinHandle<()>) {
        let (transport, mut peer) = connect(None, Duration::from_secs(5), false).await;
        let chrome = tokio::spawn(async move { serve(&mut peer, listed_from).await });
        let connection = Connection::new(transport);
        let session = connection.attach_to_target("top").await.unwrap();
        let page = Page::new(session, Arc::new(crate::BrowserConfig::plain()));
        (page, chrome)
    }

    async fn serve(peer: &mut Peer, listed_from: usize) {
        let mut listings = 0;
        loop {
            let command = next_command(peer).await;
            let session = command["sessionId"].as_str().unwrap_or_default();
            let result = match command["method"].as_str().unwrap() {
                "Target.attachToTarget" => json!({"sessionId": command["params"]["targetId"]}),
                "Target.getTargets" => {
                    listings += 1;
                    let child = json!({
                        "targetId": "child", "type": "iframe", "url": "http://b.test/",
                        "parentFrameId": "top",
                    });
                    json!({"targetInfos": if listings < listed_from { vec![] } else { vec![child] }})
                }
                "Page.getFrameTree" => {
                    json!({"frameTree": {"frame": {"id": session, "url": "http://a.test/"}}})
                }
                "Page.createIsolatedWorld" => json!({"executionContextId": 1}),
                "Runtime.callFunctionOn" if command["params"]["returnByValue"] == true => {
                    json!({"result": {"value": true}})
                }
                "Runtime.callFunctionOn" => json!({"result": {"objectId": "iframe"}}),
                "DOM.describeNode" => json!({"node": {"frameId": "child"}}),
                _ => json!({"result": {}}),
            };
            send_json(peer, json!({"id": command["id"], "result": result})).await;
        }
    }

    #[tokio::test]
    async fn a_frame_missed_while_it_changes_process_is_looked_up_again() {
        let (page, chrome) = page_with_moving_frame(2).await;
        assert_eq!(page.frame_target_id("child").await.unwrap(), "child");
        chrome.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_measurement_waits_while_an_iframe_goes_on_changing_size() {
        // How long it took, and whether it ended well, for a mismatch that
        // changes for `changes` and ends after `ends`.
        let measured = |changes: f64, ends: f64| async move {
            let started = Instant::now();
            let result = once_resized(|_| async move {
                let at = started.elapsed().as_secs_f64();
                if at >= ends {
                    return Ok(());
                }
                Err(Unmapped::Resizing(vec![at.min(changes)]))
            })
            .await;
            (started.elapsed().as_secs(), result.map_err(|e| e.code()))
        };
        let refused = Err(ErrorCode::PreconditionFailed);
        assert_eq!(measured(0.0, 1.0).await, (1, Ok(())));
        assert_eq!(measured(0.0, 60.0).await, (2, refused));
        assert_eq!(measured(6.0, 7.0).await, (7, Ok(())));
        assert_eq!(measured(6.0, 60.0).await, (8, refused));
        assert_eq!(measured(60.0, 60.0).await, (10, refused));
    }

    #[tokio::test]
    async fn a_wait_inside_a_moving_iframe_polls_and_an_unknown_frame_still_fails() {
        let (page, chrome) = page_with_moving_frame(usize::MAX).await;
        let scoped = LocatorSpec::css("button").within("iframe");
        let waited = page
            .wait_until(Expectation::visible(scoped))
            .timeout(Duration::from_millis(300))
            .await;
        assert_eq!(waited.unwrap_err().code(), ErrorCode::Timeout);
        // Nothing shows this frame, so a wait on it does not run out its time.
        let pinned = LocatorSpec::css("button").in_frame("gone");
        let waited = page.wait_until(Expectation::visible(pinned)).await;
        assert_eq!(waited.unwrap_err().code(), ErrorCode::PreconditionFailed);
        chrome.abort();
    }
}
