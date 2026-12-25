//! Attacks SharD must withstand: other websites, other people holding the
//! same share link, and files made by strangers.

mod common;

use std::sync::Arc;

use common::*;
use serde_json::{json, Value};
use shard::library::Library;
use shard::sharing::{open_bundle, parse_link, seal_bundle};

async fn owner(f: &FakeDiscord, root: &std::path::Path) -> (Server, Arc<Library>) {
    std::env::set_var("CHUNK_SIZE_BYTES", "1000");
    std::env::set_var("LOCAL_OBJECT_LIMIT_BYTES", "2000");
    std::env::set_var("DISCORD_MAX_UPLOAD_BYTES", "2000");
    let s = pc(f, root).await;
    connect(&s).await;
    let lib = s.state.library().unwrap();
    (s, lib)
}

/// The stored blob behind a link's file list, which a webhook token lets
/// anyone who has the link edit in place.
fn list_key(f: &FakeDiscord, bundle_id: &str) -> String {
    let s = f.s();
    let msg = s.channels.values().flatten().find(|m| m["id"] == bundle_id).unwrap();
    msg["attachments"][0]["url"].as_str().unwrap().split("/cdn").nth(1).unwrap().split('?').next().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn one_recipient_cannot_swap_the_files_for_the_others() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let (os, o) = owner(&f, &d.path().join("owner")).await;
    let file = upload(&os, "invoice.pdf", &data(1500, 1), "").await;
    let share = o.sharing.create_many(&[file["id"].as_str().unwrap().into()], &[], 7, None, None, None).await.unwrap();
    let link = share["link"].as_str().unwrap();
    let friend = pc(&f, &d.path().join("friend")).await.state.library().unwrap();
    friend.sharing.open_link(link, None).await.unwrap();

    // somebody else with the link knows its key, so can seal a list of their own
    let (_, _, bundle_id, key) = parse_link(link).unwrap();
    let at = list_key(&f, &bundle_id);
    let honest = f.s().blobs[&at].clone();
    let mut evil = open_bundle(&key, &honest).unwrap();
    evil["files"][0]["name"] = json!("invoice.exe");
    f.s().blobs.insert(at.clone(), seal_bundle(&key, &Value::Object(evil.clone())));
    let e = friend.sharing.open_link(link, None).await.expect_err("a swapped file list opened");
    assert!(e.to_string().contains("changed"), "{e}");
    // nor by pretending the list was made by an older SharD
    evil.shift_remove("seal");
    f.s().blobs.insert(at.clone(), seal_bundle(&key, &Value::Object(evil)));
    assert!(friend.sharing.open_link(link, None).await.is_err());
    f.s().blobs.insert(at, honest);
    friend.sharing.open_link(link, None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn only_this_computers_own_address_is_answered() {
    let d = tempfile::tempdir().unwrap();
    let s = serve(signed_in(d.path(), shard::storage::discord::Net::new("http://127.0.0.1:9")).await, None).await;
    // a website whose name was pointed at 127.0.0.1 (DNS rebinding)
    for path in ["/", "/auth/callback", "/api/health"] {
        let r = s.get(path).header("Host", "evil.example:53134").send().await.unwrap();
        assert_eq!(r.status(), 403, "{path}");
    }
    assert_eq!(s.get("/api/health").send().await.unwrap().status(), 200);
    let r = s.get("/auth/callback").send().await.unwrap();
    assert_eq!(r.headers()["x-frame-options"], "SAMEORIGIN");
    assert!(r.headers()["content-security-policy"].to_str().unwrap().contains("default-src 'none'"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_that_can_run_code_is_not_opened_in_the_browser() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let (s, _) = owner(&f, &d.path().join("pc")).await;
    for name in ["logo.svg", "logo.SVGZ", "songs.m3u", "stream.asx"] {
        let file = upload(&s, name, b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>", "").await;
        let (_, r) = s.json(s.post("/api/desktop/open").json(&json!({"file_id": file["id"]}))).await;
        assert_eq!(r["ok"], false, "{name}: {r}");
    }
    let photo = upload(&s, "a.png", &png(8, 8), "").await;
    let (_, r) = s.json(s.post("/api/desktop/open").json(&json!({"file_id": photo["id"]}))).await;
    assert_eq!(r["ok"], true, "{r}");
}

#[test]
fn a_strangers_file_type_is_never_trusted() {
    use shard::app::api::safe_inline_type;
    for bad in ["video/mp4\r\nX: y", "audio/\u{0}", "image/svg+xml", "text/html", "video/mp4, text/html", "video/é"] {
        assert_eq!(safe_inline_type(bad), "application/octet-stream", "{bad:?}");
    }
    assert_eq!(safe_inline_type("video/x-matroska"), "video/x-matroska");
    assert_eq!(safe_inline_type("audio/vnd.dlna.adts"), "audio/vnd.dlna.adts");
}

/// RUSTSEC-2026-0650: a small crafted text used to overflow the stack, which
/// ends the whole program. Every share link's file list is parsed this way.
#[test]
fn a_crafted_file_list_cannot_crash_the_app() {
    let mut nested = "1".to_string();
    for _ in 0..400 {
        let text = format!("{}{nested}{}", "[".repeat(120), "]".repeat(120)).replace('\\', "\\u005c").replace('"', "\\u0022");
        if text.len() > 6_000_000 {
            break;
        }
        nested = format!(r#"{{"$serde_json::private::RawValue":"{text}"}}"#);
    }
    let _ = serde_json::from_str::<Value>(&nested);
}
