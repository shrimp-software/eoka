//! Self-signed certificates: `openssl s_server` answers on localhost.

use crate::support;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// Serves the files of `dir`, each a whole HTTP reply; ends when dropped.
struct TlsServer(Child);

impl Drop for TlsServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn openssl(dir: &std::path::Path, args: &str) -> Command {
    let mut command = Command::new("openssl");
    command.args(args.split(' ')).current_dir(dir);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

async fn serve(dir: &std::path::Path) -> (TlsServer, u16) {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let request = "req -x509 -newkey rsa:2048 -nodes -keyout key.pem -out cert.pem -days 2 -subj /CN=eoka.test";
    assert!(openssl(dir, request).status().unwrap().success());
    let args =
        format!("s_server -accept 127.0.0.1:{port} -cert cert.pem -key key.pem -HTTP -quiet");
    let server = TlsServer(openssl(dir, &args).spawn().unwrap());
    let listening = async {
        while tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), listening)
        .await
        .unwrap();
    (server, port)
}

// Popups showed Chrome's warning page, and no service worker registered.
#[tokio::test]
#[ignore = "requires Chrome and openssl"]
async fn a_launch_ignores_certificate_errors_in_popups_and_service_workers() {
    let dir = support::Directory::new();
    let reply = |kind: &str, body: &str| {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    std::fs::write(dir.0.join("page"), reply("text/html", "<h1>Hello</h1>")).unwrap();
    std::fs::write(dir.0.join("worker"), reply("text/javascript", "")).unwrap();
    let (_server, port) = serve(&dir.0).await;
    let url = format!("https://127.0.0.1:{port}/page");
    for plain in [true, false] {
        let browser = support::launch(|config| {
            config.ignore_cert_errors = true;
            if plain {
                config.mode = eoka::Mode::Plain;
            }
        })
        .await;
        let page = browser.new_blank_page().await.unwrap();
        let link = format!("document.body.innerHTML='<a href=\"{url}\" target=_blank>Open</a>'");
        page.eval(&link).discard().await.unwrap();
        page.locator("text:Open")
            .click()
            .destination(eoka::Destination::NewTab)
            .expect(eoka::Expectation::text("h1", "Hello"))
            .await
            .unwrap();
        page.goto(&url).await.unwrap();
        let scope: String = page
            .eval("navigator.serviceWorker.register('/worker').then(r=>r.scope,String)")
            .await
            .unwrap();
        assert_eq!(scope, format!("https://127.0.0.1:{port}/"));
        browser.close().await.unwrap();
    }
}
