use super::*;
use crate::test_support::launch_chrome;
use crate::TextMatch;
use std::time::Duration;

#[test]
fn an_invalid_selector_is_named() {
    assert_eq!(
        invalid_query(&LocatorSpec::css("a[[")),
        "invalid CSS selector \"a[[\""
    );
}

/// A local HTTP server answering every GET with `page(path)` as HTML.
async fn serve(page: fn(&str) -> String) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = vec![0u8; 4096];
                let read = stream.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let body = page(path);
                let _ = stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            });
        }
    });
    base
}

#[test]
fn property_sorts_only_selected_values() {
    let properties = json!({"selected": ["b", "a", "c"], "files": ["b", "a"]});
    assert_eq!(
        Node::property(&properties, "selected"),
        json!(["a", "b", "c"])
    );
    assert_eq!(Node::property(&properties, "files"), json!(["b", "a"]));
    assert_eq!(Node::property(&properties, "missing"), Value::Null);
    // A non-array `selected` is returned as it is.
    assert_eq!(
        Node::property(&json!({"selected": "a"}), "selected"),
        json!("a")
    );
}

#[test]
fn world_mismatch_reads_only_the_exception_description() {
    let reply = |description: &str| json!({"exceptionDetails": {"exception": {"description": description}}});
    assert!(world_mismatch(&reply(&format!(
        "Error: {WORLD_MISMATCH}\n    at x"
    ))));
    assert!(!world_mismatch(&reply("Error: something else")));
    assert!(!world_mismatch(
        &json!({"result": {"value": WORLD_MISMATCH}})
    ));
    assert!(!world_mismatch(&json!({})));
}

#[test]
fn only_node_and_backend_node_queries_are_pinned() {
    let backend = LocatorSpec::new(LocatorQuery::BackendNode { id: 7.into() });
    assert_eq!(pinned(&backend), Some(json!({"backendNodeId": 7})));
    assert!(is_pinned(&backend));
    let node = LocatorSpec::new(LocatorQuery::Node { id: 3.into() });
    assert_eq!(pinned(&node), Some(json!({"nodeId": 3})));
    assert!(is_pinned(&node));
    for query in [
        LocatorQuery::Css {
            selector: "a".into(),
        },
        LocatorQuery::Text {
            text: "a".into(),
            matching: TextMatch::Contains,
        },
        LocatorQuery::Placeholder { text: "a".into() },
        LocatorQuery::Role {
            role: "button".into(),
            name: None,
            matching: TextMatch::Contains,
        },
        LocatorQuery::Label {
            text: "a".into(),
            matching: TextMatch::Contains,
        },
    ] {
        let spec = LocatorSpec::new(query);
        assert_eq!(pinned(&spec), None);
        assert!(!is_pinned(&spec));
    }
}

#[test]
fn with_first_index_keeps_an_explicit_index() {
    let mut spec = LocatorSpec::css("p");
    assert_eq!(with_first_index(spec.clone()).index, Some(0));
    spec.index = Some(4);
    assert_eq!(with_first_index(spec).index, Some(4));
}

/// The context id of the page's cached top-frame world, if any.
fn cached_world(page: &Page) -> Option<i64> {
    let key = (
        page.session().session_id().as_str().to_owned(),
        page.target_id().as_str().to_owned(),
    );
    worlds().get(&key).map(|world| world.context)
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_an_element_from_a_previous_document_is_stale_at_once() {
    let base = serve(|path| format!("<p id=p>{}</p>", path.trim_start_matches('/'))).await;
    let browser = launch_chrome().await;
    let page = browser.new_page(&format!("{base}/old")).await.unwrap();
    let old = page.locator("p").element().await.unwrap();
    assert_eq!(old.text().await.unwrap(), "old");
    let dead = cached_world(&page).expect("the first find caches a world");
    page.goto(format!("{base}/new")).await.unwrap();

    // A live node of the new document, pinned before any locator ran
    // there: the cached world died with the old document, so the read
    // replaces it once and succeeds.
    let new = Element {
        page: page.clone(),
        backend_node_id: backend_id_in_frames(&page, "p").await,
        frame_id: None,
        document: page.document(),
        remembered: None,
    };
    assert_eq!(new.text().await.unwrap(), "new");
    let world = cached_world(&page).expect("the replacement world is cached");
    assert_ne!(world, dead);

    // The old node is stale at once.
    let start = std::time::Instant::now();
    let error = old.text().await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
    assert_eq!(cached_world(&page), Some(world));
    // Later reads keep that world: no new world per read, no waiting.
    for _ in 0..3 {
        assert_eq!(old.text().await.unwrap_err().code(), ErrorCode::TargetStale);
        assert_eq!(
            old.is_visible().await.unwrap_err().code(),
            ErrorCode::TargetStale
        );
    }
    assert_eq!(cached_world(&page), Some(world));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    // A wait on the pinned node fails at once instead of polling.
    let pinned = LocatorSpec::new(LocatorQuery::BackendNode {
        id: old.backend_node_id.into(),
    });
    let start = std::time::Instant::now();
    let error = page
        .wait_for_expectation(
            &crate::Expectation::Visible { target: pinned },
            Duration::from_secs(10),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    // The new document resolves in the same world.
    assert_eq!(
        page.locator("p")
            .element()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "new"
    );
    assert_eq!(cached_world(&page), Some(world));
    browser.close().await.unwrap();
}

/// The backend node id of the element with `id` anywhere in the page,
/// child frames included, once it exists.
async fn backend_id_in_frames(page: &Page, id: &str) -> i64 {
    fn find(node: &Value, id: &str) -> Option<i64> {
        let attributes = node["attributes"].as_array();
        if attributes.is_some_and(|a| a.chunks(2).any(|pair| pair[0] == "id" && pair[1] == id)) {
            return node["backendNodeId"].as_i64();
        }
        let children = node["children"].as_array().into_iter().flatten();
        children
            .chain(node.get("contentDocument"))
            .find_map(|child| find(child, id))
    }
    for _ in 0..100 {
        let document: Value = page
            .session()
            .send("DOM.getDocument", &json!({"depth":-1,"pierce":true}))
            .await
            .unwrap();
        if let Some(found) = find(&document["root"], id) {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no element #{id} in any frame");
}

/// An Element pinned by backend id with no frame, as eoka-tools builds
/// from accessibility refs, works inside a child frame: reads run in that
/// frame's isolated world and a click lands on the element, not at its
/// frame-local coordinates.
async fn pinned_frame_element_works(page: &Page) {
    let button = Element {
        page: page.clone(),
        backend_node_id: backend_id_in_frames(page, "go").await,
        frame_id: None,
        document: page.document(),
        remembered: None,
    };
    let field = Element {
        page: page.clone(),
        backend_node_id: backend_id_in_frames(page, "field").await,
        frame_id: None,
        document: page.document(),
        remembered: None,
    };
    assert!(button.is_visible().await.unwrap());
    assert_eq!(button.text().await.unwrap(), "go");
    assert_eq!(
        button.get_attribute("id").await.unwrap().as_deref(),
        Some("go")
    );
    assert_eq!(field.value().await.unwrap(), "inner");
    let receipt = button
        .click()
        .expect(crate::Expectation::Text {
            target: LocatorSpec::new(LocatorQuery::BackendNode {
                id: button.backend_node_id.into(),
            }),
            value: "clicked".into(),
            matching: TextMatch::Exact,
        })
        .timeout(Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, crate::ActionOutcome::VerifiedComplete);
    assert_eq!(button.text().await.unwrap(), "clicked");
    // The top frame's own clicks were not hit.
    assert_eq!(page.eval::<u32>("window.topClicks").await.unwrap(), 0);
}

fn framed_page(inner: &str) -> String {
    format!(
        "<body onclick='window.topClicks++'><script>window.topClicks=0</script>\
         <div style='margin:200px 0 0 300px'><iframe src='{inner}' style='width:300px;height:150px'></iframe></div></body>"
    )
}

/// Pages for nested-frame layouts; the query carries the next URL, so
/// one router serves every origin.
fn frames_router(path: &str) -> String {
    if let Some(next) = path.strip_prefix("/top?") {
        framed_page(next)
    } else if let Some(next) = path.strip_prefix("/mid?") {
        format!("<iframe src='{next}' style='margin:10px;width:260px;height:120px'></iframe>")
    } else if let Some(other) = path.strip_prefix("/two?") {
        format!(
            "<body onclick='window.topClicks++'><script>window.topClicks=0</script>\
             <iframe src='{other}/blank'></iframe>\
             <div style='margin:100px 0 0 300px'><iframe src='{other}/inner' style='width:300px;height:150px'></iframe></div></body>"
        )
    } else if path == "/blank" {
        "<p>blank</p>".into()
    } else {
        inner_page()
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_a_pinned_node_resolves_in_its_own_frame_among_nested_and_sibling_frames() {
    let a = serve(frames_router).await;
    let b = serve(frames_router).await;
    let browser = launch_chrome().await;
    // Top a, child b, grandchild a: the top world can wrap the node but
    // cannot see its frame owner, which sits in b's document.
    let page = browser
        .new_page(&format!("{a}/top?{b}/mid?{a}/inner"))
        .await
        .unwrap();
    pinned_frame_element_works(&page).await;
    // Two b siblings under a: the first sibling's world can wrap the
    // second's node, but the node belongs to the second.
    page.goto(format!("{a}/two?{b}")).await.unwrap();
    pinned_frame_element_works(&page).await;
    browser.close().await.unwrap();
}

fn inner_page() -> String {
    "<button id=go style='margin:40px' onclick=\"this.textContent='clicked'\">go</button><input id=field value=inner>".into()
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_a_pinned_node_in_a_same_origin_frame_resolves_in_its_frame() {
    let base = serve(|path| {
        if path == "/inner" {
            inner_page()
        } else {
            framed_page("/inner")
        }
    })
    .await;
    let browser = launch_chrome().await;
    let page = browser.new_page(&format!("{base}/")).await.unwrap();
    pinned_frame_element_works(&page).await;
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_a_pinned_node_in_a_cross_origin_frame_resolves_in_its_frame() {
    // Another port on the same host is cross-origin but same-site, so
    // the frame stays in the page's process and session.
    let inner = serve(|_| inner_page()).await;
    let base = serve(|path| framed_page(path.strip_prefix("/?").unwrap_or_default())).await;
    let browser = launch_chrome().await;
    let page = browser
        .new_page(&format!("{base}/?{inner}/"))
        .await
        .unwrap();
    pinned_frame_element_works(&page).await;
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_dropping_a_match_list_releases_it_and_its_elements() {
    let browser = launch_chrome().await;
    let page = browser
        .new_page("data:text/html,<p>a</p><p>b</p>")
        .await
        .unwrap();
    let node = query(
        &page,
        &LocatorSpec::css("p"),
        Pick::All,
        None,
        &Unread::default(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        all_elements(&page, &LocatorSpec::css("p"))
            .await
            .unwrap()
            .len(),
        2
    );
    let session = node.session.clone();
    let array = node.object.clone();
    // An element object derived from the array, as all_elements gets them.
    let properties: Value = session
        .send(
            "Runtime.getProperties",
            &json!({"objectId":array,"ownProperties":true}),
        )
        .await
        .unwrap();
    let element = properties["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|property| property["name"] == "0")
        .and_then(|property| property["value"]["objectId"].as_str())
        .unwrap()
        .to_owned();
    let call = |object: String| {
        let session = session.clone();
        async move {
            session
                .send::<_, Value>(
                    "Runtime.callFunctionOn",
                    &json!({"objectId":object,"functionDeclaration":"function(){return 1}","returnByValue":true}),
                )
                .await
        }
    };
    call(element.clone()).await.unwrap();
    drop(node);
    tokio::time::timeout(Duration::from_secs(2), async {
        while call(element.clone()).await.is_ok() || call(array.clone()).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("dropping the node must release the array and its element objects");
    browser.close().await.unwrap();
}

#[tokio::test]
async fn closed_roots_resolve_together_in_document_order() {
    use crate::cdp::test_peer::{connect, next_command, send_json};
    let (transport, mut peer) = connect(None, Duration::from_secs(5), true).await;
    let roots = tokio::spawn(async move {
        let connection = crate::cdp::Connection::new(transport);
        let session = connection.attach_to_target("main").await.unwrap();
        let node = Node::new(session, None, None);
        let world = World {
            context: 7,
            token: 1,
            fresh: true,
            document: 0,
            number: u64::MAX,
            kept: Kept::default(),
        };
        let roots = closed_shadow_roots(&node, &world).await.unwrap().unwrap();
        // What a search was called with is not resolved again.
        note_handed(&world, &roots);
        (roots, closed_shadow_roots(&node, &world).await)
    });
    let command = next_command(&mut peer).await;
    send_json(
        &mut peer,
        json!({"id":command["id"],"result":{"sessionId":"closed-roots"}}),
    )
    .await;
    let command = next_command(&mut peer).await;
    assert_eq!(command["method"], "Runtime.evaluate");
    send_json(
        &mut peer,
        json!({"id":command["id"],"result":{"result":{"objectId":"document"}}}),
    )
    .await;
    let command = next_command(&mut peer).await;
    assert_eq!(command["method"], "DOM.describeNode");
    let children: Vec<_> = [11, 12, 13]
        .iter()
        .map(|id| {
            json!({"backendNodeId":id + 100,"shadowRoots":[
                {"backendNodeId":id,"shadowRootType":"closed","children":[]}
            ],"children":[]})
        })
        .collect();
    send_json(
        &mut peer,
        json!({"id":command["id"],"result":{"node":{"backendNodeId":1,"children":children}}}),
    )
    .await;
    // All three are sent before any is answered.
    let mut resolves = Vec::new();
    for _ in 0..3 {
        resolves.push(next_command(&mut peer).await);
    }
    for command in resolves.iter().rev() {
        assert_eq!(command["method"], "DOM.resolveNode");
        let id = &command["params"]["backendNodeId"];
        // The second was removed since the scan.
        let reply = if *id == 12 {
            json!({"id":command["id"],"error":{"code":-32000,"message":"No node with given id found"}})
        } else {
            json!({"id":command["id"],"result":{"object":{"objectId":format!("root-{id}")}}})
        };
        send_json(&mut peer, reply).await;
    }
    let command = next_command(&mut peer).await;
    assert_eq!(command["method"], "Runtime.evaluate");
    send_json(
        &mut peer,
        json!({"id":command["id"],"result":{"result":{"objectId":"document"}}}),
    )
    .await;
    let command = next_command(&mut peer).await;
    assert_eq!(command["method"], "DOM.describeNode");
    let mut children = children;
    children.remove(1);
    children.push(json!({"backendNodeId":114,"shadowRoots":[
        {"backendNodeId":14,"shadowRootType":"closed","children":[]}
    ],"children":[]}));
    send_json(
        &mut peer,
        json!({"id":command["id"],"result":{"node":{"backendNodeId":1,"children":children}}}),
    )
    .await;
    let command = next_command(&mut peer).await;
    assert_eq!(command["method"], "DOM.resolveNode");
    assert_eq!(command["params"]["backendNodeId"], 14);
    send_json(
        &mut peer,
        json!({"id":command["id"],"result":{"object":{"objectId":"root-14"}}}),
    )
    .await;
    let (first, second) = roots.await.unwrap();
    assert_eq!(first, [(11, "root-11".into()), (13, "root-13".into())]);
    assert_eq!(second.unwrap().unwrap(), [(14, "root-14".into())]);
}

#[test]
fn slow_frames_are_searched_fewer_at_a_time() {
    let quick = Duration::from_millis(400);
    let slow = Duration::from_secs(3);
    assert_eq!(frames_together(FIRST_FRAMES, quick), FIRST_FRAMES + 1);
    assert_eq!(frames_together(MOST_FRAMES, quick), MOST_FRAMES);
    assert_eq!(frames_together(MOST_FRAMES, slow), MOST_FRAMES / 2);
    assert_eq!(frames_together(1, slow), 1);
}

#[test]
fn a_path_counts_elements_only_and_enters_the_author_shadow_root() {
    let mut root: PathNode = serde_json::from_value(json!({
        "nodeType": 1,
        "children": [
            {"nodeType": 3},
            {"nodeType": 1, "backendNodeId": 1},
            {"nodeType": 8},
            {"nodeType": 1, "backendNodeId": 2, "shadowRoots": [
                {"nodeType": 11, "shadowRootType": "user-agent"},
                {"nodeType": 11, "shadowRootType": "open", "children": [
                    {"nodeType": 3},
                    {"nodeType": 1, "backendNodeId": 3},
                ]},
            ]},
        ],
    }))
    .unwrap();
    root.keep_elements();
    let id = |path: &[i64]| root.follow(path).map(|node| node.backend_node_id);
    assert_eq!(id(&[0]), Some(1));
    assert_eq!(id(&[1]), Some(2));
    assert_eq!(id(&[1, -1, 0]), Some(3));
    assert_eq!(id(&[2]), None);
    assert_eq!(id(&[0, -1]), None);
}

/// A fake Chrome whose page `main` holds `frames` child frames, `f1` onwards.
/// A frame's isolated world has its number as context id; `main` has 1000.
struct FramedPeer {
    peer: crate::cdp::test_peer::Peer,
    frames: usize,
    /// Object groups that hold something and have not been released.
    groups: std::collections::HashSet<String>,
}

impl FramedPeer {
    async fn start(frames: usize) -> (Page, Self) {
        use crate::cdp::test_peer::{connect, next_command, send_json};
        let (transport, mut peer) = connect(None, Duration::from_secs(30), true).await;
        let connection = crate::cdp::Connection::new(transport);
        let attach = tokio::spawn(async move { connection.attach_to_target("main").await });
        let command = next_command(&mut peer).await;
        // The world cache is shared by every test in the process.
        let session = format!("framed-{}", fastrand::u64(..));
        let reply = json!({"id":command["id"],"result":{"sessionId":session}});
        send_json(&mut peer, reply).await;
        let page = Page::new(attach.await.unwrap().unwrap(), Arc::default());
        let groups = std::collections::HashSet::new();
        (
            page,
            Self {
                peer,
                frames,
                groups,
            },
        )
    }

    async fn next(&mut self) -> Value {
        crate::cdp::test_peer::next_command(&mut self.peer).await
    }

    async fn reply(&mut self, command: &Value, result: &Value) {
        let reply = json!({"id":command["id"],"result":result});
        crate::cdp::test_peer::send_json(&mut self.peer, reply).await;
    }

    /// Answers `command` as a page where only the frames in `matching` match.
    async fn answer(&mut self, command: &Value, matching: &[u64]) {
        let params = &command["params"];
        if let Some(group) = params["objectGroup"].as_str() {
            if command["method"] == "Runtime.releaseObjectGroup" {
                self.groups.remove(group);
            } else {
                self.groups.insert(group.to_owned());
            }
        }
        let result = match command["method"].as_str().unwrap() {
            "Target.getTargets" => json!({"targetInfos":[]}),
            "Page.getFrameTree" => {
                let children: Vec<_> = (1..=self.frames)
                    .map(|n| json!({"frame":{"id":format!("f{n}"),"url":"about:blank"}}))
                    .collect();
                json!({"frameTree":{"frame":{"id":"main","url":"about:blank"},"childFrames":children}})
            }
            "Page.createIsolatedWorld" => {
                let id = params["frameId"].as_str().unwrap();
                let context = id.strip_prefix('f').map_or(1000, |n| n.parse().unwrap());
                json!({"executionContextId":context})
            }
            "Runtime.evaluate" if params["expression"] == "document" => {
                json!({"result":{"objectId":"document"}})
            }
            "Runtime.callFunctionOn" => match params["executionContextId"].as_u64() {
                Some(context) if matching.contains(&context) => {
                    json!({"result":{"objectId":format!("match-{context}")}})
                }
                _ => json!({"result":{"value":null}}),
            },
            "DOM.describeNode" => json!({"node":{"backendNodeId":1,"children":[]}}),
            _ => json!({"result":{}}),
        };
        self.reply(command, &result).await;
    }

    /// Answers, the frame list after `distance`, until `count` child frames'
    /// worlds are asked for, and returns those commands unanswered.
    async fn held_worlds(&mut self, count: usize, distance: Duration) -> Vec<Value> {
        let mut held = Vec::new();
        while held.len() < count {
            let command = self.next().await;
            if command["method"] == "Page.createIsolatedWorld"
                && command["params"]["frameId"] != "main"
            {
                held.push(command);
            } else {
                if command["method"] == "Page.getFrameTree" {
                    tokio::time::sleep(distance).await;
                }
                self.answer(&command, &[]).await;
            }
        }
        held
    }
}

#[tokio::test]
async fn a_miss_searches_child_frames_together_and_the_first_in_tree_order_wins() {
    let (page, mut chrome) = FramedPeer::start(20).await;
    let searched = page.clone();
    let search = tokio::spawn(async move {
        query(
            &searched,
            &LocatorSpec::css("p"),
            Pick::Strict,
            None,
            &Unread::default(),
        )
        .await
        .map(|node| node.map(|node| node.object.clone()))
    });
    // The first ones are all asked before any has answered.
    let mut commands = chrome.held_worlds(FIRST_FRAMES, NEAR * 2).await;
    // Later frames always answer first.
    loop {
        for command in commands.drain(..).rev() {
            chrome.answer(&command, &[3, 6, 15]).await;
        }
        if search.is_finished() {
            break;
        }
        let next = crate::cdp::test_peer::next_command(&mut chrome.peer);
        commands.extend(tokio::time::timeout(Duration::from_millis(50), next).await);
    }
    assert_eq!(search.await.unwrap().unwrap().as_deref(), Some("match-3"));
    // Searches given up on let go of what they held too.
    while !chrome.groups.is_empty() {
        let command = chrome.next().await;
        chrome.answer(&command, &[]).await;
    }
    drop(page);
}

// Regression: each source held the search's own key, so a renderer compiled the
// 28 KB anew for every frame and every page.
#[tokio::test]
async fn every_frame_is_searched_with_the_same_source() {
    let (page, mut chrome) = FramedPeer::start(5).await;
    let search = tokio::spawn(async move { page.locator("p").exists().await });
    let (mut searched, mut sources) = (0, std::collections::HashSet::new());
    while !search.is_finished() {
        let next = crate::cdp::test_peer::next_command(&mut chrome.peer);
        let Ok(command) = tokio::time::timeout(Duration::from_millis(50), next).await else {
            continue;
        };
        let params = &command["params"];
        if command["method"] == "Runtime.callFunctionOn" && !params["executionContextId"].is_null()
        {
            searched += 1;
            sources.insert(params["functionDeclaration"].to_string());
        }
        chrome.answer(&command, &[]).await;
    }
    assert!(!search.await.unwrap().unwrap());
    assert_eq!((searched, sources.len()), (6, 1));
}

#[tokio::test]
async fn counting_matches_describes_none_of_them() {
    let (page, mut chrome) = FramedPeer::start(0).await;
    let count = tokio::spawn(async move { page.locator("p").count().await });
    loop {
        let command = chrome.next().await;
        if command["params"]["objectId"] == "match-1000" {
            chrome
                .reply(&command, &json!({"result":{"value":40}}))
                .await;
            break;
        }
        chrome.answer(&command, &[1000]).await;
    }
    assert_eq!(count.await.unwrap().unwrap(), 40);
}

#[test]
fn lines_an_editor_does_not_draw_may_read_anything() {
    use super::agrees;
    assert!(agrees("a\nb", "a\nb"));
    assert!(!agrees("a\nb", "a\nb\nc"));
    assert!(agrees("a\n\0\nc", "a\nb\nc"));
    assert!(!agrees("a\n\0\nc", "a\nb\nd"));
    assert!(!agrees("a\n\0\nc", "x\nb\nc"));
    // The lines around a gap are never the same ones.
    assert!(!agrees("a\nb\n\0\nb\nc", "a\nb\nc"));
    assert!(agrees("a\n\0\nc\n\0\ne", "a\nb\nc\nd\ne"));
    assert!(!agrees("a\n\0\nx\n\0\ne", "a\nb\nc\nd\ne"));
}
