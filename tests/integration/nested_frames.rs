use crate::support;
use eoka::{Frame, FrameId, Page};
use serde_json::{json, Value};

async fn fixture(cross_site: bool) -> support::HttpFixture {
    let (middle_host, inner_host) = if cross_site {
        ("b.test", "c.test")
    } else {
        ("a.test", "a.test")
    };
    let mut fixture = support::HttpFixture::start(move |request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        support::Response::html(&match request.target.as_str() {
            "/" => format!(r#"<style>body{{margin:0}} iframe{{position:absolute;left:60px;top:70px;width:500px;height:400px;border:5px solid black;padding:2px;}}</style><div id="open-host"><div id="closed-host"><iframe id="outer" src="http://{middle_host}:{port}/middle"></iframe></div></div>"#),
            "/middle" => format!(r#"<style>body{{margin:0}} iframe{{position:absolute;left:30px;top:40px;width:320px;height:200px;border:3px solid black;padding:4px;}}</style><input id="email" type="email"><script>window.pageOnly=123</script><iframe src="http://{inner_host}:{port}/inner"></iframe>"#),
            _ => r#"<style>body{margin:0}button{position:absolute;left:40px;top:40px;width:80px;height:60px}</style><button id="target">click</button><script>document.querySelector('button').onclick=e=>{document.body.dataset.clicked=JSON.stringify([e.clientX,e.clientY])}</script>"#.to_string(),
        })
    })
    .await;
    fixture.url = format!("http://a.test:{}/", fixture.port());
    fixture
}

#[tokio::test]
#[ignore = "requires Chrome; uses only disposable local fixtures"]
async fn nested_frame_routing_ancestry_native_quads_and_stale_ids() {
    for isolated in [false, true] {
        let fixture = fixture(isolated).await;
        let browser = support::pinned(|config| {
            config.launch.extra_args.extend([
                "--host-resolver-rules=MAP *.test 127.0.0.1".into(),
                "--no-proxy-server".into(),
            ]);
            if isolated {
                config.launch.extra_args.extend([
                    "--disable-features=AutomationControlled,EnableAutomation".into(),
                    "--site-per-process".into(),
                ]);
            }
        })
        .await
        .unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        let inner = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(inner) = page
                    .frames()
                    .await
                    .unwrap()
                    .into_iter()
                    .find(|f| f.info.url.ends_with("/inner"))
                {
                    let ready: bool = page
                        .eval("!!document.querySelector('#target')")
                        .frame(Frame::Id(inner.info.id.clone()))
                        .await
                        .unwrap();
                    if ready {
                        break inner;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("nested frame ready");
        let ancestry = ancestors(&page, &inner.info.id).await;
        assert_eq!(ancestry.len(), 2);
        assert!(ancestors(&page, &ancestry[1]).await.is_empty());
        assert_eq!(
            ancestors(&page, &ancestry[0]).await,
            vec![ancestry[1].clone()]
        );
        let form: Value = page.eval(r"(() => {
            document.querySelector('#email').value='fixture@example.invalid';
            document.body.dataset.calls=String(Number(document.body.dataset.calls || 0)+1);
            return {host:location.hostname,email:document.querySelector('#email').value,mainGlobal:typeof pageOnly};
        })()").frame(Frame::element("#outer")).await.unwrap();
        assert_eq!(form["host"], if isolated { "b.test" } else { "a.test" });
        assert_eq!(form["email"], "fixture@example.invalid");
        assert_eq!(form["mainGlobal"], "undefined");
        assert_eq!(
            page.eval::<String>("document.body.dataset.calls")
                .frame(Frame::element("#outer"))
                .await
                .unwrap(),
            "1"
        );
        assert_eq!(
            page.eval::<Value>("null")
                .frame(Frame::element("#outer"))
                .await
                .unwrap(),
            Value::Null
        );
        // New combinations: frame + discard, frame + no_await, frame + json.
        page.eval("document.body.dataset.calls='2'")
            .frame(Frame::element("#outer"))
            .discard()
            .await
            .unwrap();
        assert!(page
            .eval("(() => { throw new Error('framed') })()")
            .frame(Frame::element("#outer"))
            .discard()
            .await
            .is_err());
        assert_eq!(
            page.eval::<Value>("new Promise(() => {})")
                .frame(Frame::element("#outer"))
                .no_await()
                .await
                .unwrap(),
            json!({})
        );
        assert_eq!(
            page.eval::<String>("document.body.dataset.calls")
                .frame(Frame::element("#outer"))
                .json(64)
                .await
                .unwrap(),
            "2"
        );
        assert_eq!(
            page.eval::<Value>("'x'.repeat(65)")
                .frame(Frame::element("#outer"))
                .json(64)
                .await
                .unwrap_err()
                .code(),
            eoka::ErrorCode::ResultTooLarge
        );
        page.eval("document.body.dataset.calls='1'")
            .frame(Frame::element("#outer"))
            .no_await()
            .discard()
            .await
            .unwrap();
        page.eval(r#"document.querySelector('#outer').setAttribute('data-label',"a'b")"#)
            .no_await()
            .discard()
            .await
            .unwrap();
        assert_eq!(
            page.eval::<u32>("1+1")
                .frame(Frame::element(r#"iframe[data-label="a'b"]"#))
                .await
                .unwrap(),
            2
        );
        for invalid in ["0", "#missing", "body", fixture.url.as_str()] {
            assert!(page
                .eval::<Value>("document.body.dataset.wrong='yes'")
                .frame(Frame::element(invalid))
                .await
                .is_err());
        }
        page.eval(
            "document.body.appendChild(document.createElement('iframe')).id='duplicate-frame'",
        )
        .no_await()
        .discard()
        .await
        .unwrap();
        assert!(page
            .eval::<Value>("document.body.dataset.wrong='yes'")
            .frame(Frame::element("iframe"))
            .await
            .is_err());
        page.eval("document.querySelector('#duplicate-frame').remove()")
            .no_await()
            .discard()
            .await
            .unwrap();
        assert!(!page
            .eval::<bool>("'wrong' in document.body.dataset")
            .frame(Frame::element("#outer"))
            .await
            .unwrap());
        let targets: Value = page
            .session()
            .transport()
            .send("Target.getTargets", &json!({}))
            .await
            .unwrap();
        let oopifs = targets["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            // The removed duplicate iframe can remain listed until destruction.
            // Assert the routing of the two fixture frames we actually exercise.
            .filter(|t| {
                t["type"] == "iframe"
                    && (t["targetId"] == inner.info.id.as_str()
                        || t["targetId"] == ancestry[0].as_str())
            })
            .count();
        if isolated {
            assert!(oopifs >= 2, "fixture must exercise OOPIF routing");
        } else {
            assert_eq!(oopifs, 0, "fixture must exercise same-process routing");
        }
        let host: String = page
            .eval("location.hostname")
            .frame(Frame::Id(inner.info.id.clone()))
            .await
            .unwrap();
        assert_eq!(host, if isolated { "c.test" } else { "a.test" });
        let quad = page
            .locator("#target")
            .in_frame(inner.info.id.clone())
            .content_quad()
            .await
            .unwrap();
        assert!(quad[2] > quad[0] && quad[5] > quad[3]);
        assert!(page
            .locator("#missing")
            .in_frame(inner.info.id.clone())
            .content_quad()
            .await
            .is_err());
        assert!(page
            .locator("#target")
            .in_frame(inner.info.id.clone())
            .nth(64)
            .content_quad()
            .await
            .is_err());
        assert!(page
            .locator("x".repeat(4097))
            .in_frame(inner.info.id.clone())
            .content_quad()
            .await
            .is_err());
        for mode in ["open", "closed"] {
            let script = format!(
                r#"(() => {{
                const element=document.querySelector('#target');
                const host=document.body.appendChild(document.createElement('div'));
                const root=host.attachShadow({{mode:'{mode}'}});
                root.innerHTML='<div style="transform:scaleX(-1)"><slot></slot></div>';
                host.appendChild(element);
                return true;
            }})()"#
            );
            page.eval::<bool>(&script)
                .frame(Frame::Id(inner.info.id.clone()))
                .await
                .unwrap();
            let reflected = page
                .locator("#target")
                .in_frame(inner.info.id.clone())
                .content_quad()
                .await
                .unwrap();
            assert!(
                reflected[2] < reflected[0],
                "{mode} shadow reflection: {reflected:?}"
            );
            page.eval::<bool>(
                "(document.body.appendChild(document.querySelector('#target')),true)",
            )
            .frame(Frame::Id(inner.info.id.clone()))
            .await
            .unwrap();
            let supported = page
                .locator("#target")
                .in_frame(inner.info.id.clone())
                .content_quad()
                .await
                .unwrap();
            assert!(supported[2] > supported[0]);
        }
        page.eval::<bool>("(document.querySelector('#target').style.display='none',true)")
            .frame(Frame::Id(inner.info.id.clone()))
            .await
            .unwrap();
        assert!(page
            .locator("#target")
            .in_frame(inner.info.id.clone())
            .content_quad()
            .await
            .is_err());
        page.eval::<bool>("(document.querySelector('#target').style.display='',true)")
            .frame(Frame::Id(inner.info.id.clone()))
            .await
            .unwrap();
        page.eval::<bool>("(() => { for(let i=0;i<65;i++)document.body.appendChild(document.createElement('span'));return true; })()").frame(Frame::Id(inner.info.id.clone())).await.unwrap();
        assert!(page
            .locator("span")
            .in_frame(inner.info.id.clone())
            .content_quad()
            .await
            .is_err());
        let null: Option<String> = page
            .eval("null")
            .frame(Frame::Id(inner.info.id.clone()))
            .await
            .unwrap();
        assert_eq!(null, None);
        let null: Option<String> = page.eval("null").no_await().await.unwrap();
        assert_eq!(null, None);
        assert!(page
            .eval::<Value>("undefined")
            .frame(Frame::Id(inner.info.id.clone()))
            .await
            .is_err());
        assert_coordinates(&page, &inner.info.id).await;
        let other = browser.new_page("about:blank").await.unwrap();
        assert!(other
            .frame_point_to_viewport(&inner.info.id, 60.0, 60.0, eoka::PointCheck::Geometry)
            .await
            .is_err());
        assert!(other
            .frame_point_to_viewport(&inner.info.id, 60.0, 60.0, eoka::PointCheck::Input)
            .await
            .is_err());
        assert!(!other
            .frames()
            .await
            .unwrap()
            .iter()
            .any(|f| f.info.id == inner.info.id));
        assert!(other
            .locator("#target")
            .in_frame(inner.info.id.clone())
            .content_quad()
            .await
            .is_err());
        assert!(other
            .eval::<Value>("1")
            .frame(Frame::Id(inner.info.id.clone()))
            .await
            .is_err());
        page.eval::<bool>("(document.querySelector('iframe').remove(), true)")
            .no_await()
            .await
            .unwrap();
        assert!(page
            .eval::<Value>("1")
            .frame(Frame::Id(inner.info.id.clone()))
            .await
            .is_err());
        assert!(!page
            .frames()
            .await
            .unwrap()
            .iter()
            .any(|f| f.info.id == inner.info.id));
        assert!(page
            .locator("#target")
            .in_frame(inner.info.id.clone())
            .content_quad()
            .await
            .is_err());
        assert!(page
            .frame_point_to_viewport(&inner.info.id, 60.0, 60.0, eoka::PointCheck::Geometry)
            .await
            .is_err());
        assert!(page
            .frame_point_to_viewport(&inner.info.id, 60.0, 60.0, eoka::PointCheck::Input)
            .await
            .is_err());
        browser.close().await.unwrap();
    }
}

const PAINT: &str =
    "new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve(true))))";

/// Presses at `at`, inside the frame, and returns where its button got it.
///
/// Chrome's hit test knows of what the page changed a frame or more later, and
/// a frame of another process may run its handler after the press returns. So
/// this moves the pointer until the frame hears of it near (60, 60), where `at`
/// is once Chrome knows of the change, and then waits.
async fn press_inner(page: &Page, frame_id: &FrameId, at: (f64, f64)) -> [f64; 2] {
    let read = |script: &'static str| async move {
        let read = page.eval::<Option<String>>(script);
        read.frame(Frame::Id(frame_id.clone())).await.unwrap()
    };
    read("delete document.body.dataset.clicked; delete document.body.dataset.moved; onmousemove = (e) => { if (Math.hypot(e.clientX - 60, e.clientY - 60) < 3) document.body.dataset.moved = 1 }; null").await;
    let pressed = async {
        while read("document.body.dataset.moved ?? null").await.is_none() {
            page.mouse().move_to(at.0, at.1).await.unwrap();
        }
        page.mouse().click(at.0, at.1).await.unwrap();
        loop {
            if let Some(clicked) = read("document.body.dataset.clicked ?? null").await {
                return serde_json::from_str(&clicked).unwrap();
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), pressed)
        .await
        .expect("press reached inner button")
}

async fn assert_coordinates(page: &Page, frame_id: &FrameId) {
    page.eval::<bool>(PAINT)
        .frame(Frame::Id(frame_id.clone()))
        .await
        .unwrap();
    let (x, y) = page
        .frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Geometry)
        .await
        .unwrap();
    assert!((x - 164.0).abs() < 1.0, "x={x}");
    assert!((y - 184.0).abs() < 1.0, "y={y}");
    assert_eq!(
        page.frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Input)
            .await
            .unwrap(),
        (x, y)
    );
    for ancestor in ancestors(page, frame_id).await {
        for tag in ["div", "iframe"] {
            page.eval::<bool>(&format!("(() => {{const cover=document.createElement('{tag}');cover.id='input-cover';cover.style='position:fixed;inset:0;width:100%;height:100%;border:0;z-index:10000';document.body.appendChild(cover);return true}})()")).frame(Frame::Id(ancestor.clone())).await.unwrap();
            assert!(
                page.frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Input)
                    .await
                    .is_err(),
                "{tag} overlay in {ancestor} accepted"
            );
            assert_eq!(
                page.frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Geometry)
                    .await
                    .unwrap(),
                (x, y)
            );
            page.eval::<bool>("(document.querySelector('#input-cover').remove(),true)")
                .frame(Frame::Id(ancestor.clone()))
                .await
                .unwrap();
        }
    }
    assert_eq!(
        page.frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Input)
            .await
            .unwrap(),
        (x, y)
    );
    let clicked = press_inner(page, frame_id, (x, y)).await;
    assert!((clicked[0] - 60.0).abs() < 1.0);
    assert!((clicked[1] - 60.0).abs() < 1.0);
    let _: bool = page.eval("(() => { const e=document.querySelector('iframe'); e.style.transformOrigin='0 0'; e.style.transform='translate(15px,20px) scale(0.8)'; return true; })()").no_await().await.unwrap();
    let scaled = page
        .frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Geometry)
        .await
        .unwrap();
    assert!((scaled.0 - 158.2).abs() < 1.0, "scaled={scaled:?}");
    assert!((scaled.1 - 181.2).abs() < 1.0, "scaled={scaled:?}");
    assert_eq!(
        page.frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Input)
            .await
            .unwrap(),
        scaled
    );
    let clicked = press_inner(page, frame_id, scaled).await;
    assert!((clicked[0] - 60.0).abs() <= 2.0 && (clicked[1] - 60.0).abs() <= 2.0);
    let _: bool = page
        .eval("(document.querySelector('iframe').style.transform='none', true)")
        .no_await()
        .await
        .unwrap();
    assert!(page
        .frame_point_to_viewport(frame_id, -1.0, 0.0, eoka::PointCheck::Geometry)
        .await
        .is_err());
    let middle = page
        .frames()
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.info.url.ends_with("/middle"))
        .unwrap();
    let _: bool = page
        .eval("(document.body.style.height='1000px', scrollTo(0, 15), true)")
        .frame(Frame::Id(middle.info.id.clone()))
        .await
        .unwrap();
    let (_, scrolled_y) = page
        .frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Geometry)
        .await
        .unwrap();
    assert!((scrolled_y - 169.0).abs() < 1.0, "scrolled_y={scrolled_y}");
    assert_eq!(
        page.frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Input)
            .await
            .unwrap()
            .1,
        scrolled_y
    );
    let _: bool = page
        .eval("(document.querySelector('iframe').style.display='none', true)")
        .no_await()
        .await
        .unwrap();
    assert!(page
        .frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Geometry)
        .await
        .is_err());
    let _: bool = page
        .eval("(document.querySelector('iframe').style.display='block', true)")
        .no_await()
        .await
        .unwrap();
    let _: Value = page
        .eval("document.querySelector('iframe').style.transform='rotate(15deg)'")
        .no_await()
        .await
        .unwrap();
    assert!(page
        .frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Geometry)
        .await
        .is_err());
    page.eval::<bool>("(document.querySelector('iframe').style.transform='none',true)")
        .no_await()
        .await
        .unwrap();
    for mode in ["open", "closed"] {
        page.eval::<bool>(&format!("(() => {{ const host=document.getElementById('{mode}-host'); window.fixtureRoot=host.attachShadow({{mode:'{mode}'}}); fixtureRoot.innerHTML='<div style=\"transform:scaleX(-1)\"><slot></slot></div>'; return true; }})()")).no_await().await.unwrap();
        assert_eq!(
            page.eval::<i32>("1")
                .frame(Frame::Id(frame_id.clone()))
                .await
                .unwrap(),
            1
        );
        assert!(
            page.frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Geometry)
                .await
                .is_err(),
            "{mode} shadow reflection accepted"
        );
        page.eval::<bool>("(fixtureRoot.firstElementChild.style.transform='none',true)")
            .no_await()
            .await
            .unwrap();
        page.eval::<bool>(PAINT).await.unwrap();
        page.frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Geometry)
            .await
            .unwrap_or_else(|e| panic!("{mode} positive shadow control: {e}"));
        page.eval::<bool>("(fixtureRoot.firstElementChild.style.opacity='0',true)")
            .no_await()
            .await
            .unwrap();
        assert!(
            page.frame_point_to_viewport(frame_id, 60.0, 60.0, eoka::PointCheck::Geometry)
                .await
                .is_err(),
            "{mode} hidden slot accepted"
        );
        page.eval::<bool>("(fixtureRoot.firstElementChild.style.opacity='1',true)")
            .no_await()
            .await
            .unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome; uses only disposable local fixtures"]
async fn frame_sessions_reach_every_frame_document_and_pin_its_nodes() {
    for isolated in [false, true] {
        let fixture = fixture(isolated).await;
        let browser = support::pinned(|config| {
            config.launch.extra_args.extend([
                "--host-resolver-rules=MAP *.test 127.0.0.1".into(),
                "--no-proxy-server".into(),
            ]);
            if isolated {
                config.launch.extra_args.push("--site-per-process".into());
            }
        })
        .await
        .unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        let (inner, button) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let frames = page.frames().await.unwrap();
                if let Some(inner) = frames.iter().find(|f| f.info.url.ends_with("/inner")) {
                    let tree: Value = inner
                        .session()
                        .send(
                            "Accessibility.getFullAXTree",
                            &json!({"frameId": inner.info.id}),
                        )
                        .await
                        .unwrap();
                    let button = tree["nodes"].as_array().unwrap().iter().find_map(|node| {
                        (node["role"]["value"] == "button")
                            .then(|| node["backendDOMNodeId"].as_i64())
                            .flatten()
                    });
                    if let Some(button) = button {
                        break (inner.clone(), button);
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("inner frame accessibility tree");
        let frames = page.frames().await.unwrap();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].info.parent_id, None);
        assert_eq!(frames[0].session().target_id(), page.target_id());
        assert_eq!(
            frames.iter().filter(|f| f.is_out_of_process()).count(),
            if isolated { 2 } else { 0 }
        );
        assert_eq!(inner.is_out_of_process(), isolated);
        assert_eq!(
            ancestors(&page, &inner.info.id).await[0],
            inner.info.parent_id.clone().unwrap()
        );
        drop(frames);
        page.act(eoka::Action::Click {
            target: eoka::LocatorSpec::new(eoka::LocatorQuery::BackendNode { id: button.into() })
                .in_frame(inner.info.id.clone()),
            pace: Some(eoka::Pace::Native),
            count: eoka::ClickCount::Single,
        })
        .options(eoka::ActionOptions::default())
        .await
        .unwrap();
        // A plain click proves dispatch only; the out-of-process frame may
        // run its handler after the click returns.
        let clicked = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let clicked: String = page
                    .eval("document.body.dataset.clicked || ''")
                    .frame(Frame::Id(inner.info.id.clone()))
                    .await
                    .unwrap();
                if !clicked.is_empty() {
                    break clicked;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await;
        assert!(clicked.is_ok(), "isolated={isolated}");
        drop(inner);
    }
}

/// `frame_id`'s ancestors, nearest first, walked through `FrameInfo::parent_id`.
async fn ancestors(page: &eoka::Page, frame_id: &eoka::FrameId) -> Vec<eoka::FrameId> {
    let frames = page.frames().await.unwrap();
    let parent = |id: &eoka::FrameId| {
        frames
            .iter()
            .find(|f| f.info.id == *id)
            .expect("frame in snapshot")
            .info
            .parent_id
            .clone()
    };
    let mut chain = Vec::new();
    let mut id = frame_id.clone();
    while let Some(next) = parent(&id) {
        chain.push(next.clone());
        id = next;
    }
    chain
}

/// Six sites' frames, each around a frame of yet another site.
async fn many_sites() -> support::HttpFixture {
    let mut fixture = support::HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        let frame = |host: &str, path: &str| {
            format!(r#"<iframe src="http://{host}.test:{port}/{path}"></iframe>"#)
        };
        let path = request.target.trim_start_matches('/').to_owned();
        support::Response::html(&match path.strip_prefix("middle") {
            Some(index) => frame(&format!("inner{index}"), &format!("inner{index}")),
            None if path.is_empty() => (0..6)
                .map(|index| frame(&format!("site{index}"), &format!("middle{index}")))
                .collect(),
            None => format!("<p>{path}</p>"),
        })
    })
    .await;
    fixture.url = format!("http://top.test:{}/", fixture.port());
    fixture
}

fn paths(frames: &[eoka::FrameSession]) -> Vec<String> {
    frames
        .iter()
        .map(|f| f.info.url.rsplit('/').next().unwrap().to_owned())
        .collect()
}

#[tokio::test]
#[ignore = "requires Chrome; uses only disposable local fixtures"]
async fn repeated_and_racing_frame_reads_keep_order_identity_and_no_sessions() {
    let fixture = many_sites().await;
    let browser = support::site_isolated_browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let mut expected = vec![String::new()];
    for index in 0..6 {
        expected.extend([format!("middle{index}"), format!("inner{index}")]);
    }
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while paths(&page.frames().await.unwrap()) != expected {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("every frame loads");

    let mut events = page.session().transport().subscribe();
    let sessions = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
    let attached = std::sync::Arc::clone(&sessions);
    // Sessions the reads attach report on the browser session; a frame's
    // auto-attached one reports on its parent's.
    let counter = tokio::spawn(async move {
        let mut total = 0;
        while let Ok(event) = events.recv().await {
            let session = event.params["sessionId"].as_str().map(str::to_owned);
            if let (None, Some(session)) = (&event.session_id, session) {
                match event.method.as_str() {
                    "Target.attachedToTarget" => {
                        total += 1;
                        attached.lock().unwrap().insert(session);
                    }
                    "Target.detachedFromTarget" => {
                        attached.lock().unwrap().remove(&session);
                    }
                    _ => {}
                }
            }
        }
        total
    });

    let identity = "[navigator.userAgent, navigator.webdriver, navigator.hardwareConcurrency, navigator.languages.join(), Intl.DateTimeFormat().resolvedOptions().timeZone]";
    let own: Value = page.eval(identity).await.unwrap();
    for _ in 0..100 {
        assert_eq!(paths(&page.frames().await.unwrap()), expected);
    }
    for frame in page.frames().await.unwrap() {
        let seen: Value = page
            .eval(identity)
            .frame(Frame::Id(frame.info.id.clone()))
            .await
            .unwrap();
        assert_eq!(seen, own, "{}", frame.info.url);
    }

    // A frame goes, comes or navigates to another site during each read.
    for round in 0..18 {
        let change = match round % 3 {
            0 => "document.querySelector('iframe').remove()".to_owned(),
            1 => format!(
                "document.body.append(Object.assign(document.createElement('iframe'), {{src: location.href.replace('top', 'new{round}') + 'middle{round}'}}))"
            ),
            _ => format!(
                "document.querySelector('iframe').src = location.href.replace('top', 'moved{round}') + 'middle{round}'"
            ),
        };
        page.eval(&format!("setTimeout(() => {{ {change} }})"))
            .discard()
            .await
            .unwrap();
        let frames = page.frames().await.unwrap();
        for (index, frame) in frames.iter().enumerate().skip(1) {
            let parent = frame.info.parent_id.as_ref().unwrap();
            assert!(frames[..index].iter().any(|f| f.info.id == *parent));
        }
    }

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !sessions.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("every session a read attached is detached");
    browser.close().await.unwrap();
    assert!(counter.await.unwrap() > 1000, "the reads were not counted");
}
