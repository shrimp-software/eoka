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
    };
    let field = Element {
        page: page.clone(),
        backend_node_id: backend_id_in_frames(page, "field").await,
        frame_id: None,
        document: page.document(),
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
    let node = query(&page, &LocatorSpec::css("p"), Pick::All)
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
        };
        closed_shadow_roots(&node, world).await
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
    assert_eq!(roots.await.unwrap().unwrap(), ["root-11", "root-13"]);
}
